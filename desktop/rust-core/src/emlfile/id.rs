//! 本地 .eml 的标识: 邮件 id 是 `eml:<原文摘要>`, 第 i 个部件的 blob id 是 `eml:<摘要>:<i>`,
//! 原文的 blob id 与邮件 id 相同。阅读栏照常按 账号 + 邮件 id 读邮件、按 blob id 取附件与内嵌图片,
//! 这些路径遇到 `eml:` 前缀时从内存里登记的解析结果取。

use sha2::{Digest, Sha256};

pub const ID_PREFIX: &str = "eml:";

/// 原文摘要: SHA-256 的前 12 字节, 十六进制小写。同一份原文得到同一个 id。
pub fn token(raw: &[u8]) -> String {
    let sum = Sha256::digest(raw);
    let mut out = String::with_capacity(24);
    for b in sum.iter().take(12) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// `eml:<摘要>`
pub fn email_id(token: &str) -> String {
    format!("{ID_PREFIX}{token}")
}

/// `eml:<摘要>:<i>`
pub fn part_id(email_id: &str, index: usize) -> String {
    format!("{email_id}:{index}")
}

/// 标识里摘要之后的部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdPart {
    /// 只有摘要: 邮件本身或原文。
    Raw,
    /// 第 i 个部件。
    Part(usize),
    /// 部件编号不是数字 (Go 版报 2082)。
    Invalid,
}

/// 拆开 `eml:<摘要>[:<部件>]`; 不是 `eml:` 开头时返回 `None`。部件编号是否越界由调用方按解析结果判断。
pub fn parse_id(id: &str) -> Option<(&str, IdPart)> {
    let rest = id.strip_prefix(ID_PREFIX)?;
    Some(match rest.split_once(':') {
        None => (rest, IdPart::Raw),
        Some((token, part)) => match part.parse::<usize>() {
            Ok(n) if part.bytes().all(|b| b.is_ascii_digit()) => (token, IdPart::Part(n)),
            _ => (token, IdPart::Invalid),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let t = token(b"Subject: a\r\n\r\nbody");
        assert_eq!(t.len(), 24);
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(t, token(b"Subject: a\r\n\r\nbody"));
        let id = email_id(&t);
        assert_eq!(parse_id(&id), Some((t.as_str(), IdPart::Raw)));
        assert_eq!(
            parse_id(&part_id(&id, 3)),
            Some((t.as_str(), IdPart::Part(3)))
        );
        assert_eq!(
            parse_id(&format!("{id}:x")),
            Some((t.as_str(), IdPart::Invalid))
        );
        assert_eq!(
            parse_id(&format!("{id}:-1")),
            Some((t.as_str(), IdPart::Invalid))
        );
        assert_eq!(parse_id("M123"), None);
    }
}
