//! 本机通道的帧编解码：每条消息 = 4 字节大端长度 + JSON。
//!
//! - 纯字节函数：[`encode_frame`]、[`decode_frame`]、[`FrameDecoder`]（不绑定任何 IO）。
//! - 同步 IO：[`read_frame`]、[`write_frame`]（`std::io::Read` / `Write`）。
//! - 异步 IO：打开 `tokio` feature 后有 [`read_frame_async`]、[`write_frame_async`]。
//!
//! 帧里可能带明文值，所以编码结果和解码缓冲区都是 [`Zeroizing`]，用完擦除。
//! 报错信息只含 JSON 错误的类别和位置，不含内容。

use pw_core::zeroize::Zeroizing;
use serde::de::DeserializeOwned;
use serde::Serialize;

/// 长度前缀字节数。
pub const HEADER_LEN: usize = 4;
/// 单帧 JSON 最大字节数（16 MiB）。附件走文件路径，不走通道。
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// 帧编解码错误。
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// 帧太大
    #[error("消息太大：{0} 字节（上限 16 MiB）")]
    TooLarge(usize),
    /// JSON 不对
    #[error("消息格式不正确：{0}")]
    Json(String),
    /// 读到一半连接断了
    #[error("连接意外断开")]
    UnexpectedEof,
    /// IO 错误
    #[error("读写出错：{0}")]
    Io(#[from] std::io::Error),
}

fn json_err(e: &serde_json::Error) -> FrameError {
    FrameError::Json(format!(
        "{:?}（第 {} 行第 {} 列）",
        e.classify(),
        e.line(),
        e.column()
    ))
}

/// 编码一条消息成帧。
pub fn encode_frame<T: Serialize + ?Sized>(msg: &T) -> Result<Zeroizing<Vec<u8>>, FrameError> {
    let mut out = Zeroizing::new(Vec::with_capacity(256));
    out.extend_from_slice(&[0; HEADER_LEN]);
    serde_json::to_writer(&mut *out, msg).map_err(|e| json_err(&e))?;
    let len = out.len() - HEADER_LEN;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    out[..HEADER_LEN].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(out)
}

/// 从缓冲区开头解一帧。数据不够返回 `Ok(None)`；成功返回 `(消息, 用掉的字节数)`。
pub fn decode_frame<T: DeserializeOwned>(buf: &[u8]) -> Result<Option<(T, usize)>, FrameError> {
    if buf.len() < HEADER_LEN {
        return Ok(None);
    }
    let len = u32::from_be_bytes(buf[..HEADER_LEN].try_into().expect("4 字节")) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let end = HEADER_LEN + len;
    if buf.len() < end {
        return Ok(None);
    }
    let msg = serde_json::from_slice(&buf[HEADER_LEN..end]).map_err(|e| json_err(&e))?;
    Ok(Some((msg, end)))
}

/// 流式解码器：不断 [`push`](Self::push) 收到的字节，再 [`next_frame`](Self::next_frame) 取出完整消息。
#[derive(Default)]
pub struct FrameDecoder {
    buf: Zeroizing<Vec<u8>>,
}

impl FrameDecoder {
    /// 新建。
    pub fn new() -> Self {
        Self::default()
    }

    /// 放入收到的字节。
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// 取出下一条完整消息；不够一条时返回 `Ok(None)`。
    pub fn next_frame<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        match decode_frame(&self.buf)? {
            Some((msg, used)) => {
                // 先擦掉要丢弃的部分再移走
                for b in &mut self.buf[..used] {
                    *b = 0;
                }
                self.buf.drain(..used);
                Ok(Some(msg))
            }
            None => Ok(None),
        }
    }

    /// 缓冲区里还没解出的字节数。
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}

impl std::fmt::Debug for FrameDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FrameDecoder({} 字节)", self.buf.len())
    }
}

/// 同步读一帧。连接在帧开始前正常关闭时返回 `Ok(None)`。
pub fn read_frame<R: std::io::Read, T: DeserializeOwned>(
    r: &mut R,
) -> Result<Option<T>, FrameError> {
    let mut header = [0u8; HEADER_LEN];
    let mut got = 0;
    while got < HEADER_LEN {
        let n = r.read(&mut header[got..])?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(FrameError::UnexpectedEof)
            };
        }
        got += n;
    }
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut body).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => FrameError::UnexpectedEof,
        _ => FrameError::Io(e),
    })?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| json_err(&e))
}

/// 同步写一帧。
pub fn write_frame<W: std::io::Write, T: Serialize + ?Sized>(
    w: &mut W,
    msg: &T,
) -> Result<(), FrameError> {
    let frame = encode_frame(msg)?;
    w.write_all(&frame)?;
    w.flush()?;
    Ok(())
}

/// 异步读一帧（tokio）。连接在帧开始前正常关闭时返回 `Ok(None)`。
#[cfg(feature = "tokio")]
pub async fn read_frame_async<R, T>(r: &mut R) -> Result<Option<T>, FrameError>
where
    R: tokio::io::AsyncRead + Unpin,
    T: DeserializeOwned,
{
    use tokio::io::AsyncReadExt;
    let mut header = [0u8; HEADER_LEN];
    let mut got = 0;
    while got < HEADER_LEN {
        let n = r.read(&mut header[got..]).await?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(FrameError::UnexpectedEof)
            };
        }
        got += n;
    }
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut body).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => FrameError::UnexpectedEof,
        _ => FrameError::Io(e),
    })?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| json_err(&e))
}

/// 异步写一帧（tokio）。
#[cfg(feature = "tokio")]
pub async fn write_frame_async<W, T>(w: &mut W, msg: &T) -> Result<(), FrameError>
where
    W: tokio::io::AsyncWrite + Unpin,
    T: Serialize + ?Sized,
{
    use tokio::io::AsyncWriteExt;
    let frame = encode_frame(msg)?;
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::*;
    use proptest::prelude::*;
    use pw_core::uuid::Uuid;

    fn sample_messages() -> Vec<ClientMessage> {
        vec![
            ClientMessage {
                mcp_http_client: None,
                id: 1,
                request: Request::Hello(Hello {
                    mcp_http_credential: None,
                    channel: Channel::Cli,
                    client_version: "0.1.0".into(),
                    protocol_version: PROTOCOL_VERSION,
                }),
            },
            ClientMessage {
                mcp_http_client: None,
                id: 2,
                request: Request::Unlock(UnlockRequest {
                    password: "假的主密码".into(),
                }),
            },
            ClientMessage {
                mcp_http_client: None,
                id: 3,
                request: Request::Reveal(RevealRequest {
                    item_id: Uuid::from_u128(5),
                    field_ids: vec!["f_1".into()],
                    version: None,
                    purpose: RevealPurpose::Copy,
                }),
            },
            ClientMessage {
                mcp_http_client: None,
                id: 4,
                request: Request::ResolveRefs(ResolveRefsRequest {
                    refs: vec!["pw://个人/OpenAI/密钥".into()],
                    purpose: RevealPurpose::Inject,
                }),
            },
            ClientMessage {
                mcp_http_client: None,
                id: 5,
                request: Request::BackupConfig(BackupConfigRequest {
                    enabled: None,
                    dir: Some("D:/备份".into()),
                    keep: Some(30),
                }),
            },
        ]
    }

    #[test]
    fn frame_layout() {
        let f = encode_frame(&serde_json::json!({"a":1})).unwrap();
        assert_eq!(&f[..4], &[0, 0, 0, 7]);
        assert_eq!(&f[4..], br#"{"a":1}"#);
    }

    #[test]
    fn roundtrip_all_samples_and_stream() {
        let msgs = sample_messages();
        let mut stream = Vec::new();
        for m in &msgs {
            let f = encode_frame(m).unwrap();
            let (back, used): (ClientMessage, usize) = decode_frame(&f).unwrap().unwrap();
            assert_eq!(&back, m);
            assert_eq!(used, f.len());
            stream.extend_from_slice(&f);
        }
        // 逐字节喂进流式解码器
        let mut dec = FrameDecoder::new();
        let mut out = Vec::new();
        for b in &stream {
            dec.push(std::slice::from_ref(b));
            while let Some(m) = dec.next_frame::<ClientMessage>().unwrap() {
                out.push(m);
            }
        }
        assert_eq!(out, msgs);
        assert_eq!(dec.buffered(), 0);

        // 同步 IO
        let mut cur = std::io::Cursor::new(stream.clone());
        for m in &msgs {
            let got: ClientMessage = read_frame(&mut cur).unwrap().unwrap();
            assert_eq!(&got, m);
        }
        assert!(read_frame::<_, ClientMessage>(&mut cur).unwrap().is_none());
        let mut w = Vec::new();
        write_frame(&mut w, &msgs[0]).unwrap();
        assert_eq!(w, *encode_frame(&msgs[0]).unwrap());
    }

    #[test]
    fn errors() {
        // 不够
        assert!(decode_frame::<ClientMessage>(&[0, 0]).unwrap().is_none());
        assert!(decode_frame::<ClientMessage>(&[0, 0, 0, 5, b'{'])
            .unwrap()
            .is_none());
        // 太大
        let big = ((MAX_FRAME_LEN + 1) as u32).to_be_bytes();
        assert!(matches!(
            decode_frame::<ClientMessage>(&big),
            Err(FrameError::TooLarge(_))
        ));
        // JSON 错，且报错里没有内容
        let mut bad = vec![0, 0, 0, 22];
        bad.extend_from_slice(br#"{"secret":"leak-me!!"}"#);
        let e = decode_frame::<ClientMessage>(&bad).unwrap_err();
        assert!(matches!(e, FrameError::Json(_)));
        assert!(!e.to_string().contains("leak-me"));
        // 读到一半断开
        let f = encode_frame(&sample_messages()[0]).unwrap();
        let mut cur = std::io::Cursor::new(f[..f.len() - 1].to_vec());
        assert!(matches!(
            read_frame::<_, ClientMessage>(&mut cur),
            Err(FrameError::UnexpectedEof)
        ));
        let mut cur = std::io::Cursor::new(vec![0u8, 0]);
        assert!(matches!(
            read_frame::<_, ClientMessage>(&mut cur),
            Err(FrameError::UnexpectedEof)
        ));
    }

    #[cfg(feature = "tokio")]
    #[tokio::test]
    async fn async_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let msgs = sample_messages();
        let sent = msgs.clone();
        let writer = tokio::spawn(async move {
            for m in &sent {
                write_frame_async(&mut a, m).await.unwrap();
            }
        });
        for m in &msgs {
            let got: ClientMessage = read_frame_async(&mut b).await.unwrap().unwrap();
            assert_eq!(&got, m);
        }
        writer.await.unwrap();
        assert!(read_frame_async::<_, ClientMessage>(&mut b)
            .await
            .unwrap()
            .is_none());
    }

    proptest! {
        #[test]
        fn prop_roundtrip(id in any::<u64>(), pw in ".{0,64}", refs in proptest::collection::vec(".{0,40}", 0..5)) {
            for m in [
                ClientMessage { mcp_http_client: None, id, request: Request::Unlock(UnlockRequest { password: pw.clone().into() }) },
                ClientMessage { mcp_http_client: None, id, request: Request::ResolveRefs(ResolveRefsRequest { refs: refs.clone(), purpose: RevealPurpose::Inject }) },
            ] {
                let f = encode_frame(&m).unwrap();
                let (back, used): (ClientMessage, usize) = decode_frame(&f).unwrap().unwrap();
                prop_assert_eq!(back, m);
                prop_assert_eq!(used, f.len());
            }
            let resp = AgentMessage { id, response: Response::Password(GeneratedPassword { value: pw.clone().into() }) };
            let f = encode_frame(&resp).unwrap();
            let (back, _): (AgentMessage, usize) = decode_frame(&f).unwrap().unwrap();
            prop_assert_eq!(back, resp);
        }
    }
}
