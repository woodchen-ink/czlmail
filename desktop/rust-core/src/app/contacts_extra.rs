//! 联系人卡片里编辑器不管的属性, 只读地列给详情页的「更多信息」: 别的客户端写的日历地址、密钥、称呼方式、
//! 各语言的写法、vCard 专有属性, 以及编辑器只取一个的属性里剩下的那些 (第二个组织、别的昵称等)。
//!
//! 只为了让人看得到卡片上有什么; 保存联系人时这些属性本来就不发 (见 `contacts_patch`), 不会丢。

use serde::Serialize;
use serde_json::{Map, Value};

/// 一行「更多信息」。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContactExtra {
    /// 属性名, JSContact 的写法 (如 `calendars`、`name.sortAs`)。界面认识的换成人话, 不认识的原样显示。
    pub(super) name: String,
    /// 条目的种类或标签 (日历的 kind、各语言写法的语言、vCard 属性名), 没有为空。
    pub(super) detail: String,
    pub(super) value: String,
}

/// 不给人看的: 标识、时间戳、所属通讯录, 以及界面别处已经完整显示的 (类别、群组成员)。
const HIDDEN: &[&str] = &[
    "@type",
    "version",
    "id",
    "uid",
    "kind",
    "addressBookIds",
    "created",
    "updated",
    "prodId",
    "blobId",
    "keywords",
    "members",
];

/// 编辑器完整读写的属性 (每个条目都在表单里)。
const EDITED: &[&str] = &[
    "emails",
    "phones",
    "addresses",
    "onlineServices",
    "links",
    "anniversaries",
    "personalInfo",
    "relatedTo",
    "preferredLanguages",
];

/// 值显示的最大长度 (字符), 超出截断。
const MAX_VALUE: usize = 300;

/// 从卡片原文的顶层属性里列出编辑器不管的部分。先是编辑器只取一部分的属性里剩下的, 再是其余属性 (按属性名)。
pub(super) fn contact_extras(top: &Map<String, Value>) -> Vec<ContactExtra> {
    let mut out = Vec::new();
    if let Some(sort_as) = top.get("name").and_then(|n| n.get("sortAs")) {
        let value = match sort_as {
            Value::Object(m) => m
                .values()
                .map(text_of)
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            other => text_of(other),
        };
        push(&mut out, "name.sortAs", "", value);
    }
    // 编辑器取第一个非空的昵称与备注、第一个组织; 其余的列在这里。
    for (name, key) in [("nicknames", "name"), ("notes", "note")] {
        let rest = entries(top, name)
            .filter_map(|(_, e)| e.get(key).and_then(Value::as_str))
            .filter(|v| !v.trim().is_empty())
            .skip(1);
        for v in rest {
            push(&mut out, name, "", short(v));
        }
    }
    for (_, org) in entries(top, "organizations").skip(1) {
        let units = org
            .get("units")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|u| u.get("name").and_then(Value::as_str));
        let parts: Vec<&str> = org
            .get("name")
            .and_then(Value::as_str)
            .into_iter()
            .chain(units)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .collect();
        push(&mut out, "organizations", "", short(&parts.join(" · ")));
    }
    titles(top, &mut out);
    for (_, m) in entries(top, "media") {
        let kind = m.get("kind").and_then(Value::as_str).unwrap_or_default();
        if kind != "photo" {
            push(&mut out, "media", kind, text_of(&Value::Object(m.clone())));
        }
    }

    let mut rest: Vec<(&String, &Value)> = top.iter().collect();
    rest.sort_by(|a, b| a.0.cmp(b.0));
    for (name, v) in rest {
        let name = name.as_str();
        if HIDDEN.contains(&name)
            || EDITED.contains(&name)
            || matches!(
                name,
                "name" | "nicknames" | "notes" | "organizations" | "titles" | "media"
            )
        {
            continue;
        }
        match (name, v) {
            (_, Value::Null) => {}
            ("speakToAs", Value::Object(m)) => speak_to_as(m, &mut out),
            ("vCardProps", Value::Array(props)) => {
                for p in props {
                    vcard_prop(p, &mut out);
                }
            }
            (_, Value::Object(m)) if is_entry_map(m) => {
                for (key, entry) in m {
                    let detail = ["kind", "label"]
                        .iter()
                        .find_map(|k| entry.get(*k).and_then(Value::as_str))
                        .filter(|d| !d.trim().is_empty())
                        // 各语言的写法以语言为键, 没有 kind / label。
                        .unwrap_or(if name == "localizations" { key } else { "" });
                    push(&mut out, name, detail, text_of(entry));
                }
            }
            _ => push(&mut out, name, "", text_of(v)),
        }
    }
    out
}

fn push(out: &mut Vec<ContactExtra>, name: &str, detail: &str, value: String) {
    if value.trim().is_empty() {
        return;
    }
    out.push(ContactExtra {
        name: name.to_owned(),
        detail: detail.trim().to_owned(),
        value,
    });
}

/// 属性的各个条目 (键 → 对象), 按键的顺序; 不是这个形状时为空。与表单取 "第一个" 的顺序相同。
fn entries<'a>(
    top: &'a Map<String, Value>,
    name: &str,
) -> impl Iterator<Item = (&'a String, &'a Map<String, Value>)> {
    let mut list: Vec<(&String, &Map<String, Value>)> = top
        .get(name)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| v.as_object().map(|m| (k, m)))
        .collect();
    list.sort_by(|a, b| a.0.cmp(b.0));
    list.into_iter()
}

/// 表单的职位取第一个不是 role 的头衔, 角色取最后一个 role; 其余的列出来。
fn titles(top: &Map<String, Value>, out: &mut Vec<ContactExtra>) {
    let all: Vec<(bool, &str)> = entries(top, "titles")
        .map(|(_, t)| {
            (
                t.get("kind").and_then(Value::as_str) == Some("role"),
                t.get("name").and_then(Value::as_str).unwrap_or_default(),
            )
        })
        .collect();
    let last_role = all.iter().rposition(|(role, _)| *role);
    let first_title = all.iter().position(|(role, _)| !*role);
    for (i, (role, name)) in all.iter().enumerate() {
        if Some(i) != last_role && Some(i) != first_title {
            push(out, "titles", if *role { "role" } else { "" }, short(name));
        }
    }
}

/// 称呼方式: 语法性别与代词各一行。
fn speak_to_as(m: &Map<String, Value>, out: &mut Vec<ContactExtra>) {
    if let Some(g) = m.get("grammaticalGender").and_then(Value::as_str) {
        push(out, "speakToAs.grammaticalGender", "", short(g));
    }
    let pronouns: Vec<&str> = m
        .get("pronouns")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(_, p)| p.get("pronouns").and_then(Value::as_str))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    push(out, "speakToAs.pronouns", "", short(&pronouns.join(", ")));
}

/// vCard 专有属性 (RFC 9555 的 vCardProps, jCard 写法 `[名字, 参数, 类型, 值...]`): 名字作种类, 值作内容。
fn vcard_prop(p: &Value, out: &mut Vec<ContactExtra>) {
    let Some(parts) = p.as_array() else {
        return;
    };
    let name = parts.first().and_then(Value::as_str).unwrap_or_default();
    let values: Vec<String> = parts
        .iter()
        .skip(3)
        .map(text_of)
        .filter(|v| !v.is_empty())
        .collect();
    push(
        out,
        "vCardProps",
        &name.to_uppercase(),
        short(&values.join(", ")),
    );
}

/// 键 → 条目对象 的映射 (JSContact 里多值属性的通用形状)。
fn is_entry_map(m: &Map<String, Value>) -> bool {
    !m.is_empty() && m.values().all(Value::is_object)
}

/// 一个值给人看的写法: 字符串与数字原样; 对象取它的主要内容 (地址、名字等), 没有时写成 JSON。
fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => short(s),
        Value::Bool(_) | Value::Number(_) => v.to_string(),
        Value::Object(m) => {
            const MAIN: &[&str] = &["uri", "name", "value", "full", "note", "language"];
            if let Some(s) = MAIN.iter().find_map(|k| m.get(*k).and_then(Value::as_str))
                && !s.trim().is_empty()
            {
                return short(s);
            }
            let rest: Map<String, Value> = m
                .iter()
                .filter(|(k, _)| k.as_str() != "@type")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if rest.is_empty() {
                String::new()
            } else {
                short(&Value::Object(rest).to_string())
            }
        }
        Value::Array(_) => short(&v.to_string()),
    }
}

/// 去掉首尾空白并限制长度; data URI (内嵌的密钥、图片) 只留媒体类型, 内容对人没有意义。
fn short(s: &str) -> String {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix("data:") {
        let media = rest.split([';', ',']).next().unwrap_or_default();
        return format!("data:{media}");
    }
    if s.chars().count() <= MAX_VALUE {
        return s.to_owned();
    }
    let mut cut: String = s.chars().take(MAX_VALUE).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn extras(card: Value) -> Vec<(String, String, String)> {
        contact_extras(card.as_object().unwrap())
            .into_iter()
            .map(|e| (e.name, e.detail, e.value))
            .collect()
    }

    fn row(name: &str, detail: &str, value: &str) -> (String, String, String) {
        (name.to_owned(), detail.to_owned(), value.to_owned())
    }

    /// 编辑器管的属性与标识一类的不列; 只取一个的属性列出剩下的。
    #[test]
    fn lists_what_the_editor_leaves_out() {
        let got = extras(json!({
            "@type": "Card", "version": "1.0", "id": "c1", "uid": "u1", "kind": "individual",
            "addressBookIds": {"b": true}, "updated": "2026-01-01T00:00:00Z",
            "keywords": {"vip": true}, "members": {"u2": true},
            "name": {"full": "Jana Nováková", "sortAs": {"surname": "Novakova", "given": "Jana"},
                "components": [{"kind": "given", "value": "Jana"}]},
            "emails": {"e": {"address": "a@example.com"}},
            "nicknames": {"n1": {"name": "Jani"}, "n2": {"name": "JN"}},
            "notes": {"a": {"note": "first"}, "b": {"note": "second"}},
            "organizations": {"o1": {"name": "ACME"},
                "o2": {"name": "Spolek", "units": [{"name": "Výbor"}, {"name": "Praha"}]}},
            "titles": {"t1": {"name": "CEO"}, "t2": {"name": "Founder"},
                "t3": {"name": "Chair", "kind": "role"}, "t4": {"name": "Speaker", "kind": "role"}},
            "media": {"m1": {"kind": "photo", "uri": "data:image/jpeg;base64,AAAA"},
                "m2": {"kind": "logo", "uri": "https://example.com/logo.png"}},
        }));
        assert_eq!(
            got,
            [
                row("name.sortAs", "", "Jana, Novakova"),
                row("nicknames", "", "JN"),
                row("notes", "", "second"),
                row("organizations", "", "Spolek · Výbor · Praha"),
                row("titles", "", "Founder"),
                row("titles", "role", "Chair"),
                row("media", "logo", "https://example.com/logo.png"),
            ]
        );
    }

    /// 别的属性: 条目映射一条一行, 称呼方式与 vCard 属性有自己的写法, 不认识的原样给出。
    #[test]
    fn lists_other_properties() {
        let got = extras(json!({
            "calendars": {"c1": {"kind": "freeBusy", "uri": "https://example.com/fb.ics"},
                "c2": {"uri": "https://example.com/cal", "label": "Team"}},
            "cryptoKeys": {"k": {"uri": "data:application/pgp-keys;base64,AAAA"}},
            "language": "cs",
            "localizations": {"ja": {"name": {"full": "ヤナ"}}},
            "speakToAs": {"grammaticalGender": "feminine",
                "pronouns": {"p1": {"pronouns": "she/her"}, "p2": {"pronouns": "ona"}}},
            "vCardProps": [["x-custom", {}, "text", "hello"], ["x-two", {}, "text", "a", "b"], "bad"],
            "example.com:rank": 3,
            "empty": {},
            "nothing": null,
        }));
        assert_eq!(
            got,
            [
                row("calendars", "freeBusy", "https://example.com/fb.ics"),
                row("calendars", "Team", "https://example.com/cal"),
                row("cryptoKeys", "", "data:application/pgp-keys"),
                row("example.com:rank", "", "3"),
                row("language", "", "cs"),
                row("localizations", "ja", r#"{"name":{"full":"ヤナ"}}"#),
                row("speakToAs.grammaticalGender", "", "feminine"),
                row("speakToAs.pronouns", "", "she/her, ona"),
                row("vCardProps", "X-CUSTOM", "hello"),
                row("vCardProps", "X-TWO", "a, b"),
            ]
        );
        assert!(extras(json!({"id": "c1", "emails": {}})).is_empty());
    }

    #[test]
    fn long_values_are_cut() {
        let got = extras(json!({"x": "é".repeat(MAX_VALUE + 5)}));
        assert_eq!(got[0].2.chars().count(), MAX_VALUE + 1);
        assert!(got[0].2.ends_with('…'));
    }
}
