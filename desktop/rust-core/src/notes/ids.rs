//! 本地标识与内容摘要。摘要 (`baseHash`、`intentHash`、幂等请求的 digest) 落在 notes.db 里,
//! 与 Go 版共用同一份库, 所以编码必须与 Go 的 `json.Marshal` 逐字节相同。

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::error::{NoteError, NoteResult, storage};

/// 与 Go `json.Marshal` 相同的 JSON: serde_json 的输出再按 Go 的默认 HTML 转义改写
/// (`<` `>` `&` 与 U+2028 / U+2029)。这些字符只会出现在字符串里, 整体替换即可。
pub(super) fn go_json<T: Serialize + ?Sized>(value: &T) -> NoteResult<String> {
    let raw = serde_json::to_string(value).map_err(storage)?;
    Ok(html_escape(&raw))
}

fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    out
}

/// 把幂等键绑定到一次具体的请求 (含操作名)。
pub(super) fn digest<T: Serialize + ?Sized>(value: &T) -> String {
    // 只给字符串、Node 与 Edit 这类纯数据求摘要, 序列化不会失败。
    let encoded = serde_json::to_string(value)
        .map(|raw| html_escape(&raw))
        .unwrap_or_default();
    hex(&Sha256::digest(encoded.as_bytes()))
}

/// 正文的摘要: 与 Go 的 `digest(content)` 相同 (对 JSON 字符串求 SHA-256)。
pub(super) fn digest_text(content: &str) -> String {
    digest(content)
}

/// 下载到的字节转成正文, 与 Go 版一致: Go 的 `string(data)` 保留原字节, 落库或求摘要
/// (`json.Marshal`) 时每个不合法的**字节**换成一个 U+FFFD。Rust 的 `from_utf8_lossy`
/// 按「最长不合法片段」合并替换 (`E4 B8` 只出一个), 摘要就与 Go 记下的 `baseHash` 对不上。
pub(super) fn go_string(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    for chunk in data.utf8_chunks() {
        out.push_str(chunk.valid());
        for _ in chunk.invalid() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
    out
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0xF)]));
    }
    out
}

/// 当前时间 (Unix 毫秒), 只用于显示与退避, 从不裁决冲突。
pub(super) fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// 与文件名、远端对象 id 无关的稳定本地标识。
pub(super) fn new_id() -> NoteResult<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|err| {
        tracing::error!(error = %err, "notes random id");
        NoteError::Storage
    })?;
    Ok(hex(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::Node;

    /// 期望值由 Go 的 `digest` / `json.Marshal` 实际算出。
    #[test]
    fn digest_matches_go_json_encoding() {
        let tricky = "a<b>&\u{2028}\n\u{1}\u{8}\u{c}";
        assert_eq!(
            go_json(tricky).unwrap(),
            r#""a\u003cb\u003e\u0026\u2028\n\u0001\b\f""#
        );
        assert_eq!(
            digest_text("x"),
            "ba2df4903a2c14e86dc3bcca58911b44ac1d2514b7227bf6eb08cfb978f55a1b"
        );
        assert_eq!(
            digest_text(tricky),
            "0c145e8f457d47848fdfbc31f65c576f2ccb4d584a9625793f844eb13fbe11e2"
        );
        assert_eq!(
            digest(&None::<Node>),
            "74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b"
        );
        let node = Node {
            id: "n1".into(),
            name: "a.md".into(),
            size: 3,
            modified: 5,
            ..Node::default()
        };
        assert_eq!(
            digest(&Some(node)),
            "bc9bfdd71d26000d0e806a4d6c5f0ad68634e079dfa52923f388faab2e9b0efe"
        );
        assert_eq!(new_id().unwrap().len(), 32);
    }

    /// 不合法的 UTF-8 逐字节换成 U+FFFD, 摘要与 Go `digest(string(data))` 实际算出的相同。
    #[test]
    fn invalid_utf8_digest_matches_go() {
        let text = go_string(b"a\xe4\xb8b<\xff");
        assert_eq!(text, "a\u{fffd}\u{fffd}b<\u{fffd}");
        assert_eq!(
            digest_text(&text),
            "0c30a01720cfad6e3fec79ed60ea5b2188e297399756c1aa9d9006301b3c0a1c"
        );
        assert_eq!(
            digest_text(&go_string(b"ok\xef\xbf\xbd")),
            "9d643c4ade0b510937e4c22755ccd4036401e709499804393037dfedefa147ee"
        );
    }
}
