//! Go `http.DetectContentType` (WHATWG MIME 嗅探) 的逐条移植。附件的类型写进 FileNode 的 `type`,
//! 两个版本对同一份内容必须给出同一个结果。

const SNIFF_LEN: usize = 512;

const HTML_TAGS: [&[u8]; 17] = [
    b"<!DOCTYPE HTML",
    b"<HTML",
    b"<HEAD",
    b"<SCRIPT",
    b"<IFRAME",
    b"<H1",
    b"<DIV",
    b"<FONT",
    b"<TABLE",
    b"<A",
    b"<STYLE",
    b"<TITLE",
    b"<B",
    b"<BODY",
    b"<BR",
    b"<P",
    b"<!--",
];

enum Sig {
    Exact(&'static [u8], &'static str),
    Masked {
        mask: &'static [u8],
        pat: &'static [u8],
        skip_ws: bool,
        ct: &'static str,
    },
    Mp4,
}

const fn masked(mask: &'static [u8], pat: &'static [u8], ct: &'static str) -> Sig {
    Sig::Masked {
        mask,
        pat,
        skip_ws: false,
        ct,
    }
}

/// HTML 之后的签名, 顺序同 Go; 最后按"是否像文本"兜底。
const SIGNATURES: &[Sig] = &[
    Sig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF",
        pat: b"<?xml",
        skip_ws: true,
        ct: "text/xml; charset=utf-8",
    },
    Sig::Exact(b"%PDF-", "application/pdf"),
    Sig::Exact(b"%!PS-Adobe-", "application/postscript"),
    masked(b"\xFF\xFF\x00\x00", b"\xFE\xFF\x00\x00", "text/plain; charset=utf-16be"),
    masked(b"\xFF\xFF\x00\x00", b"\xFF\xFE\x00\x00", "text/plain; charset=utf-16le"),
    masked(b"\xFF\xFF\xFF\x00", b"\xEF\xBB\xBF\x00", "text/plain; charset=utf-8"),
    Sig::Exact(b"\x00\x00\x01\x00", "image/x-icon"),
    Sig::Exact(b"\x00\x00\x02\x00", "image/x-icon"),
    Sig::Exact(b"BM", "image/bmp"),
    Sig::Exact(b"GIF87a", "image/gif"),
    Sig::Exact(b"GIF89a", "image/gif"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WEBPVP",
        "image/webp",
    ),
    Sig::Exact(b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
    Sig::Exact(b"\xFF\xD8\xFF", "image/jpeg"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"FORM\x00\x00\x00\x00AIFF",
        "audio/aiff",
    ),
    masked(b"\xFF\xFF\xFF", b"ID3", "audio/mpeg"),
    masked(b"\xFF\xFF\xFF\xFF\xFF", b"OggS\x00", "application/ogg"),
    masked(
        b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
        b"MThd\x00\x00\x00\x06",
        "audio/midi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00AVI ",
        "video/avi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WAVE",
        "audio/wave",
    ),
    Sig::Mp4,
    Sig::Exact(b"\x1A\x45\xDF\xA3", "video/webm"),
    masked(
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xFF\xFF",
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00LP",
        "application/vnd.ms-fontobject",
    ),
    Sig::Exact(b"\x00\x01\x00\x00", "font/ttf"),
    Sig::Exact(b"OTTO", "font/otf"),
    Sig::Exact(b"ttcf", "font/collection"),
    Sig::Exact(b"wOFF", "font/woff"),
    Sig::Exact(b"wOF2", "font/woff2"),
    Sig::Exact(b"\x1F\x8B\x08", "application/x-gzip"),
    Sig::Exact(b"PK\x03\x04", "application/zip"),
    // RAR v1.5-v4.0 与 v5+
    Sig::Exact(b"Rar!\x1A\x07\x00", "application/x-rar-compressed"),
    Sig::Exact(b"Rar!\x1A\x07\x01\x00", "application/x-rar-compressed"),
    Sig::Exact(b"\x00\x61\x73\x6D", "application/wasm"),
];

/// 至多看前 512 字节, 总能给出一个类型 (认不出时 `application/octet-stream`)。
pub(super) fn detect_content_type(data: &[u8]) -> &'static str {
    let data = data.get(..SNIFF_LEN).unwrap_or(data);
    let first_non_ws = data.iter().take_while(|b| is_ws(**b)).count();
    let trimmed = data.get(first_non_ws..).unwrap_or_default();
    if HTML_TAGS.iter().any(|tag| html_match(tag, trimmed)) {
        return "text/html; charset=utf-8";
    }
    for sig in SIGNATURES {
        if let Some(ct) = sig.matches(data, trimmed) {
            return ct;
        }
    }
    if text_match(trimmed) {
        return "text/plain; charset=utf-8";
    }
    "application/octet-stream"
}

fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn html_match(tag: &[u8], data: &[u8]) -> bool {
    if data.len() < tag.len() + 1 {
        return false;
    }
    let same = tag.iter().zip(data).all(|(&t, &d)| {
        let d = if t.is_ascii_uppercase() { d & 0xDF } else { d };
        t == d
    });
    same && matches!(data.get(tag.len()), Some(b' ' | b'>'))
}

impl Sig {
    fn matches(&self, data: &[u8], trimmed: &[u8]) -> Option<&'static str> {
        match self {
            Self::Exact(sig, ct) => data.starts_with(sig).then_some(*ct),
            Self::Masked {
                mask,
                pat,
                skip_ws,
                ct,
            } => {
                let data = if *skip_ws { trimmed } else { data };
                if mask.len() != pat.len() || data.len() < pat.len() {
                    return None;
                }
                pat.iter()
                    .zip(mask.iter())
                    .zip(data)
                    .all(|((p, m), d)| d & m == *p)
                    .then_some(*ct)
            }
            Self::Mp4 => mp4_match(data).then_some("video/mp4"),
        }
    }
}

fn mp4_match(data: &[u8]) -> bool {
    let Some(size) = data.get(..4) else {
        return false;
    };
    if data.len() < 12 {
        return false;
    }
    let box_size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]);
    let Ok(box_size) = usize::try_from(box_size) else {
        return false;
    };
    if data.len() < box_size || box_size % 4 != 0 {
        return false;
    }
    if data.get(4..8) != Some(b"ftyp".as_slice()) {
        return false;
    }
    let mut st = 8;
    while st < box_size {
        // 第 12–15 字节是版本号, 跳过。
        if st != 12 && data.get(st..st + 3) == Some(b"mp4".as_slice()) {
            return true;
        }
        st += 4;
    }
    false
}

fn text_match(data: &[u8]) -> bool {
    !data.iter().any(|&b| {
        b <= 0x08 || b == 0x0B || (0x0E..=0x1A).contains(&b) || (0x1C..=0x1F).contains(&b)
    })
}

#[cfg(test)]
mod tests {
    use super::detect_content_type;

    #[test]
    fn matches_go_detect_content_type() {
        for (data, want) in [
            (&b""[..], "text/plain; charset=utf-8"),
            (b"image bytes", "text/plain; charset=utf-8"),
            (b"%PDF-1.7\n", "application/pdf"),
            (b"\x89PNG\x0D\x0A\x1A\x0Arest", "image/png"),
            (b"\xFF\xD8\xFF\xE0", "image/jpeg"),
            (b"  <html>", "text/html; charset=utf-8"),
            (b"<htmlx", "text/plain; charset=utf-8"),
            (b"RIFF\x01\x02\x03\x04WEBPVP8 ", "image/webp"),
            (
                b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom",
                "video/mp4",
            ),
            (b"\x00\x01\x02", "application/octet-stream"),
        ] {
            assert_eq!(detect_content_type(data), want, "{data:?}");
        }
    }
}
