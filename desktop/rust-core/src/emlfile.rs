//! 在本地解析 .eml 原文 (RFC 5322 / MIME), 给阅读栏打开本机文件与邮件里的 .eml 附件用。
//!
//! 不经过邮件服务器: 打开一个文件不该要求联网, 文件也不出本机。拆分规则与 syncer 取服务器正文时一致:
//! HTML 正文只收 text/html 部件, 纯文本只收 text/plain; 只有 HTML 时转出纯文本 ([`HtmlToText`]);
//! 带 Content-ID 且没有声明为附件的部件是正文里的内嵌图片。
//!
//! 解析结果由调用方登记在内存里, 邮件 id 是 `eml:<原文摘要>` ([`email_id`]), 第 i 个部件的 blob id 是
//! `eml:<摘要>:<i>` ([`part_id`]), 原文的 blob id 与邮件 id 相同。同一份原文得到同一个 id, 译文缓存可以复用。

mod detail;
mod error;
mod headers;
mod id;

use jiff::Timestamp;
use mail_parser::{MessageParser, MessagePart};

pub use detail::{Attachment, Detail, Unsubscribe};
pub use error::EmlError;
pub use headers::{Address, Header};
pub use id::{ID_PREFIX, IdPart, email_id, parse_id, part_id, token};

/// 能打开的 .eml 大小上限, 与导入 .eml 相同。
pub const MAX_BYTES: usize = 64 << 20;

/// 正文 (纯文本与 HTML 各自) 的上限, 与 syncer 取服务器正文相同: 再大阅读栏也渲染不完。
const MAX_BODY_BYTES: usize = 1 << 20;

/// HTML 正文转纯文本 (Go 的 `internal/htmltext`, 尚未移植)。只有 HTML 正文时用它填 [`Message::text`]。
pub trait HtmlToText {
    fn convert(&self, html: &str) -> String;
}

/// 一个附件或内嵌部件, `data` 是解码后的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub content_type: String,
    pub name: String,
    pub cid: String,
    pub inline: bool,
    pub data: Vec<u8>,
}

/// 解析结果。`parts` 的下标就是部件编号, 阅读栏经它取附件与内嵌图片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub raw: Vec<u8>,
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    /// 没有 Date 头也没有可用的 Received 头时为 `None` (Go 的零值时间)。
    pub date: Option<Timestamp>,
    pub message_id: String,
    pub in_reply_to: String,
    pub text: String,
    pub html: String,
    pub parts: Vec<Part>,
    /// 顶层邮件头, 按出现顺序 (最上面的是最后一跳加的), 供退订头与「查看详情」解析。
    pub headers: Vec<Header>,
    /// 带 S/MIME 签名 (multipart/signed 或不透明签名)。
    pub signed: bool,
}

/// 解析一封邮件的原文。尽量多显示: 字符集或传输编码不认识的部件按原样保留,
/// 损坏的部件 (base64 有误、文件被截断、缺分隔符) 留下读到的部分;
/// 只有邮件头都读不出来才算失败。
pub fn parse(raw: &[u8], html_text: &impl HtmlToText) -> Result<Message, EmlError> {
    if raw.len() > MAX_BYTES {
        return Err(EmlError::TooLarge);
    }
    let parsed = MessageParser::default()
        .parse(raw)
        .ok_or(EmlError::NoHeaders)?;
    let root = parsed.root();
    if root.headers().is_empty() {
        return Err(EmlError::NoHeaders);
    }

    let h = root.headers();
    let top = content_type(&root.root_part());
    let mut m = Message {
        raw: raw.to_vec(),
        subject: headers::text(&h, "Subject"),
        from: headers::addresses(&h, "From"),
        to: headers::addresses(&h, "To"),
        cc: headers::addresses(&h, "Cc"),
        bcc: headers::addresses(&h, "Bcc"),
        reply_to: headers::addresses(&h, "Reply-To"),
        date: headers::message_date(&h),
        message_id: headers::first_id(&h, "Message-ID"),
        in_reply_to: headers::first_id(&h, "In-Reply-To"),
        text: String::new(),
        html: String::new(),
        parts: Vec::new(),
        headers: headers::list(&h),
        signed: is_signed_type(&top),
    };

    let mut texts = Vec::new();
    let mut htmls = Vec::new();
    for part in root.parts() {
        if part.is_multipart() {
            continue;
        }
        let ct = content_type(&part);
        // 缺分隔符的 multipart 拆不出部件, 不当成附件 (Go 版在这里读到错误就停下)。
        if ct.starts_with("multipart/") {
            continue;
        }
        let disposition = headers::part_disposition(&part);
        let attachment_disposition = disposition.eq_ignore_ascii_case("attachment");
        let mut name = headers::part_name(&part);
        let cid = part
            .content_id()
            .map(|c| c.trim_matches(['<', '>', ' ']).to_owned())
            .unwrap_or_default();
        let attached = attachment_disposition || (!name.is_empty() && cid.is_empty());

        if !attached && (ct == "text/plain" || ct == "text/html") {
            let body = limit(text_of(&part), MAX_BODY_BYTES);
            if ct == "text/html" {
                htmls.push(body);
            } else {
                texts.push(body);
            }
            continue;
        }

        let data = data_of(&part, &ct);
        if ct == "message/rfc822" && name.is_empty() {
            name = format!("{}.eml", inner_subject(&data));
        }
        m.parts.push(Part {
            inline: !cid.is_empty() && !attachment_disposition,
            content_type: ct,
            name,
            cid,
            data,
        });
    }
    if texts.is_empty() && htmls.is_empty() && m.parts.is_empty() {
        // 连一个部件都没拆出来 (比如 multipart 却没有分隔符): 邮件头之后的内容当纯文本显示。
        let body = split_once(raw, b"\r\n\r\n").or_else(|| split_once(raw, b"\n\n"));
        if let Some(body) = body {
            let body = body.get(..MAX_BODY_BYTES).unwrap_or(body);
            texts.push(headers::fix_text(body));
        }
    }

    m.text = texts.join("\n");
    m.html = htmls.join("\n");
    if m.text.is_empty() && !m.html.is_empty() {
        m.text = html_text.convert(&m.html);
    }
    Ok(m)
}

/// 部件的媒体类型 (小写, 不带参数); 没有 Content-Type 时按 text/plain。
fn content_type(part: &MessagePart<'_>) -> String {
    match part.content_type() {
        Some(ct) => match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub).to_ascii_lowercase(),
            None => ct.ctype().to_ascii_lowercase(),
        },
        None => "text/plain".to_owned(),
    }
}

/// 文字部件按声明的字符集解码; 解不出时按字节保留 (不合法的 UTF-8 按 GB18030 试一次)。
fn text_of(part: &MessagePart<'_>) -> String {
    match part.text() {
        Some(text) => text.into_owned(),
        None => headers::fix_text(&part.decoded()),
    }
}

/// 附件内容: 解开传输编码; 声明了字符集的 text/* 再按字符集转成 UTF-8 (与 go-message 读部件的结果相同)。
fn data_of(part: &MessagePart<'_>, ct: &str) -> Vec<u8> {
    let charset = part
        .content_type()
        .is_some_and(|c| c.attribute("charset").is_some());
    if ct.starts_with("text/")
        && charset
        && let Some(text) = part.text()
    {
        return text.into_owned().into_bytes();
    }
    part.decoded().into_owned()
}

/// 截到 `max` 字节以内 (不切开字符)。
fn limit(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

fn split_once<'a>(raw: &'a [u8], sep: &[u8]) -> Option<&'a [u8]> {
    raw.windows(sep.len())
        .position(|w| w == sep)
        .and_then(|at| raw.get(at + sep.len()..))
}

/// 转发来的邮件 (message/rfc822) 没有文件名时用的名字: 它自己的主题, 读不出时用 message。
fn inner_subject(raw: &[u8]) -> String {
    let parsed = MessageParser::default().parse(raw);
    let subject = parsed
        .as_ref()
        .map(|m| headers::text(&m.root().headers(), "Subject"))
        .unwrap_or_default();
    let subject = subject.trim();
    if subject.is_empty() {
        "message".to_owned()
    } else {
        subject.to_owned()
    }
}

fn is_signed_type(t: &str) -> bool {
    matches!(
        t,
        "multipart/signed" | "application/pkcs7-mime" | "application/x-pkcs7-mime"
    )
}

fn is_signature_part(t: &str) -> bool {
    t == "application/pkcs7-signature" || t == "application/x-pkcs7-signature"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用的 HTML 转文本: 去掉标签。真实实现在 htmltext 模块 (尚未移植)。
    struct StripTags;

    impl HtmlToText for StripTags {
        fn convert(&self, html: &str) -> String {
            let mut out = String::new();
            let mut in_tag = false;
            for c in html.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    c if !in_tag => out.push(c),
                    _ => {}
                }
            }
            out
        }
    }

    fn crlf(s: &str) -> Vec<u8> {
        s.replace('\n', "\r\n").into_bytes()
    }

    fn at(s: &str) -> Timestamp {
        s.parse().expect("timestamp")
    }

    fn parse(raw: &[u8]) -> Result<Message, EmlError> {
        super::parse(raw, &StripTags)
    }

    #[test]
    fn parse_alternative_with_inline_image_and_attachments() {
        let raw = crlf(
            "From: =?UTF-8?B?5byg5LiJ?= <zhang@example.com>
To: Bob <bob@example.com>, carol@example.com
Cc: dave@example.com
Subject: =?UTF-8?B?5rWL6K+V6YKu5Lu2?=
Date: Fri, 27 Nov 2026 10:00:00 +0800
Message-ID: <abc@example.com>
In-Reply-To: <parent@example.com>
List-Unsubscribe: <https://example.com/u>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"mix\"

--mix
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: multipart/alternative; boundary=\"alt\"

--alt
Content-Type: text/plain; charset=utf-8

Hello plain
--alt
Content-Type: text/html; charset=utf-8

<p>Hello <img src=\"cid:logo@x\"></p>
--alt--
--rel
Content-Type: image/png
Content-ID: <logo@x>
Content-Transfer-Encoding: base64

iVBORw0KGgo=
--rel--
--mix
Content-Type: application/pdf
Content-Disposition: attachment; filename*=UTF-8''%E6%8A%A5%E5%91%8A.pdf
Content-Transfer-Encoding: base64

JVBERi0=
--mix
Content-Type: message/rfc822
Content-Disposition: attachment; filename=\"inner.eml\"

Subject: inner
From: x@example.com

inner body
--mix--
",
        );
        let m = parse(&raw).expect("parse");
        assert_eq!(m.subject, "测试邮件");
        assert_eq!(
            m.from,
            vec![Address {
                name: "张三".into(),
                email: "zhang@example.com".into()
            }]
        );
        assert_eq!(m.to.len(), 2, "to = {:?}", m.to);
        assert_eq!(m.to[1].email, "carol@example.com");
        assert_eq!(m.cc.len(), 1);
        assert_eq!(m.message_id, "abc@example.com");
        assert_eq!(m.in_reply_to, "parent@example.com");
        assert_eq!(m.date, Some(at("2026-11-27T02:00:00Z")), "date");
        assert_eq!(m.text.trim(), "Hello plain");
        assert!(m.html.contains("cid:logo@x"), "html = {:?}", m.html);
        assert_eq!(m.parts.len(), 3, "parts = {:?}", m.parts);
        let (img, pdf, inner) = (&m.parts[0], &m.parts[1], &m.parts[2]);
        assert_eq!(img.content_type, "image/png");
        assert_eq!(img.cid, "logo@x");
        assert!(img.inline);
        assert_eq!(img.data.get(..4), Some(&b"\x89PNG"[..]));
        assert_eq!(pdf.name, "报告.pdf");
        assert!(!pdf.inline);
        assert_eq!(pdf.data, b"%PDF-");
        assert_eq!(inner.content_type, "message/rfc822");
        assert_eq!(inner.name, "inner.eml");
        assert!(String::from_utf8_lossy(&inner.data).contains("inner body"));
        assert!(
            m.headers
                .iter()
                .any(|h| h.name == "List-Unsubscribe" && h.value.contains("https://example.com/u")),
            "headers missing List-Unsubscribe: {:?}",
            m.headers
        );

        let d = m.detail("acc", "eml:x", "eml:x", |i| format!("eml:x:{i}"));
        assert!(d.has_attachment);
        assert_eq!(d.attachment_names, vec!["报告.pdf", "inner.eml"]);
        assert_eq!(d.attachments[0].blob_id, "eml:x:0");
        assert!(d.body_fetched);
        assert!(d.mdn_sent);
    }

    #[test]
    fn parse_legacy_charset_and_html_only() {
        // GBK 编码的「你好」, 正文只有 HTML。
        let raw = b"Subject: =?GBK?B?xOO6ww==?=\r\nFrom: a@example.com\r\nContent-Type: text/html; charset=GBK\r\n\r\n<p>\xc4\xe3\xba\xc3</p>\r\n";
        let m = parse(raw).expect("parse");
        assert_eq!(m.subject, "你好");
        assert!(m.html.contains("你好"), "html = {:?}", m.html);
        assert_eq!(m.text.trim(), "你好");
    }

    #[test]
    fn parse_signed_and_bad_address() {
        let raw = crlf(
            "From: not an address at all
Subject: signed
Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=\"s\"

--s
Content-Type: text/plain

body
--s
Content-Type: application/pkcs7-signature; name=smime.p7s
Content-Transfer-Encoding: base64

MIIB
--s--
",
        );
        let m = parse(&raw).expect("parse");
        assert!(m.signed);
        assert_eq!(m.from.len(), 1, "from = {:?}", m.from);
        assert!(!m.from[0].name.is_empty());
        let d = m.detail("acc", "id", "raw", |_| "p".to_owned());
        assert!(!d.has_attachment, "signature part counted as attachment");
    }

    #[test]
    fn parse_rejects_non_email() {
        assert!(parse(b"").is_err(), "empty file parsed");
    }

    #[test]
    fn parse_keeps_what_it_can_from_damaged_mail() {
        let cases = [
            (
                "bad base64",
                "Subject: a\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhello body\r\n--b\r\nContent-Type: application/pdf\r\nContent-Transfer-Encoding: base64\r\n\r\n!!!notbase64!!!\r\n--b--\r\n",
            ),
            (
                "truncated",
                "Subject: a\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhello body\r\n--b\r\nContent-Type: text/plain\r\n\r\nmore",
            ),
            (
                "no boundary",
                "Subject: a\r\nContent-Type: multipart/mixed\r\n\r\nhello body\r\n",
            ),
        ];
        for (name, raw) in cases {
            let m = parse(raw.as_bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(m.text.contains("hello body"), "{name}: text = {:?}", m.text);
        }
    }

    #[test]
    fn parse_unlabelled_gbk_headers_and_received_date() {
        // 发件人名字与主题直接写 GBK 字节, 没有 RFC 2047 编码; 也没有 Date 头。
        let raw = [
            &b"From: \xd5\xc5\xc8\xfd <zhang@example.com>\r\n"[..],
            b"Subject: \xc4\xe3\xba\xc3\r\n",
            b"Received: from mx.example.com by mail.example.com; Fri, 27 Nov 2026 10:00:00 +0800\r\n",
            b"Content-Type: multipart/mixed; boundary=b\r\n\r\n",
            b"--b\r\nContent-Type: text/plain\r\n\r\nbody\r\n",
            b"--b\r\nContent-Type: message/rfc822\r\n\r\nSubject: Inner plan\r\nFrom: x@example.com\r\n\r\ninner\r\n--b--\r\n",
        ]
        .concat();
        let m = parse(&raw).expect("parse");
        assert_eq!(m.subject, "你好");
        assert_eq!(
            m.from,
            vec![Address {
                name: "张三".into(),
                email: "zhang@example.com".into()
            }]
        );
        assert_eq!(m.date, Some(at("2026-11-27T02:00:00Z")));
        assert_eq!(m.parts.len(), 1, "parts = {:?}", m.parts);
        assert_eq!(m.parts[0].name, "Inner plan.eml");
    }

    #[test]
    fn parse_rejects_oversized_file() {
        let raw = vec![b'a'; MAX_BYTES + 1];
        assert!(matches!(parse(&raw), Err(EmlError::TooLarge)));
    }
}
