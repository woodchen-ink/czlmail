/// 按内容判定图片类型, 不信任服务器声明; 不是图片时返回 `None`。
///
/// 代理路径与应用同源, 把 HTML 当图片返回等于让它在应用源里渲染, 所以只放行嗅探得出的图片。
/// 声明为空时只认位图 (不认 SVG), 不会放出能执行脚本的类型。
pub fn image_type(data: &[u8], declared: &str) -> Option<&'static str> {
    if let Some(sniffed) = sniff_bitmap(data) {
        return Some(sniffed);
    }
    // Go 的 DetectContentType 不认得 AVIF: ftyp 盒子里的品牌是 avif / avis。
    if data.get(4..8) == Some(b"ftyp") && matches!(data.get(8..12), Some(b"avif" | b"avis")) {
        return Some("image/avif");
    }
    // SVG 嗅探出来是文本, 只在服务器也声明为 SVG 时接受; 响应带 CSP sandbox, 直接打开也不执行脚本。
    if declared_svg(data, declared) {
        return Some("image/svg+xml");
    }
    None
}

/// 位图的签名, 与 Go `http.DetectContentType` 里图片部分的规则与先后一致
/// (它表里排在图片之前的 HTML / XML / PDF / BOM 签名与这些开头互斥, 不会抢先命中)。
pub(crate) fn sniff_bitmap(data: &[u8]) -> Option<&'static str> {
    const EXACT: [(&[u8], &str); 7] = [
        (b"\x00\x00\x01\x00", "image/x-icon"),
        (b"\x00\x00\x02\x00", "image/x-icon"),
        (b"BM", "image/bmp"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        // webp 在 Go 表里排在 gif 之后、png 之前, 签名互斥, 单独判断。
        (b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
        (b"\xFF\xD8\xFF", "image/jpeg"),
    ];
    // RIFF????WEBPVP
    if data.get(0..4) == Some(b"RIFF") && data.get(8..14) == Some(b"WEBPVP") {
        return Some("image/webp");
    }
    EXACT
        .iter()
        .find(|(sig, _)| data.starts_with(sig))
        .map(|(_, ct)| *ct)
}

/// 服务器声明为 SVG, 且前 1024 字节里确有 `<svg`。
pub(crate) fn declared_svg(data: &[u8], declared: &str) -> bool {
    if !declared.to_ascii_lowercase().starts_with("image/svg+xml") {
        return false;
    }
    let head = data.get(..data.len().min(1024)).unwrap_or_default();
    head.to_ascii_lowercase().windows(4).any(|w| w == b"<svg")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go 的 imgcache 没有嗅探测试; 以下按 Go 代码的分支补齐。
    #[test]
    fn test_image_type() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        assert_eq!(image_type(png, ""), Some("image/png"));
        assert_eq!(
            image_type(b"\xFF\xD8\xFF\xE0", "text/html"),
            Some("image/jpeg")
        );
        assert_eq!(image_type(b"GIF89a\x01\x00", ""), Some("image/gif"));
        assert_eq!(
            image_type(b"RIFF\x10\x00\x00\x00WEBPVP8 ", ""),
            Some("image/webp")
        );
        assert_eq!(image_type(b"BM\x00\x00", ""), Some("image/bmp"));
        assert_eq!(image_type(&[0, 0, 1, 0, 1, 0], ""), Some("image/x-icon"));
        assert_eq!(image_type(&[0, 0, 2, 0, 1, 0], ""), Some("image/x-icon"));
        assert_eq!(
            image_type(b"\x00\x00\x00\x1cftypavif\x00\x00\x00\x00", ""),
            Some("image/avif")
        );
        assert_eq!(
            image_type(b"\x00\x00\x00\x1cftypavis\x00\x00\x00\x00", ""),
            Some("image/avif")
        );
        assert_eq!(
            image_type(b"<!doctype html><html></html>", "image/png"),
            None
        );

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#;
        assert_eq!(image_type(svg, "image/svg+xml"), Some("image/svg+xml"));
        assert_eq!(
            image_type(svg, "Image/SVG+XML; charset=utf-8"),
            Some("image/svg+xml")
        );
        // 声明为空时不认 SVG。
        assert_eq!(image_type(svg, ""), None);
        assert_eq!(image_type(b"<html></html>", "image/svg+xml"), None);
    }
}
