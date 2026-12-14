//! multipart/signed 的拆装 (RFC 1847 / RFC 8551)。
//!
//! 头与正文按字节处理: 待签的邮件可能带未编码的 8 位内容 (附件、旧字符集), 不能先转成 UTF-8。

use std::collections::HashMap;

use base64::{Engine, engine::general_purpose::STANDARD};

use super::SmimeError;

/// 嵌套的 multipart 最多几层。
const MAX_DEPTH: usize = 20;

/// 把一封完整的 RFC 5322 邮件改成 multipart/signed:
/// 原邮件的 Content-* 头与正文成为被签名部件, 其余头 (From、To、Subject、Date、Message-ID…) 留在外层。
///
/// 被签名部件必须一字节不差地到达收件人, 所以先规范化: 换行一律 CRLF, 未编码 (7bit/8bit/binary)
/// 的叶子部件改成 quoted-printable (文本) 或 base64 (其他)。这样每行都短、只有 7 位字符,
/// 中途的服务器没有理由改写它 (比如去掉行尾空格或转换 8 位编码)。
///
/// `sign` 对被签名部件的原始字节给出 DER 编码的 CMS 签名 (如 [`super::Signer::sign`])。
pub fn sign_message(
    raw: &[u8],
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, SmimeError>,
) -> Result<Vec<u8>, SmimeError> {
    let mut rnd = [0u8; 12];
    getrandom::fill(&mut rnd).map_err(|_| SmimeError::Random)?;
    sign_message_with(raw, sign, rnd)
}

/// [`sign_message`] 的实现, 分隔线用的随机数由调用方给出。
fn sign_message_with(
    raw: &[u8],
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, SmimeError>,
    rnd: [u8; 12],
) -> Result<Vec<u8>, SmimeError> {
    let raw = to_crlf(raw);
    let (headers, body) = split_entity(&raw)?;
    let mut outer = Vec::new();
    let mut content = Vec::new();
    for h in headers {
        let name = header_name(&h).to_ascii_lowercase();
        if name.starts_with(b"content-") {
            content.push(h);
        } else if !matches!(name.as_slice(), b"mime-version" | b"bcc" | b"resent-bcc") {
            outer.push(h);
        }
    }
    if content.is_empty() {
        content.push(b"Content-Type: text/plain; charset=us-ascii".to_vec());
    }
    let inner = normalize_entity(content, body, 0)?;
    let signature = sign(&inner)?;

    let boundary = format!(
        "----=_smime_{}",
        rnd.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let mut out = Vec::with_capacity(inner.len() + signature.len() * 2 + 1024);
    for h in &outer {
        out.extend_from_slice(h);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"MIME-Version: 1.0\r\n");
    out.extend_from_slice(
        format!(
            "Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256;\r\n boundary=\"{boundary}\"\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(
        b"\r\nThis is a cryptographically signed message in MIME format.\r\n\r\n",
    );
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(&inner);
    out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    out.extend_from_slice(b"Content-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\n");
    out.extend_from_slice(b"Content-Transfer-Encoding: base64\r\n");
    out.extend_from_slice(b"Content-Disposition: attachment; filename=\"smime.p7s\"\r\n");
    out.extend_from_slice(b"Content-Description: S/MIME Cryptographic Signature\r\n\r\n");
    out.extend_from_slice(&base64_lines(&signature));
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(out)
}

/// 把单独的 LF 或 CR 都换成 CRLF。
pub(super) fn to_crlf(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + b.len() / 40);
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'\r' => {
                out.extend_from_slice(b"\r\n");
                if b.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'\n' => out.extend_from_slice(b"\r\n"),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 拆出头 (折行合并成一项, 保留原样的 CRLF 与缩进) 与正文。
pub(super) fn split_entity(raw: &[u8]) -> Result<(Vec<Vec<u8>>, &[u8]), SmimeError> {
    let (head, body) = match raw.strip_prefix(b"\r\n") {
        Some(body) => (&raw[..0], body),
        None => {
            let i =
                find(raw, b"\r\n\r\n").ok_or(SmimeError::Mime("message has no body separator"))?;
            (&raw[..i], &raw[i + 4..])
        }
    };
    let mut headers: Vec<Vec<u8>> = Vec::new();
    if !head.is_empty() {
        for line in split_crlf(head) {
            if (line.starts_with(b" ") || line.starts_with(b"\t"))
                && let Some(last) = headers.last_mut()
            {
                last.extend_from_slice(b"\r\n");
                last.extend_from_slice(line);
                continue;
            }
            headers.push(line.to_vec());
        }
    }
    Ok((headers, body))
}

/// 按 CRLF 拆行 (同 Go 的 `strings.Split(s, "\r\n")`)。
fn split_crlf(mut s: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while let Some(i) = find(s, b"\r\n") {
        out.push(&s[..i]);
        s = &s[i + 2..];
    }
    out.push(s);
    out
}

fn header_name(h: &[u8]) -> &[u8] {
    match h.iter().position(|&c| c == b':') {
        Some(i) if i > 0 => h[..i].trim_ascii(),
        _ => b"",
    }
}

/// 第一个名为 `name` 的头的值: 折行换成空格, 去掉首尾空白。
pub(super) fn header_value(headers: &[Vec<u8>], name: &str) -> String {
    for h in headers {
        if header_name(h).eq_ignore_ascii_case(name.as_bytes()) {
            let colon = h.iter().position(|&c| c == b':').unwrap_or(0);
            let v = String::from_utf8_lossy(&h[colon + 1..]);
            return v
                .replace("\r\n ", " ")
                .replace("\r\n\t", " ")
                .trim()
                .to_owned();
        }
    }
    String::new()
}

fn with_header(headers: Vec<Vec<u8>>, name: &str, value: &str) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = headers
        .into_iter()
        .filter(|h| !header_name(h).eq_ignore_ascii_case(name.as_bytes()))
        .collect();
    out.push(format!("{name}: {value}").into_bytes());
    out
}

/// 返回 headers + body 规范化后的 MIME 部件 (头、空行、正文)。
fn normalize_entity(
    headers: Vec<Vec<u8>>,
    body: &[u8],
    depth: usize,
) -> Result<Vec<u8>, SmimeError> {
    if depth > MAX_DEPTH {
        return Err(SmimeError::Mime("MIME structure too deep"));
    }
    let (media_type, params) = parse_media_type(&header_value(&headers, "Content-Type"))
        .unwrap_or_else(|| ("text/plain".to_owned(), HashMap::new()));
    let cte = header_value(&headers, "Content-Transfer-Encoding").to_ascii_lowercase();

    let boundary = params.get("boundary").filter(|b| !b.is_empty());
    if let (true, Some(boundary)) = (media_type.starts_with("multipart/"), boundary) {
        let split = split_multipart(body, boundary)?;
        let mut out = Vec::new();
        if !split.preamble.is_empty() {
            out.extend_from_slice(split.preamble);
            out.extend_from_slice(b"\r\n");
        }
        for p in split.parts {
            let (h, b) = split_entity(p)?;
            let n = normalize_entity(h, b, depth + 1)?;
            out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            out.extend_from_slice(&n);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        out.extend_from_slice(split.epilogue);
        return Ok(join(&headers, &out));
    }

    if cte == "base64" || cte == "quoted-printable" {
        return Ok(join(&headers, body));
    }
    if media_type.starts_with("message/") && is_7bit_safe(body) {
        // message/* 不允许 base64 与 quoted-printable (RFC 2046 5.2), 能原样过就原样。
        return Ok(join(&headers, body));
    }
    if media_type.starts_with("text/") {
        let qp = quoted_printable(body);
        let headers = with_header(headers, "Content-Transfer-Encoding", "quoted-printable");
        return Ok(join(&headers, &to_crlf(&qp)));
    }
    let headers = with_header(headers, "Content-Transfer-Encoding", "base64");
    Ok(join(&headers, &base64_lines(body)))
}

fn join(headers: &[Vec<u8>], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for h in headers {
        out.extend_from_slice(h);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

/// 拆开的 multipart 正文。
pub(super) struct Multipart<'a> {
    pub parts: Vec<&'a [u8]>,
    pub preamble: &'a [u8],
    pub epilogue: &'a [u8],
}

/// 按 RFC 2046 5.1.1 拆分: 分隔线前的 CRLF 属于分隔线。
pub(super) fn split_multipart<'a>(
    body: &'a [u8],
    boundary: &str,
) -> Result<Multipart<'a>, SmimeError> {
    if boundary.is_empty() || boundary.len() > 70 || boundary.contains(['\r', '\n']) {
        return Err(SmimeError::Mime("invalid boundary"));
    }
    let delim = format!("--{boundary}");
    let delim = delim.as_bytes();
    let mut starts = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let rest = &body[at..];
        let (line, more) = match find(rest, b"\r\n") {
            Some(i) => (&rest[..i], true),
            None => (rest, false),
        };
        if let Some(tail) = line.strip_prefix(delim) {
            let tail = trim_right_space_tab(tail);
            if tail.is_empty() || tail == b"--" {
                starts.push(at);
                if !tail.is_empty() {
                    break;
                }
            }
        }
        if !more {
            break;
        }
        at += line.len() + 2;
    }
    let Some(&first) = starts.first() else {
        return Err(SmimeError::Mime("multipart boundary not found"));
    };
    let preamble = if first >= 2 {
        &body[..first - 2]
    } else {
        &body[..0]
    };
    let mut parts = Vec::new();
    for (k, &at) in starts.iter().enumerate() {
        let rest = &body[at + delim.len()..];
        if rest.starts_with(b"--") {
            // 结束分隔线; 之后是 epilogue (跳过分隔线所在行的剩余部分)。
            let epilogue = match find(rest, b"\r\n") {
                Some(e) => &rest[e + 2..],
                None => &rest[..0],
            };
            return Ok(Multipart {
                parts,
                preamble,
                epilogue,
            });
        }
        let Some(line_end) = find(rest, b"\r\n") else {
            break;
        };
        let part_start = at + delim.len() + line_end + 2;
        let mut part_end = match starts.get(k + 1) {
            Some(&next) => next.saturating_sub(2),
            None => body.len(),
        };
        if part_end < part_start {
            part_end = part_start;
        }
        parts.push(&body[part_start..part_end]);
    }
    Err(SmimeError::Mime("multipart has no closing boundary"))
}

fn trim_right_space_tab(mut b: &[u8]) -> &[u8] {
    while let Some((&last, rest)) = b.split_last() {
        if last != b' ' && last != b'\t' {
            break;
        }
        b = rest;
    }
    b
}

fn is_7bit_safe(b: &[u8]) -> bool {
    let mut line_len = 0;
    for &c in b {
        if c >= 0x80 || c == 0 {
            return false;
        }
        if c == b'\n' {
            line_len = 0;
            continue;
        }
        line_len += 1;
        if line_len > 998 {
            return false;
        }
    }
    true
}

pub(super) fn base64_lines(data: &[u8]) -> Vec<u8> {
    let enc = STANDARD.encode(data);
    let mut out = Vec::with_capacity(enc.len() + enc.len() / 38 + 2);
    for line in enc.as_bytes().chunks(76) {
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// quoted-printable 编码, 逐字节与 Go 的 `mime/quotedprintable.Writer` 相同:
/// 每行最多 76 个字符, 行尾的空格或制表符编码, CR、LF、CRLF 都换成 CRLF。
fn quoted_printable(p: &[u8]) -> Vec<u8> {
    const LINE_MAX: usize = 76;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    struct W {
        out: Vec<u8>,
        line: Vec<u8>,
        cr: bool,
    }
    impl W {
        fn flush(&mut self) {
            self.out.append(&mut self.line);
        }
        fn insert_crlf(&mut self) {
            self.line.extend_from_slice(b"\r\n");
            self.flush();
        }
        fn soft_break(&mut self) {
            self.line.push(b'=');
            self.insert_crlf();
        }
        fn encode(&mut self, b: u8) {
            if LINE_MAX - 1 < self.line.len() + 3 {
                self.soft_break();
            }
            self.line.extend_from_slice(&[
                b'=',
                HEX[usize::from(b >> 4)],
                HEX[usize::from(b & 15)],
            ]);
        }
        /// 缓冲里最后一个字节是空格或制表符时把它编码。
        fn check_last_byte(&mut self) {
            if let Some(&b) = self.line.last()
                && (b == b' ' || b == b'\t')
            {
                self.line.pop();
                self.encode(b);
            }
        }
        fn write(&mut self, b: u8) {
            if b == b'\n' || b == b'\r' {
                // 前一个字节是 \r 时 CRLF 已经插入过了。
                if self.cr && b == b'\n' {
                    self.cr = false;
                    return;
                }
                if b == b'\r' {
                    self.cr = true;
                }
                self.check_last_byte();
                self.insert_crlf();
                return;
            }
            if self.line.len() == LINE_MAX - 1 {
                self.soft_break();
            }
            self.line.push(b);
            self.cr = false;
        }
    }
    let mut w = W {
        out: Vec::with_capacity(p.len() * 3 / 2),
        line: Vec::with_capacity(LINE_MAX + 2),
        cr: false,
    };
    for &b in p {
        let literal = (b'!'..=b'~').contains(&b) && b != b'=';
        if literal || b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
            w.write(b);
        } else {
            w.encode(b);
        }
    }
    w.check_last_byte();
    w.flush();
    w.out
}

/// Go 的 `mime.ParseMediaType`: 返回小写的媒体类型与参数 (参数名小写); 格式不对时返回 `None`。
pub(super) fn parse_media_type(v: &str) -> Option<(String, HashMap<String, String>)> {
    let (base, mut rest) = match v.find(';') {
        Some(i) => (&v[..i], &v[i..]),
        None => (v, ""),
    };
    let media_type = base.trim().to_ascii_lowercase();
    let (major, sub) = match media_type.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (media_type.as_str(), None),
    };
    if major.is_empty() || !major.chars().all(is_token_char) {
        return None;
    }
    if let Some(sub) = sub
        && (sub.is_empty() || !sub.chars().all(is_token_char))
    {
        return None;
    }
    let mut params = HashMap::new();
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.is_empty() {
            break;
        }
        let Some((key, value, next)) = consume_param(rest) else {
            if rest.trim() == ";" {
                break; // 末尾多一个分号
            }
            return None;
        };
        if params.insert(key, value).is_some() {
            return None; // 重复的参数
        }
        rest = next;
    }
    Some((media_type, params))
}

fn is_token_char(c: char) -> bool {
    c > ' ' && c < '\x7f' && !"()<>@,;:\\\"/[]?=".contains(c)
}

fn consume_token(v: &str) -> (&str, &str) {
    let end = v.find(|c| !is_token_char(c)).unwrap_or(v.len());
    (&v[..end], &v[end..])
}

/// `; key=value`, 返回 (小写的键, 值, 剩余)。
fn consume_param(v: &str) -> Option<(String, String, &str)> {
    let rest = v
        .strip_prefix(';')?
        .trim_start_matches([' ', '\t', '\r', '\n']);
    let (key, rest) = consume_token(rest);
    if key.is_empty() {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
    let rest = rest
        .strip_prefix('=')?
        .trim_start_matches([' ', '\t', '\r', '\n']);
    let (value, rest) = consume_value(rest)?;
    Some((key.to_ascii_lowercase(), value, rest))
}

fn consume_value(v: &str) -> Option<(String, &str)> {
    let Some(quoted) = v.strip_prefix('"') else {
        let (t, rest) = consume_token(v);
        return (!t.is_empty()).then(|| (t.to_owned(), rest));
    };
    let mut out = String::new();
    let mut chars = quoted.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &quoted[i + 1..])),
            '\r' | '\n' => return None,
            // 只有特殊字符前的反斜杠是转义 (同 Go)。
            '\\' if chars
                .peek()
                .is_some_and(|&(_, n)| "()<>@,;:\\\"/[]?=".contains(n)) =>
            {
                if let Some((_, n)) = chars.next() {
                    out.push(n);
                }
            }
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smime::cms::sign_detached;
    use crate::smime::testkit::{self, Kind, NOW, SAMPLE};

    /// 测试用: 解开 quoted-printable (软换行去掉, =XX 还原)。
    fn qp_decode(b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(&c) = b.get(i) {
            if c == b'=' {
                if b.get(i + 1..i + 3) == Some(b"\r\n") {
                    i += 3;
                    continue;
                }
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).expect("hex");
                out.push(u8::from_str_radix(hex, 16).expect("hex"));
                i += 3;
                continue;
            }
            out.push(c);
            i += 1;
        }
        out
    }

    #[test]
    fn sign_message_moves_content_into_signed_part() {
        let c = testkit::self_signed(Kind::Rsa, "martin@example.cz", vec![]);
        let key = c.software_key();
        let mut signed_content = Vec::new();
        let out = sign_message_with(
            SAMPLE,
            |content| {
                signed_content = content.to_vec();
                sign_detached(content, &key, &c.leaf, &[], NOW)
            },
            [7; 12],
        )
        .expect("sign");
        let flat = String::from_utf8_lossy(&out).replace("\r\n", "");
        assert!(
            !flat.contains('\n') && !flat.contains('\r'),
            "output has bare line breaks"
        );
        assert!(
            signed_content.iter().all(|&b| b < 0x80),
            "signed part is not 7-bit"
        );

        let (headers, body) = split_entity(&out).expect("entity");
        assert_eq!(header_value(&headers, "Subject"), "Zkouška");
        assert_eq!(header_value(&headers, "Message-ID"), "<x@example.cz>");
        let (mt, params) =
            parse_media_type(&header_value(&headers, "Content-Type")).expect("content-type");
        assert_eq!(mt, "multipart/signed");
        assert_eq!(params["protocol"], "application/pkcs7-signature");
        assert_eq!(params["micalg"], "sha-256");
        assert_eq!(
            String::from_utf8_lossy(&out)
                .matches("MIME-Version")
                .count(),
            1,
            "MIME-Version must appear once"
        );

        // 第一部分的字节必须与签名时的一致 (按 RFC 1847 拆出来)。
        let split = split_multipart(body, &params["boundary"]).expect("multipart");
        assert_eq!(split.parts.len(), 2);
        assert_eq!(
            split.parts[0],
            signed_content.as_slice(),
            "first part differs from the signed content"
        );
        let (sh, sb) = split_entity(split.parts[1]).expect("signature part");
        assert_eq!(header_value(&sh, "Content-Transfer-Encoding"), "base64");
        let sig = STANDARD
            .decode(String::from_utf8_lossy(sb).replace("\r\n", ""))
            .expect("base64");
        crate::smime::cms::tests::verify_cms(&sig, &signed_content, &c.leaf);

        // 内容仍能被完整读出: 文本保留行尾空格与变音符, 附件字节不变。
        let (ih, ib) = split_entity(&signed_content).expect("inner");
        let (_, ip) = parse_media_type(&header_value(&ih, "Content-Type")).expect("inner type");
        let outer = split_multipart(ib, &ip["boundary"]).expect("outer parts");
        let mut texts = Vec::new();
        let mut bin = Vec::new();
        for p in outer.parts {
            let (h, b) = split_entity(p).expect("part");
            let (ct, pp) = parse_media_type(&header_value(&h, "Content-Type")).expect("type");
            if ct.starts_with("multipart/") {
                for q in split_multipart(b, &pp["boundary"]).expect("alt").parts {
                    let (qh, qb) = split_entity(q).expect("alt part");
                    assert_eq!(
                        header_value(&qh, "Content-Transfer-Encoding"),
                        "quoted-printable"
                    );
                    texts.push(String::from_utf8(qp_decode(qb)).expect("utf-8"));
                }
            } else if ct == "application/octet-stream" {
                bin = STANDARD
                    .decode(String::from_utf8_lossy(b).replace("\r\n", ""))
                    .expect("base64");
            }
        }
        assert_eq!(
            texts,
            vec![
                "Příliš žluťoučký kůň   \r\ndruhý řádek".to_owned(),
                "<p>Ahoj</p>".to_owned()
            ]
        );
        assert_eq!(bin, b"\x01\x02\xff binary");
    }

    #[test]
    fn multipart_line_grammar() {
        let body = b"--unit \t\r\nfirst\r\n--unitSuffix\r\nordinary line\r\n--unit--suffix\r\nstill first\r\n--unit\t\r\nsecond\r\n--unit-- \t\r\n";
        let split = split_multipart(body, "unit").expect("split");
        assert_eq!(split.parts.len(), 2);
        assert!(find(split.parts[0], b"still first").is_some());
        assert_eq!(split.parts[1], b"second");
    }

    #[test]
    fn quoted_printable_like_go() {
        assert_eq!(quoted_printable(b"a b  \r\nc"), b"a b =20\r\nc");
        assert_eq!(quoted_printable(b"x=y\n"), b"x=3Dy\r\n");
        assert_eq!(quoted_printable("ř".as_bytes()), b"=C5=99");
        let long = quoted_printable(&[b'a'; 100]);
        assert_eq!(&long[..77], [&[b'a'; 75][..], b"=\r"].concat().as_slice());
        assert!(long.split(|&b| b == b'\n').all(|l| l.len() <= 77));
        assert_eq!(qp_decode(&long), vec![b'a'; 100]);
    }

    #[test]
    fn parse_media_types() {
        let (t, p) = parse_media_type("Multipart/Mixed; boundary=\"a b\"; X=1;").expect("parse");
        assert_eq!(t, "multipart/mixed");
        assert_eq!(p["boundary"], "a b");
        assert_eq!(p["x"], "1");
        assert!(parse_media_type("text/plain; a=1; a=2").is_none());
        assert!(parse_media_type("text/plain; a").is_none());
        assert!(parse_media_type("").is_none());
    }
}
