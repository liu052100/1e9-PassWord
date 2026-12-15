//! 流式遮盖：把输出里出现的密钥值换成 `***`，能处理密钥被拆在两次读取之间的情况。
//!
//! 做法：逐字节扫描；某个位置完整匹配某个密钥（优先最长的）就输出 `***`；
//! 剩下的数据如果可能是某个密钥的开头，就先扣住不输出，等下一块数据来了再判断。
//! 只遮盖长度 ≥ [`MIN_MASK_LEN`] 个字符的值（太短的会把正常输出遮得一塌糊涂）。

use zeroize::Zeroizing;

/// 参与遮盖的最短长度（字符数）。
pub const MIN_MASK_LEN: usize = 4;
/// 替换成的文本。
pub const MASK: &[u8] = b"***";

/// 流式遮盖器。
pub struct Masker {
    /// 按长度从长到短
    secrets: Vec<Zeroizing<Vec<u8>>>,
    /// 扣住还没输出的数据
    held: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Masker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Masker({} 个值)", self.secrets.len())
    }
}

impl Masker {
    /// 用这些值建遮盖器（会去重、丢掉太短的）。
    pub fn new<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut secrets: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        for v in values {
            if v.chars().count() < MIN_MASK_LEN {
                continue;
            }
            if !secrets.iter().any(|s| s.as_slice() == v.as_bytes()) {
                secrets.push(Zeroizing::new(v.as_bytes().to_vec()));
            }
        }
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self {
            secrets,
            held: Zeroizing::new(Vec::new()),
        }
    }

    /// 有没有要遮盖的值。
    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    /// 喂一块数据，返回现在就可以输出的部分。
    pub fn push(&mut self, data: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(data);
        self.drain(false)
    }

    /// 数据结束：输出扣住的全部剩余部分（同样遮盖）。
    pub fn finish(&mut self) -> Vec<u8> {
        self.drain(true)
    }

    fn drain(&mut self, eof: bool) -> Vec<u8> {
        let buf = &self.held;
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'outer: while i < buf.len() {
            let rest = &buf[i..];
            for s in &self.secrets {
                // 更长的候选还未收全时，不能提前吃掉恰好完整的短值。
                if !eof && rest.len() < s.len() && s.starts_with(rest) {
                    break 'outer;
                }
                if rest.starts_with(s) {
                    out.extend_from_slice(MASK);
                    i += s.len();
                    continue 'outer;
                }
            }
            out.push(buf[i]);
            i += 1;
        }
        let rest = Zeroizing::new(self.held[i..].to_vec());
        self.held = rest;
        out
    }

    /// 一次性遮盖一整段（测试和 MCP 用）。
    pub fn mask_all(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = self.push(data);
        out.extend(self.finish());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(secrets: &[&str], chunks: &[&[u8]]) -> Vec<u8> {
        let mut m = Masker::new(secrets.iter().copied());
        let mut out = Vec::new();
        for c in chunks {
            out.extend(m.push(c));
        }
        out.extend(m.finish());
        out
    }

    #[test]
    fn simple() {
        assert_eq!(run(&["s3cret"], &[b"a s3cret b"]), b"a *** b");
        assert_eq!(run(&["s3cret"], &[b"nothing"]), b"nothing");
    }

    #[test]
    fn split_across_chunks() {
        // 每种切法都要遮住
        let text = b"key=s3cret-value;";
        for cut in 0..=text.len() {
            let out = run(&["s3cret-value"], &[&text[..cut], &text[cut..]]);
            assert_eq!(out, b"key=***;", "切在 {cut}");
        }
        // 一个字节一个字节地来
        let chunks: Vec<&[u8]> = text.chunks(1).collect();
        assert_eq!(run(&["s3cret-value"], &chunks), b"key=***;");
    }

    #[test]
    fn longest_match_survives_chunk_boundaries_and_eof() {
        for cut in 0..=8 {
            let bytes = b"abcdefgh";
            assert_eq!(
                run(&["abcd", "abcdefgh"], &[&bytes[..cut], &bytes[cut..]]),
                MASK
            );
        }
        assert_eq!(run(&["abcd", "abcdefgh"], &[b"abcd"]), MASK);
    }

    #[test]
    fn multiple_and_overlapping() {
        assert_eq!(
            run(&["abcd", "abcdef", "wxyz"], &[b"abcdef abcd wxyz abc"]),
            b"*** *** *** abc"
        );
        assert_eq!(run(&["aaaa"], &[b"aaaaaaaaa"]), b"******a");
    }

    #[test]
    fn short_values_not_masked() {
        assert_eq!(run(&["abc", ""], &[b"abc abc"]), b"abc abc");
        // 4 个汉字算 4 个字符
        assert_eq!(run(&["密码密码"], &["x密码密码y".as_bytes()]), b"x***y");
    }

    #[test]
    fn binary_data() {
        let secret = "\u{1}\u{2}zz";
        let mut data = vec![0u8, 0xff, 0xfe];
        data.extend_from_slice(secret.as_bytes());
        data.extend_from_slice(&[0x80, 0]);
        let out = run(&[secret], &[&data[..4], &data[4..]]);
        assert_eq!(out, [&[0u8, 0xff, 0xfe][..], MASK, &[0x80, 0]].concat());
    }

    #[test]
    fn holds_only_possible_prefix() {
        let mut m = Masker::new(["secret"]);
        assert_eq!(m.push(b"hello sec"), b"hello ");
        assert_eq!(m.push(b"ond"), b"second");
        assert_eq!(m.push(b"sec"), b"");
        assert_eq!(m.finish(), b"sec");
    }
}
