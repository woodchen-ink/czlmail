//! 邮件头的读取。旧邮件常把 GBK 字节直接写进头里 (没有 RFC 2047 编码), 所以每个值先过一遍
//! [`fix_text`] 再交给 mail_parser 按各自的格式解析。

use std::borrow::Cow;

use jiff::Timestamp;
use mail_parser::{DateTime, HeaderForm, Headers, MessagePart};
use serde::Serialize;

/// 邮件地址, JSON 与 Go 的 `store.Address` 相同 (两项都是 omitempty)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Address {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub email: String,
}

/// 一个邮件头, JSON 与 JMAP 的 `EmailHeader` 相同。`value` 是原始写法 (前面带一个空格, 折行已合并)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// 没有声明字符集的 8 位文字: 不是合法 UTF-8 时按 GB18030 (GBK 的超集) 解码, 中文旧邮件多是这种。
pub(super) fn fix_text(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_owned();
    }
    let (out, _, had_errors) = encoding_rs::GB18030.decode(b);
    if !had_errors {
        return out.into_owned();
    }
    String::from_utf8_lossy(b).into_owned()
}

/// 头的原始值 (冒号之后到行尾), 不是合法 UTF-8 时先按 [`fix_text`] 转码。
fn fixed(raw: &[u8]) -> Cow<'_, [u8]> {
    if std::str::from_utf8(raw).is_ok() {
        Cow::Borrowed(raw)
    } else {
        Cow::Owned(fix_text(raw).into_bytes())
    }
}

/// 第一个名为 `name` 的头的原始值。
fn raw_value<'m>(h: &Headers<'m>, name: &str) -> Option<&'m [u8]> {
    h.all(name).next().map(|f| f.raw_value())
}

/// 非结构化的头 (主题等), 解开 RFC 2047 编码。没有时为空串。
pub(super) fn text(h: &Headers<'_>, name: &str) -> String {
    raw_value(h, name).map(decode_text).unwrap_or_default()
}

fn decode_text(raw: &[u8]) -> String {
    let value = fixed(raw);
    let parsed = HeaderForm::Text.parse(&value);
    parsed.value().as_text().unwrap_or_default().to_owned()
}

/// 读地址头。格式不规范解析不了时 (常见于没按 RFC 2047 编码、直接写 GBK 的旧邮件),
/// 仍把其中的邮箱地址取出来, 其余文字作为名字, 回复时才有收件人。
pub(super) fn addresses(h: &Headers<'_>, name: &str) -> Vec<Address> {
    let Some(raw) = raw_value(h, name) else {
        return Vec::new();
    };
    let value = fixed(raw);
    if value.iter().all(u8::is_ascii_whitespace) {
        return Vec::new();
    }
    let parsed = HeaderForm::Addresses.parse(&value);
    if let Some(list) = parsed.value().as_address() {
        let mailboxes: Vec<_> = list.mailboxes().collect();
        // 与 Go 的 AddressList 一样: 每一项都得是带 @ 的地址才算解析成功, 否则走下面的宽松拆法。
        let complete = !mailboxes.is_empty()
            && mailboxes
                .iter()
                .all(|m| m.address().is_some_and(|a| a.contains('@')));
        if complete {
            return mailboxes
                .iter()
                .map(|m| Address {
                    name: m.name().unwrap_or_default().to_owned(),
                    email: m.address().unwrap_or_default().to_owned(),
                })
                .collect();
        }
    }
    let mut text = decode_text(raw);
    if text.trim().is_empty() {
        text = fix_text(raw).trim().to_owned();
    }
    text.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            let addr = find_address(item).unwrap_or_default();
            let name = item
                .replacen(addr, "", 1)
                .trim()
                .trim_matches(['"', '<', '>', ' '])
                .to_owned();
            Address {
                name,
                email: addr.trim_matches(['<', '>']).to_owned(),
            }
        })
        .collect()
}

/// 相当于 Go 版的正则 `<?[^\s<>@",;]+@[^\s<>@",;]+>?`: 取最左边的一个地址 (带尖括号时连括号)。
fn find_address(s: &str) -> Option<&str> {
    let ok = |c: u8| {
        !matches!(
            c,
            b'\t' | b'\n' | 0x0c | b'\r' | b' ' | b'<' | b'>' | b'@' | b'"' | b',' | b';'
        )
    };
    let b = s.as_bytes();
    for (at, _) in s.match_indices('@') {
        let mut start = at;
        while start > 0 && b.get(start - 1).is_some_and(|&c| ok(c)) {
            start -= 1;
        }
        let mut end = at + 1;
        while b.get(end).is_some_and(|&c| ok(c)) {
            end += 1;
        }
        if start == at || end == at + 1 {
            continue;
        }
        if start > 0 && b.get(start - 1) == Some(&b'<') {
            start -= 1;
        }
        if b.get(end) == Some(&b'>') {
            end += 1;
        }
        return s.get(start..end);
    }
    None
}

/// 取 Date 头; 没有或写错时退回最上面一条 Received 头分号后的时间 (自己的服务器收到的时间)。
pub(super) fn message_date(h: &Headers<'_>) -> Option<Timestamp> {
    let date = raw_value(h, "Date").and_then(|raw| {
        let value = fixed(raw);
        HeaderForm::Date.parse(&value).value().as_datetime()
    });
    if let Some(t) = date.and_then(timestamp) {
        return Some(t);
    }
    let received = fix_text(raw_value(h, "Received")?);
    let (_, when) = received.rsplit_once(';')?;
    DateTime::parse_rfc822(when.trim()).and_then(timestamp)
}

fn timestamp(d: DateTime) -> Option<Timestamp> {
    if !d.is_valid() {
        return None;
    }
    Timestamp::from_second(d.to_timestamp()).ok()
}

/// Message-ID / In-Reply-To 里的第一个标识 (不带尖括号), 没有时为空串。
pub(super) fn first_id(h: &Headers<'_>, name: &str) -> String {
    let Some(raw) = raw_value(h, name) else {
        return String::new();
    };
    let value = fixed(raw);
    let parsed = HeaderForm::MessageIds.parse(&value);
    let id = parsed
        .value()
        .as_text_list()
        .and_then(|l| l.first().map(str::to_owned));
    id.unwrap_or_default()
}

/// 顶层邮件头, 按出现顺序。名字按 Go `textproto.CanonicalMIMEHeaderKey` 规范大小写,
/// 值合并折行并在前面加一个空格 (JMAP 原始头的写法), 与 Go 版给「查看详情」与退订解析的一致。
pub(super) fn list(h: &Headers<'_>) -> Vec<Header> {
    h.iter()
        .map(|f| Header {
            name: canonical_key(f.raw_name().trim()),
            value: format!(" {}", unfold(&fix_text(f.raw_value()))),
        })
        .collect()
}

/// 去掉每行首尾的空白后用一个空格连起来 (go-message 的 `trimAroundNewlines`)。
fn unfold(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for line in v.split('\n') {
        let line = line
            .strip_suffix('\r')
            .unwrap_or(line)
            .trim_matches([' ', '\t']);
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// Go 的 `CanonicalMIMEHeaderKey`: 首字母与连字符后的字母大写, 其余小写; 含非法字符时原样返回。
fn canonical_key(k: &str) -> String {
    let valid = k
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c));
    if !valid {
        return k.to_owned();
    }
    let mut upper = true;
    k.chars()
        .map(|c| {
            let out = if upper {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            };
            upper = c == '-';
            out
        })
        .collect()
}

/// Content-Disposition 的类型 (attachment / inline), 没有时为空串。
pub(super) fn part_disposition(part: &MessagePart<'_>) -> String {
    let h = part.headers();
    let Some(raw) = raw_value(&h, "Content-Disposition") else {
        return String::new();
    };
    let value = fixed(raw);
    let parsed = HeaderForm::ContentType.parse(&value);
    parsed
        .value()
        .as_content_type()
        .map(|d| d.ctype().to_owned())
        .unwrap_or_default()
}

/// 附件名: Content-Disposition 的 filename, 没有时取 Content-Type 的 name。
pub(super) fn part_name(part: &MessagePart<'_>) -> String {
    let h = part.headers();
    let param = |header: &str, key: &str| -> Option<String> {
        let value = fixed(raw_value(&h, header)?);
        let parsed = HeaderForm::ContentType.parse(&value);
        let ct = parsed.value().as_content_type()?;
        ct.attribute(key).map(str::to_owned)
    };
    param("Content-Disposition", "filename")
        .filter(|s| !s.is_empty())
        .or_else(|| param("Content-Type", "name"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_address_like_go_regexp() {
        assert_eq!(
            find_address("张三 <zhang@example.com>"),
            Some("<zhang@example.com>")
        );
        assert_eq!(find_address("a@b"), Some("a@b"));
        assert_eq!(find_address("@ x@y"), Some("x@y"));
        assert_eq!(find_address("not an address"), None);
    }

    #[test]
    fn canonical_keys() {
        assert_eq!(canonical_key("message-id"), "Message-Id");
        assert_eq!(canonical_key("LIST-UNSUBSCRIBE"), "List-Unsubscribe");
        assert_eq!(canonical_key("bad key"), "bad key");
    }

    #[test]
    fn unfold_joins_lines() {
        assert_eq!(unfold(" a\r\n\tb \r\n"), "a b");
    }
}
