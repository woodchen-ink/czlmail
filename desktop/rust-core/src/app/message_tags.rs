//! 标签的名字与颜色 (设置 → 标签; Go `message_tags.go` 的本机部分)。
//!
//! 邮件上的标签就是 JMAP 的自定义关键字 (IMAP 的 keyword / flag), 存在服务器上, 别的客户端也看得到;
//! 但关键字只能是可见 ASCII, 服务器 (如 Stalwart) 还会转成小写, 也没有地方存标签的显示名与颜色。
//! 所以本程序给每个关键字另记一条「显示名 + 颜色」: 显示名可以有空格、汉字、带音调的字母, 关键字由名字生成
//! (「Účetnictví 2026」→ ucetnictvi-2026)。改名只改显示名, 关键字不变, 已打标签的邮件不受影响。
//!
//! 名字与颜色不分账号: 同一个关键字在每个账号里都是同一个标签。跨设备同步与账户设置相同,
//! 存成个人网盘的 CZL Mail/message-tags.json, 本机每条一行 app_settings (messageTag:<关键字>), 逐条"最后修改者胜",
//! 删除写空值 (墓碑) 才能传到别的设备。删除只删名字与颜色, 邮件上的关键字照旧, 界面退回显示关键字本身。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{
    App, LocalMethod,
    account_looks::{ACCOUNT_COLORS, truncate_chars},
    args::reply,
    hooks::DriveFile,
    settings::EVENT_SETTINGS_CHANGED,
};
use crate::{AppError, AppResult, gojson::null_default, gostrings, store::TimedSetting};

/// 本机 app_settings 里标签定义的键前缀, 后接关键字。
pub(super) const MESSAGE_TAG_PREFIX: &str = "messageTag:";

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetMessageTags" => |a, _| reply(get_message_tags(a)?),
        "SaveMessageTag" => |a, args| reply(save_message_tag(a, args.get(0)?)?),
        "DeleteMessageTag" => |a, args| {
            delete_message_tag(a, &args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 一个标签的定义; `color` 是账号颜色同一套低饱和色里的键名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MessageTag {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) keyword: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) name: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub(super) color: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct TagValue {
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub(super) name: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub(super) color: String,
}

/// 空白合并成一个空格并去掉首尾 (Go 的 `strings.Join(strings.Fields(s), " ")`)。
pub(super) fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 去掉首尾空白, 名字最多 64 个字符, 不认识的颜色丢掉。
pub(super) fn normalize_tag_value(mut v: TagValue) -> TagValue {
    v.name = truncate_chars(&collapse_spaces(&v.name), 64);
    if !ACCOUNT_COLORS.contains(&v.color.as_str()) {
        v.color.clear();
    }
    v
}

pub(super) fn encode_tag_value(v: &TagValue) -> String {
    if v.name.is_empty() && v.color.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(v).unwrap_or_default()
}

pub(super) fn decode_tag_value(s: &str) -> TagValue {
    let v = if s.is_empty() {
        TagValue::default()
    } else {
        serde_json::from_str(s).unwrap_or_default()
    };
    normalize_tag_value(v)
}

/// 别的客户端不带 $ 的内部标记, 不能当标签用 (列表里也不显示)。
const HIDDEN_LABELS: [&str; 3] = ["junk", "nonjunk", "notjunk"];

/// 由标签名生成关键字: 去掉音调符号, 转小写, 空白与常见分隔符换成 "-",
/// 其余 RFC 8621 不允许或不好看的字符丢掉。汉字等转不成 ASCII 的字被丢掉时, 后面接名字的短哈希
/// (「工作」→ tag-<8 位>,「项目A」→ a-<8 位>): 否则不同的中文名都落到 tag、tag-2 上,
/// 编号又只看本机已有的标签, 两台设备各自新建的标签会拿到同一个关键字。哈希只取决于名字, 各设备上同名得到同一个。
pub(super) fn tag_keyword(name: &str) -> String {
    let mut b = String::new();
    let (mut dash, mut dropped) = (false, false);
    for r in gostrings::to_lower(name).nfd() {
        // 组合附加符号 (音调) 去掉; 带间距的附加符号 Go 里既不是字母也不是数字, 同样丢掉而不算 dropped。
        if is_combining_mark(r) {
            continue;
        }
        let r = match r {
            'ł' => 'l',
            'ß' => {
                b.push_str("ss");
                dash = false;
                continue;
            }
            other => other,
        };
        if r.is_ascii_lowercase() || r.is_ascii_digit() {
            b.push(r);
            dash = false;
        } else if matches!(r, '-' | '_' | '.' | '/' | '+' | '&') || r.is_whitespace() {
            if !b.is_empty() && !dash {
                b.push('-');
                dash = true;
            }
        } else if r.is_alphanumeric() {
            dropped = true;
        }
    }
    let mut kw = b.trim_end_matches('-').to_owned();
    if dropped || kw.is_empty() {
        if kw.len() > 39 {
            kw = kw[..39].trim_end_matches('-').to_owned();
        }
        if kw.is_empty() {
            kw = "tag".to_owned();
        }
        return format!("{kw}-{}", tag_name_hash(name));
    }
    if kw.len() > 48 {
        kw = kw[..48].trim_end_matches('-').to_owned();
    }
    if HIDDEN_LABELS.contains(&kw.as_str()) {
        kw = format!("tag-{kw}");
    }
    kw
}

/// 标签名 (不分大小写, 空白合并) 的 8 位十六进制短哈希。
pub(super) fn tag_name_hash(name: &str) -> String {
    let normalized: String = gostrings::to_lower(&collapse_spaces(name)).nfc().collect();
    let sum = Sha256::digest(normalized.as_bytes());
    sum.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// RFC 8621 对关键字的限制: 可见 ASCII, 且不能含这些字符。
/// 中文标签不能直接作为关键字存 —— 服务器会拒绝整个请求。
pub(super) fn validate_label(label: &str) -> AppResult<()> {
    if label.is_empty() {
        return Err(AppError::new(2033, "label is empty"));
    }
    if label.starts_with('$') {
        // $ 开头的是系统关键字($seen / $flagged ...), 不允许当作标签随意改动。
        return Err(AppError::new(2034, "labels cannot start with $"));
    }
    let printable = label.bytes().all(|b| (0x21..=0x7e).contains(&b));
    if !printable || label.contains(['(', ')', '[', ']', '{', '}', '%', '*', '"', '\\']) {
        return Err(AppError::new(
            2035,
            "label must be printable ASCII without ( ) { } [ ] % * \" \\",
        ));
    }
    Ok(())
}

/// 列出定义过名字或颜色的标签, 按名字排序。
fn get_message_tags(a: &App) -> AppResult<Vec<MessageTag>> {
    let rows = a.store()?.timed_settings_with_prefix(MESSAGE_TAG_PREFIX)?;
    Ok(message_tag_list(&rows))
}

fn message_tag_list(rows: &HashMap<String, TimedSetting>) -> Vec<MessageTag> {
    let mut out: Vec<MessageTag> = rows
        .iter()
        .filter_map(|(kw, row)| {
            let v = decode_tag_value(&row.value);
            if v.name.is_empty() && v.color.is_empty() {
                return None;
            }
            Some(MessageTag {
                keyword: kw.clone(),
                name: if v.name.is_empty() {
                    kw.clone()
                } else {
                    v.name
                },
                color: v.color,
            })
        })
        .collect();
    out.sort_by(|x, y| {
        gostrings::to_lower(&x.name)
            .cmp(&gostrings::to_lower(&y.name))
            .then_with(|| x.keyword.cmp(&y.keyword))
    });
    out
}

/// 新建或修改一个标签。`keyword` 为空时是新建: 由名字生成关键字, 与已有标签重名
/// (生成的关键字相同而名字不同) 时接名字的短哈希。返回保存后的标签。
/// 名字与颜色都为空等于删除。
fn save_message_tag(a: &App, tag: MessageTag) -> AppResult<MessageTag> {
    let store = a.store()?;
    let v = normalize_tag_value(TagValue {
        name: tag.name,
        color: tag.color,
    });
    let mut kw = gostrings::to_lower(tag.keyword.trim());
    if kw.is_empty() {
        if v.name.is_empty() {
            return Err(AppError::new(2033, "label is empty"));
        }
        let rows = store.timed_settings_with_prefix(MESSAGE_TAG_PREFIX)?;
        kw = unique_tag_keyword(&tag_keyword(&v.name), &v.name, &rows);
    }
    validate_label(&kw)?;
    put_message_tag(a, &kw, &encode_tag_value(&v))?;
    Ok(MessageTag {
        name: if v.name.is_empty() {
            kw.clone()
        } else {
            v.name
        },
        keyword: kw,
        color: v.color,
    })
}

/// 让新标签的关键字不与别的已定义标签相撞; 名字相同 (不分大小写) 的就是同一个标签。
/// 撞上名字不同的标签 (「Práce」与「Prace」) 时先接名字的短哈希, 与 tag_keyword 一样各设备上结果相同;
/// 哈希也撞上 (几乎不会) 才加序号。
fn unique_tag_keyword(base: &str, name: &str, rows: &HashMap<String, TimedSetting>) -> String {
    let suffix = format!("-{}", tag_name_hash(name));
    let hashed = if base.ends_with(&suffix) {
        base.to_owned()
    } else {
        format!("{base}{suffix}")
    };
    let mut i = 0;
    loop {
        let kw = match i {
            0 => base.to_owned(),
            1 => hashed.clone(),
            n => format!("{hashed}-{n}"),
        };
        match rows.get(&kw) {
            None => return kw,
            Some(row) if row.value.is_empty() => return kw,
            Some(row)
                if decode_tag_value(&row.value).name.to_lowercase() == name.to_lowercase() =>
            {
                return kw;
            }
            Some(_) => i += 1,
        }
    }
}

/// 删除标签的名字与颜色; 邮件上的关键字不动, 界面改为显示关键字本身。
fn delete_message_tag(a: &App, keyword: &str) -> AppResult<()> {
    a.store()?;
    put_message_tag(a, &gostrings::to_lower(keyword.trim()), "")
}

fn put_message_tag(a: &App, keyword: &str, value: &str) -> AppResult<()> {
    if keyword.is_empty() {
        return Err(AppError::new(2033, "label is empty"));
    }
    if a.put_synced_setting(&format!("{MESSAGE_TAG_PREFIX}{keyword}"), value)? {
        a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
        a.hooks.drive_file_changed(DriveFile::MessageTags);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    fn tag(keyword: &str, name: &str, color: &str) -> MessageTag {
        MessageTag {
            keyword: keyword.to_owned(),
            name: name.to_owned(),
            color: color.to_owned(),
        }
    }

    #[test]
    fn tag_keyword_cases() {
        let cases = [
            ("Účetnictví 2026", "ucetnictvi-2026".to_owned()),
            ("  Ke  zpracování ", "ke-zpracovani".to_owned()),
            ("Žluťoučký kůň", "zlutoucky-kun".to_owned()),
            ("R&D / Łódź", "r-d-lodz".to_owned()),
            ("Straße", "strasse".to_owned()),
            ("项目", format!("tag-{}", tag_name_hash("项目"))),
            ("项目A", format!("a-{}", tag_name_hash("项目A"))),
            ("工作 2026", format!("2026-{}", tag_name_hash("工作 2026"))),
            ("!!!", format!("tag-{}", tag_name_hash("!!!"))),
            ("Junk", "tag-junk".to_owned()),
            ("a(b)c%d*e", "abcde".to_owned()),
        ];
        for (input, want) in cases {
            let got = tag_keyword(input);
            assert_eq!(got, want, "tag_keyword({input:?})");
            assert!(
                validate_label(&got).is_ok(),
                "{got:?} is not a valid keyword"
            );
        }
        // 中文名各不相同就得到不同的关键字, 同名 (不分大小写、空白) 在哪台设备上都一样。
        assert_ne!(tag_keyword("工作"), tag_keyword("家庭"));
        assert_ne!(tag_keyword("工作 2026"), tag_keyword("家庭 2026"));
        assert_eq!(tag_keyword("项目A"), tag_keyword(" 项目a "));
        let long = tag_keyword(&format!("{}工作", "abc ".repeat(30)));
        assert!(
            long.len() <= 48 && validate_label(&long).is_ok(),
            "long mixed name gave {long:?}"
        );
    }

    /// 新标签的关键字由名字生成, 撞上别的标签时接哈希; 改名不改关键字; 删除留墓碑。
    #[test]
    fn save_message_tag_cases() {
        let t = TestApp::new();
        let work = save_message_tag(&t.app, tag("", " Práce ", "blue")).unwrap();
        assert_eq!(work, tag("prace", "Práce", "blue"));
        // 同名 (不分大小写) 是同一个标签。
        let again = save_message_tag(&t.app, tag("", "práce", "green")).unwrap();
        assert_eq!(again.keyword, "prace");
        // 名字不同但生成同一个关键字: 接上名字的短哈希 (各设备上相同)。
        let other = save_message_tag(&t.app, tag("", "Prace", "chartreuse")).unwrap();
        let clash = format!("prace-{}", tag_name_hash("Prace"));
        assert_eq!(
            (other.keyword.as_str(), other.color.as_str()),
            (clash.as_str(), "")
        );
        // 改名: 关键字不变。
        save_message_tag(&t.app, tag(&clash, "Úřad", "red")).unwrap();
        assert!(save_message_tag(&t.app, tag("$flagged", "x", "")).is_err());

        let tags = get_message_tags(&t.app).unwrap();
        assert_eq!(
            tags,
            vec![tag("prace", "práce", "green"), tag(&clash, "Úřad", "red")]
        );

        delete_message_tag(&t.app, "PRACE").unwrap();
        let tags = get_message_tags(&t.app).unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].keyword, clash);
        let rows = t
            .store()
            .timed_settings_with_prefix(MESSAGE_TAG_PREFIX)
            .unwrap();
        assert_eq!(
            rows.get("prace").map(|r| r.value.as_str()),
            Some(""),
            "deleted tag must leave a tombstone"
        );
    }
}
