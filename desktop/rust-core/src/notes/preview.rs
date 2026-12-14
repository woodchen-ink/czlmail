//! 预览类型。

use super::sniff::detect_content_type;

/// 只信安全的魔数签名, 不信过时或笼统的远端 MIME 元数据。
pub fn preview_type(data: &[u8]) -> &'static str {
    match detect_content_type(data) {
        detected @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        | "application/pdf") => detected,
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::preview_type;

    #[test]
    fn only_safe_types_preview() {
        assert_eq!(preview_type(b"%PDF-1.7"), "application/pdf");
        assert_eq!(preview_type(b"GIF89a.."), "image/gif");
        assert_eq!(preview_type(b"<html>"), "application/octet-stream");
        assert_eq!(preview_type(b"plain"), "application/octet-stream");
    }
}
