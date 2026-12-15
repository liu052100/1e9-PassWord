//! `pw native-host`：Chrome / Edge 原生消息桥。
//!
//! - 和浏览器之间：stdin / stdout，每条消息 = 4 字节**本机字节序**长度 + UTF-8 JSON，单条 ≤ 1 MB。
//! - 消息内容就是本机通道的 `ClientMessage` / `AgentMessage` JSON，原样转发；本程序只负责连 agent、
//!   以 `browser` 渠道发 `hello`、在两种帧格式之间转换。
//! - 插件自己发的 `hello` 不转发，直接用连接时 agent 的回复作答（agent 只接受连接上的第一条 hello）。
//! - agent 的响应超过 1 MB（浏览器收不了）时，换成同 `id` 的 `error` 响应。
//! - Chrome 启动时会带 `chrome-extension://<id>/`（Windows 上还有 `--parent-window=…`）参数，由入口核对固定扩展来源及参数格式。

use crate::client::{channel_address, connect_or_spawn, connect_raw, ClientError, Stream};
use crate::error::{CliError, Result};
use pw_proto::codec::{read_frame_async, write_frame_async};
use pw_proto::local::{
    AgentMessage, Channel, ClientMessage, Hello, LocalError, LocalErrorCode, Request, Response,
    PROTOCOL_VERSION,
};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 浏览器 → 本程序的单条消息上限（Chrome 规定本程序 → 浏览器 ≤ 1 MB；反方向 ≤ 64 MB，这里同样按 1 MB 收）。
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// 原生消息帧出错。
#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    /// 太大
    #[error("消息 {0} 字节，超过 1 MB 上限")]
    TooLarge(usize),
    /// 读写出错
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// 帧中途断了
    #[error("消息不完整")]
    UnexpectedEof,
}

/// 编码一条原生消息（本机字节序长度 + 内容）。
pub fn encode_native(body: &[u8]) -> std::result::Result<Vec<u8>, NativeError> {
    if body.len() > MAX_MESSAGE {
        return Err(NativeError::TooLarge(body.len()));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_ne_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

/// 读一条原生消息；在消息开始前遇到 EOF 返回 `None`。
pub async fn read_native<R: AsyncRead + Unpin>(
    r: &mut R,
) -> std::result::Result<Option<Vec<u8>>, NativeError> {
    let mut header = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut header[got..]).await?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(NativeError::UnexpectedEof)
            };
        }
        got += n;
    }
    let len = u32::from_ne_bytes(header) as usize;
    if len > MAX_MESSAGE {
        return Err(NativeError::TooLarge(len));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => NativeError::UnexpectedEof,
        _ => NativeError::Io(e),
    })?;
    Ok(Some(body))
}

/// 写一条原生消息。
pub async fn write_native<W: AsyncWrite + Unpin>(
    w: &mut W,
    body: &[u8],
) -> std::result::Result<(), NativeError> {
    let frame = encode_native(body)?;
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

fn error_message(id: u64, code: LocalErrorCode, msg: &str) -> Vec<u8> {
    serde_json::to_vec(&AgentMessage {
        id,
        response: Response::Error(LocalError::new(code, msg)),
    })
    .expect("序列化错误响应")
}

/// 运行原生消息桥（真实 stdin / stdout）。
pub async fn run() -> Result<()> {
    // 浏览器拉起时 agent 可能还没启动：和命令行一样尝试自动拉起
    let addr = channel_address();
    let stream = match connect_raw(&addr).await {
        Ok(s) => s,
        Err(ClientError::NotRunning(_)) => {
            // connect_or_spawn 会握手；这里只需要确认 agent 起来了，再开一条原始连接
            drop(connect_or_spawn(Channel::Browser).await?);
            connect_raw(&addr).await?
        }
        Err(e) => return Err(e.into()),
    };
    bridge(stream, tokio::io::stdin(), tokio::io::stdout()).await
}

/// 桥接：`agent` 是到 agent 的原始连接，`input` / `output` 是浏览器那一侧。
pub async fn bridge<I, O>(agent: Box<dyn Stream>, mut input: I, mut output: O) -> Result<()>
where
    I: AsyncRead + Unpin + Send + 'static,
    O: AsyncWrite + Unpin + Send + 'static,
{
    let (mut ard, mut awr) = tokio::io::split(agent);
    // 握手
    let hello = ClientMessage {
        mcp_http_client: None,
        id: 0,
        request: Request::Hello(Hello {
            mcp_http_credential: None,
            channel: Channel::Browser,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
        }),
    };
    write_frame_async(&mut awr, &hello)
        .await
        .map_err(ClientError::from)?;
    let reply: AgentMessage = read_frame_async(&mut ard)
        .await
        .map_err(ClientError::from)?
        .ok_or(ClientError::Closed)?;
    let hello_reply = match reply.response {
        Response::Hello(h) if reply.id == 0 && h.protocol_version == PROTOCOL_VERSION => h,
        other => return Err(CliError::Agent(crate::client::unexpected(other))),
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);

    // agent → 浏览器
    let tx_agent = tx.clone();
    let from_agent = tokio::spawn(async move {
        while let Ok(Some(v)) = read_frame_async::<_, Value>(&mut ard).await {
            let body = serde_json::to_vec(&v).unwrap_or_default();
            let body = if body.len() > MAX_MESSAGE {
                let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                error_message(
                    id,
                    LocalErrorCode::Internal,
                    "响应超过浏览器原生消息 1 MB 的上限",
                )
            } else {
                body
            };
            if tx_agent.send(body).await.is_err() {
                break;
            }
        }
    });

    // 写浏览器
    let writer = tokio::spawn(async move {
        while let Some(body) = rx.recv().await {
            if write_native(&mut output, &body).await.is_err() {
                break;
            }
        }
    });

    // 浏览器 → agent
    let result: Result<()> = async {
        loop {
            let body = match read_native(&mut input).await {
                Ok(Some(b)) => b,
                Ok(None) => return Ok(()), // 浏览器关闭了端口
                Err(e) => return Err(CliError::Other(format!("读浏览器消息失败：{e}"))),
            };
            let v: Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(_) => {
                    let _ = tx
                        .send(error_message(0, LocalErrorCode::Protocol, "消息不是 JSON"))
                        .await;
                    continue;
                }
            };
            let id = v.get("id").and_then(Value::as_u64);
            let msg = match serde_json::from_value::<ClientMessage>(v) {
                Ok(msg) => msg,
                Err(_) => {
                    let _ = tx
                        .send(error_message(
                            id.unwrap_or(0),
                            LocalErrorCode::Protocol,
                            "请求格式错误",
                        ))
                        .await;
                    continue;
                }
            };
            if let Request::Hello(h) = msg.request {
                let reply =
                    if h.channel == Channel::Browser && h.protocol_version == PROTOCOL_VERSION {
                        serde_json::to_vec(&AgentMessage {
                            id: msg.id,
                            response: Response::Hello(hello_reply.clone()),
                        })
                        .expect("hello")
                    } else {
                        error_message(msg.id, LocalErrorCode::Protocol, "浏览器渠道或协议版本错误")
                    };
                let _ = tx.send(reply).await;
            } else {
                write_frame_async(&mut awr, &msg)
                    .await
                    .map_err(ClientError::from)?;
            }
        }
    }
    .await;
    // 浏览器那边关了：等 agent 把已发出请求的响应送完（最多 2 秒），再退出
    drop(tx);
    let mut from_agent = from_agent;
    let mut writer = writer;
    if tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let _ = awr.shutdown().await;
        let _ = (&mut from_agent).await;
        let _ = (&mut writer).await;
    })
    .await
    .is_err()
    {
        from_agent.abort();
        writer.abort();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip_native_endian() {
        let body = br#"{"id":1,"request":{"type":"status"}}"#;
        let frame = encode_native(body).unwrap();
        assert_eq!(&frame[..4], &(body.len() as u32).to_ne_bytes());
        let mut cur = std::io::Cursor::new(frame);
        assert_eq!(read_native(&mut cur).await.unwrap().unwrap(), body);
        assert!(read_native(&mut cur).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_and_truncated() {
        assert!(matches!(
            encode_native(&vec![b'x'; MAX_MESSAGE + 1]),
            Err(NativeError::TooLarge(_))
        ));
        let mut hdr = ((MAX_MESSAGE + 1) as u32).to_ne_bytes().to_vec();
        hdr.extend_from_slice(b"xx");
        let mut cur = std::io::Cursor::new(hdr);
        assert!(matches!(
            read_native(&mut cur).await,
            Err(NativeError::TooLarge(_))
        ));
        let mut frame = encode_native(b"abcdef").unwrap();
        frame.truncate(7);
        let mut cur = std::io::Cursor::new(frame);
        assert!(matches!(
            read_native(&mut cur).await,
            Err(NativeError::UnexpectedEof)
        ));
        let mut cur = std::io::Cursor::new(vec![1u8, 0]);
        assert!(matches!(
            read_native(&mut cur).await,
            Err(NativeError::UnexpectedEof)
        ));
    }
}
