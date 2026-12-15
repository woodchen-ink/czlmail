//! macOS 上 go-keyring 的取值编码。
//!
//! Go 版经 `/usr/bin/security` 读写钥匙串: 多行或非 ASCII 的值 `security` 读出时会转成十六进制,
//! 所以 go-keyring 把所有值存成 `go-keyring-base64:<base64>`。这里照样写 (降级回 Go 版仍读得出),
//! 读时认两种前缀, 没有前缀的原样返回 (去掉首尾空白, 与 go-keyring 相同)。

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const HEX_PREFIX: &str = "go-keyring-encoded:";
const BASE64_PREFIX: &str = "go-keyring-base64:";

/// 存进钥匙串的形式。
pub(super) fn encode(secret: &str) -> String {
    format!("{BASE64_PREFIX}{}", STANDARD.encode(secret))
}

/// 从钥匙串里存的形式还原; 前缀在但内容解不开时为 `None`。
pub(super) fn decode(stored: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stored);
    let trimmed = text.trim();
    let bytes = if let Some(hex) = trimmed.strip_prefix(HEX_PREFIX) {
        decode_hex(hex)?
    } else if let Some(b64) = trimmed.strip_prefix(BASE64_PREFIX) {
        STANDARD.decode(b64).ok()?
    } else {
        return Some(trimmed.to_owned());
    };
    String::from_utf8(bytes).ok()
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_legacy_forms() {
        let stored = encode("app 密码\nline");
        assert!(stored.starts_with("go-keyring-base64:"));
        assert_eq!(decode(stored.as_bytes()).as_deref(), Some("app 密码\nline"));
        // go-keyring 早期版本的十六进制写法
        assert_eq!(decode(b"go-keyring-encoded:616263").as_deref(), Some("abc"));
        // 别的程序存的原始值
        assert_eq!(decode(b" plain \n").as_deref(), Some("plain"));
        assert_eq!(decode(b"go-keyring-encoded:6g"), None);
        assert_eq!(decode(b"go-keyring-base64:!!"), None);
    }
}
