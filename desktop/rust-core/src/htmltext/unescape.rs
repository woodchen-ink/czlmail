//! Go `html.UnescapeString` 的逐行移植。
//!
//! 现成的 crate 按 WHATWG 规范解码, 与 Go 有几处不同 (如 `&#x;` Go 解成 U+FFFD、
//! 超长数字按 int32 回绕), 而 body_text 要与 Go 版落库的结果逐字符一致, 所以算法照搬 Go,
//! 只借用 `htmlize` 的命名实体表 (与 Go 同源于 WHATWG 的 entities.json)。

use htmlize::ENTITIES;

/// Go `longestEntityWithoutSemicolon`: 不带分号的实体名最长 6 个字符。
const LONGEST_ENTITY_WITHOUT_SEMICOLON: usize = 6;

/// 0x80–0x9F 按 Windows-1252 换成对应字符 (Go `replacementTable`)。
const REPLACEMENT_TABLE: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// 解开 `&lt;`、`&#65;`、`&#x41;` 这类实体。
pub(super) fn unescape_string(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let consumed = unescape_entity(&rest[i..], &mut out);
        rest = &rest[i + consumed..];
    }
    out.push_str(rest);
    out
}

/// 解 `s` 开头的一个实体 (`s` 以 `&` 开头), 把结果写进 `out`, 返回消耗的字节数。
/// 认不出时原样写出 (至少消耗 `&` 一个字节)。
fn unescape_entity(s: &str, out: &mut String) -> usize {
    let b = s.as_bytes();
    if b.len() <= 1 {
        out.push('&');
        return 1;
    }
    if b[1] == b'#' {
        return numeric_entity(b, out);
    }

    // 命名实体: 尽量多地吃字母数字, 有分号一并吃掉。
    let mut i = 1;
    while i < b.len() {
        let c = b[i];
        i += 1;
        if c.is_ascii_alphanumeric() {
            continue;
        }
        if c != b';' {
            i -= 1;
        }
        break;
    }
    let name = &s[1..i];
    if !name.is_empty() {
        if let Some(expansion) = lookup(name) {
            out.push_str(expansion);
            return i;
        }
        // 整个名字不是实体时, 找最长的不带分号的前缀 ("&ampx" 是 "&" + "x")。
        let max_len = (name.len() - 1).min(LONGEST_ENTITY_WITHOUT_SEMICOLON);
        for j in (2..=max_len).rev() {
            if let Some(expansion) = lookup(&name[..j]) {
                out.push_str(expansion);
                return j + 1;
            }
        }
    }
    out.push_str(&s[..i]);
    i
}

/// 数字实体 `&#65;` / `&#x41;`。分号可省; 一个数字都没有时原样保留。
fn numeric_entity(b: &[u8], out: &mut String) -> usize {
    // 至少要有 "&#." 三个字节之外的内容 (Go 的写法, `&#1` 在结尾时不解)。
    if b.len() <= 3 {
        out.push('&');
        return 1;
    }
    let mut i = 2;
    let hex = matches!(b[i], b'x' | b'X');
    if hex {
        i += 1;
    }
    // Go 用 rune (int32) 累加, 溢出时回绕; 照做以得到相同的结果。
    let mut x: i32 = 0;
    while i < b.len() {
        let c = b[i];
        i += 1;
        let digit = if hex {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            }
        } else {
            c.is_ascii_digit().then(|| c - b'0')
        };
        if let Some(d) = digit {
            let base = if hex { 16 } else { 10 };
            x = x.wrapping_mul(base).wrapping_add(i32::from(d));
            continue;
        }
        if c != b';' {
            i -= 1;
        }
        break;
    }
    if i <= 3 {
        out.push('&');
        return 1;
    }

    let c = if (0x80..=0x9F).contains(&x) {
        usize::try_from(x - 0x80)
            .ok()
            .and_then(|k| REPLACEMENT_TABLE.get(k).copied())
            .unwrap_or('\u{FFFD}')
    } else {
        // 0、代理区、超出范围与回绕成负数的都换成 U+FFFD (Go 的 utf8.EncodeRune 同样处理)。
        u32::try_from(x)
            .ok()
            .filter(|&v| v != 0)
            .and_then(char::from_u32)
            .unwrap_or('\u{FFFD}')
    };
    out.push(c);
    i
}

/// 查命名实体表。表里的键带前导 `&`, 不带分号的只有 HTML4 遗留的那批。
fn lookup(name: &str) -> Option<&'static str> {
    let mut key = Vec::with_capacity(name.len() + 1);
    key.push(b'&');
    key.extend_from_slice(name.as_bytes());
    ENTITIES
        .get(key.as_slice())
        .and_then(|v| std::str::from_utf8(v).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 期望值由 Go html.UnescapeString 生成。
    #[test]
    fn matches_go_unescape() {
        let cases = [
            ("a &amp; b", "a & b"),
            ("&amp", "&"),
            ("&ampx", "&x"),
            ("&ampx;", "&x;"),
            ("&hellip", "&hellip"),
            ("&hellip;", "…"),
            ("&notit;", "¬it;"),
            ("&#65;&#x42;&#X43", "ABC"),
            ("&#x;", "\u{FFFD}"),
            ("&#;", "&#;"),
            ("&#1", "&#1"),
            ("&#12", "\u{c}"),
            ("&#0;", "\u{FFFD}"),
            ("&#128;&#x9F;", "€Ÿ"),
            ("&#xD800;", "\u{FFFD}"),
            ("&#99999999999;", "\u{FFFD}"),
            ("&", "&"),
            ("& ;", "& ;"),
            ("&;", "&;"),
            ("&NotEqualTilde;", "\u{2242}\u{338}"),
            ("x&lt", "x<"),
            ("&#8203;", "\u{200B}"),
        ];
        for (input, want) in cases {
            assert_eq!(unescape_string(input), want, "unescape({input:?})");
        }
    }
}
