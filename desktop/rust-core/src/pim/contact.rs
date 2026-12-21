//! JSContact Card 中本客户端展示与检索用到的字段。编辑时对原始 JSON 打补丁,
//! 不从这个结构体整体回写, 避免丢掉不认识的字段 (照片、生日、社交账号等)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::{
    PimError,
    contact_name::{NameParts, NameStyle, full_is_automatic},
};
use crate::gojson::null_default;

/// 联系人。映射一律按键排序 (Go 版取值前先对键排序)。
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub uid: String,
    #[serde(default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub address_book_ids: BTreeMap<String, bool>,
    #[serde(default)]
    name: Option<CardName>,
    #[serde(default, deserialize_with = "null_default")]
    nicknames: BTreeMap<String, Named>,
    #[serde(default, deserialize_with = "null_default")]
    emails: BTreeMap<String, CardEmail>,
    #[serde(default, deserialize_with = "null_default")]
    phones: BTreeMap<String, CardPhone>,
    #[serde(default, deserialize_with = "null_default")]
    organizations: BTreeMap<String, Named>,
    #[serde(default, deserialize_with = "null_default")]
    titles: BTreeMap<String, Named>,
    #[serde(default, deserialize_with = "null_default")]
    pub updated: String,
    /// 照片等, 保持原文。
    #[serde(default, deserialize_with = "null_default")]
    pub media: BTreeMap<String, Box<RawValue>>,
}

#[derive(Debug, Default, Deserialize)]
struct CardName {
    #[serde(default, deserialize_with = "null_default")]
    full: String,
    #[serde(default, deserialize_with = "null_default")]
    components: Vec<NameComponent>,
}

#[derive(Debug, Default, Deserialize)]
struct NameComponent {
    #[serde(default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    value: String,
}

impl CardName {
    fn parts(&self) -> NameParts {
        let mut p = NameParts::default();
        for c in &self.components {
            p.push(&c.kind, &c.value);
        }
        p
    }

    /// 全名是否只是组件换了个顺序 (不算用户自己起的显示名), 见 [`full_is_automatic`]。
    fn full_is_automatic(&self) -> bool {
        let values: Vec<&str> = self.components.iter().map(|c| c.value.as_str()).collect();
        full_is_automatic(&self.full, &values)
    }
}

#[derive(Debug, Default, Deserialize)]
struct Named {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct CardEmail {
    #[serde(default, deserialize_with = "null_default")]
    address: String,
    #[serde(default, deserialize_with = "null_default")]
    contexts: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "null_default")]
    pref: i64,
    #[serde(default, deserialize_with = "null_default")]
    label: String,
}

#[derive(Debug, Default, Deserialize)]
struct CardPhone {
    #[serde(default, deserialize_with = "null_default")]
    number: String,
    #[serde(default, deserialize_with = "null_default")]
    contexts: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "null_default")]
    label: String,
}

/// 展示用的邮箱条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactEmail {
    pub key: String,
    pub address: String,
    pub label: String,
}

/// 展示用的电话条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactPhone {
    pub key: String,
    pub number: String,
    pub label: String,
}

/// 解析联系人。
pub fn parse_card(raw: &str) -> Result<Card, PimError> {
    serde_json::from_str(raw).map_err(PimError::DecodeCard)
}

impl Card {
    /// 按 全名 → 姓名组件 → 昵称 → 组织 → 邮箱 的顺序取第一个非空值, 姓名的先后按设置 (见 [`NameStyle`])。
    pub fn display_name(&self) -> String {
        self.display_name_as(NameStyle::current())
    }

    /// 同 [`Card::display_name`], 按给定的姓名先后。
    ///
    /// 全名只是把组件换了个顺序 (常见于从 Exchange、手机导入的 "姓 名" 或 "姓, 名") 时不算自定义的显示名,
    /// 按设置重新组合; 与组件不一样的全名 (如 "Míša Nováková") 是用户自己起的显示名, 原样显示。
    pub fn display_name_as(&self, style: NameStyle) -> String {
        if let Some(name) = &self.name {
            let full = name.full.trim();
            let parts = name.parts();
            let composed = parts.compose(style.surname_first);
            if !composed.is_empty() && (full.is_empty() || name.full_is_automatic()) {
                return composed;
            }
            if !full.is_empty() {
                return full.to_owned();
            }
        }
        if let Some(nick) = first_name(&self.nicknames) {
            return nick;
        }
        let org = self.organization();
        if !org.is_empty() {
            return org;
        }
        self.email_list()
            .into_iter()
            .next()
            .map(|e| e.address)
            .unwrap_or_default()
    }

    /// 第一个组织名。
    pub fn organization(&self) -> String {
        first_name(&self.organizations).unwrap_or_default()
    }

    /// 第一个职位。
    pub fn title(&self) -> String {
        first_name(&self.titles).unwrap_or_default()
    }

    /// 按偏好排序的邮箱; pref 越小越优先, 未设置的排最后。
    pub fn email_list(&self) -> Vec<ContactEmail> {
        let mut entries: Vec<(&String, &CardEmail)> = self.emails.iter().collect();
        entries.sort_by_key(|(_, e)| pref_rank(e.pref, &e.contexts));
        entries
            .into_iter()
            .filter_map(|(k, e)| {
                let address = e.address.trim();
                (!address.is_empty()).then(|| ContactEmail {
                    key: k.clone(),
                    address: address.to_owned(),
                    label: context_label(&e.label, &e.contexts),
                })
            })
            .collect()
    }

    /// 电话 (按键排序)。
    pub fn phone_list(&self) -> Vec<ContactPhone> {
        self.phones
            .iter()
            .filter_map(|(k, p)| {
                let number = p.number.trim();
                (!number.is_empty()).then(|| ContactPhone {
                    key: k.clone(),
                    number: number.to_owned(),
                    label: context_label(&p.label, &p.contexts),
                })
            })
            .collect()
    }

    /// 列表排序用, 统一小写。
    pub fn sort_name(&self) -> String {
        self.sort_name_as(NameStyle::current())
    }

    /// 同 [`Card::sort_name`]: 有名或姓时按设置的先后 (不含称谓), 否则按显示名。
    pub fn sort_name_as(&self, style: NameStyle) -> String {
        let key = self
            .name
            .as_ref()
            .map(|n| n.parts().sort_key(style.sort_by_surname))
            .unwrap_or_default();
        let key = if key.is_empty() {
            self.display_name_as(style)
        } else {
            key
        };
        crate::gostrings::to_lower(&key)
    }

    /// 所属通讯录 id, 已排序。
    pub fn address_book_id_list(&self) -> Vec<String> {
        self.address_book_ids
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn first_name(m: &BTreeMap<String, Named>) -> Option<String> {
    m.values()
        .map(|n| n.name.trim())
        .find(|n| !n.is_empty())
        .map(str::to_owned)
}

/// 含中日韩文字 (汉字、假名、谚文)。只认这几段: 表情符号与别的高位字符不算, 否则 "Tom🎉 Lee" 会被当成中文姓名,
/// 拼成姓在前且不加空格的 "LeeTom🎉"。界面里 `lib/contact-names.ts` 的 `isCjk` 与此一致。
pub(super) fn is_cjk(s: &str) -> bool {
    s.chars().any(|r| {
        matches!(
            u32::from(r),
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x323AF
        )
    })
}

fn pref_rank(pref: i64, contexts: &BTreeMap<String, bool>) -> i64 {
    if pref > 0 {
        return pref;
    }
    // vCard 转来的 Card 常把首选写成 contexts.pref。
    if contexts.get("pref").copied().unwrap_or(false) {
        return 0;
    }
    1000
}

fn context_label(label: &str, contexts: &BTreeMap<String, bool>) -> String {
    if !label.is_empty() {
        return label.to_owned();
    }
    let on = |k: &str| contexts.get(k).copied().unwrap_or(false);
    if on("work") {
        return "工作".to_owned();
    }
    if on("private") {
        return "私人".to_owned();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_order() {
        let c = parse_card(r#"{"name":{"full":"  张三 "}}"#).unwrap();
        assert_eq!(c.display_name(), "张三");
        let c = parse_card(
            r#"{"name":{"components":[{"kind":"given","value":"三"},{"kind":"surname","value":"张"}]}}"#,
        )
        .unwrap();
        assert_eq!(c.display_name(), "张三");
        let c = parse_card(
            r#"{"name":{"components":[{"kind":"given","value":"Jan"},{"kind":"surname","value":"Novák"}]}}"#,
        )
        .unwrap();
        assert_eq!(c.display_name(), "Jan Novák");
        let c = parse_card(r#"{"nicknames":{"b":{"name":"Bo"},"a":{"name":" "}},"organizations":{"o":{"name":"CZL"}}}"#)
            .unwrap();
        assert_eq!(c.display_name(), "Bo");
        assert_eq!(c.organization(), "CZL");
        let c = parse_card(r#"{"emails":{"e":{"address":" a@example.com "}}}"#).unwrap();
        assert_eq!(c.display_name(), "a@example.com");
        assert_eq!(c.sort_name(), "a@example.com");
    }

    /// 全名只是组件换了顺序时按设置组合, 用户自己起的显示名原样显示; 排序键按设置取姓或名。
    #[test]
    fn display_name_follows_style() {
        let given_first = NameStyle::default();
        let surname_first = NameStyle {
            surname_first: true,
            sort_by_surname: true,
        };
        let c = parse_card(
            r#"{"name":{"full":"Hernady Michaela","components":[{"kind":"given","value":"Michaela"},{"kind":"surname","value":"Hernady"}]}}"#,
        )
        .unwrap();
        assert_eq!(c.display_name_as(given_first), "Michaela Hernady");
        assert_eq!(c.display_name_as(surname_first), "Hernady Michaela");
        assert_eq!(c.sort_name_as(given_first), "michaela hernady");
        assert_eq!(c.sort_name_as(surname_first), "hernady michaela");

        let c = parse_card(
            r#"{"name":{"full":"Míša Hernady","components":[{"kind":"title","value":"Ing."},{"kind":"given","value":"Michaela"},{"kind":"surname","value":"Hernady"}]}}"#,
        )
        .unwrap();
        assert_eq!(c.display_name_as(surname_first), "Míša Hernady");
        assert_eq!(c.sort_name_as(surname_first), "hernady michaela");

        let c = parse_card(
            r#"{"name":{"full":"Ing. Jana Nováková","components":[{"kind":"title","value":"Ing."},{"kind":"given","value":"Jana"},{"kind":"surname","value":"Nováková"}]}}"#,
        )
        .unwrap();
        assert_eq!(c.display_name_as(given_first), "Ing. Jana Nováková");
        assert_eq!(c.display_name_as(surname_first), "Ing. Nováková Jana");
        assert_eq!(c.sort_name_as(given_first), "jana nováková");

        let c = parse_card(r#"{"kind":"org","name":{"full":"ACME s.r.o."}}"#).unwrap();
        assert_eq!(c.display_name_as(surname_first), "ACME s.r.o.");
        assert_eq!(c.sort_name_as(surname_first), "acme s.r.o.");
    }

    #[test]
    fn email_and_phone_lists() {
        let c = parse_card(
            r#"{
            "emails": {
                "a": {"address": "a@example.com"},
                "b": {"address": "b@example.com", "pref": 2, "contexts": {"work": true}},
                "c": {"address": "c@example.com", "contexts": {"pref": true, "private": true}},
                "d": {"address": "  "}
            },
            "phones": {"p2": {"number": "2", "label": "手机"}, "p1": {"number": " 1 "}},
            "addressBookIds": {"y": true, "x": true, "z": false}
        }"#,
        )
        .unwrap();
        let emails = c.email_list();
        let keys: Vec<&str> = emails.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["c", "b", "a"]);
        assert_eq!(emails[0].label, "私人");
        assert_eq!(emails[1].label, "工作");
        let phones = c.phone_list();
        assert_eq!(phones[0].number, "1");
        assert_eq!(phones[1].label, "手机");
        assert_eq!(c.address_book_id_list(), ["x", "y"]);
        assert_eq!(
            serde_json::to_string(&emails[2]).unwrap(),
            r#"{"key":"a","address":"a@example.com","label":""}"#
        );
    }
}
