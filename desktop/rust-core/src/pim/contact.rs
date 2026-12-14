//! JSContact Card 中本客户端展示与检索用到的字段。编辑时对原始 JSON 打补丁,
//! 不从这个结构体整体回写, 避免丢掉不认识的字段 (照片、生日、社交账号等)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::PimError;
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
    /// 按 全名 → 姓名组件 → 昵称 → 组织 → 邮箱 的顺序取第一个非空值。
    pub fn display_name(&self) -> String {
        if let Some(name) = &self.name {
            let full = name.full.trim();
            if !full.is_empty() {
                return full.to_owned();
            }
            let mut given = Vec::new();
            let mut surname = Vec::new();
            for p in &name.components {
                match p.kind.as_str() {
                    "given" | "given2" => given.push(p.value.as_str()),
                    "surname" | "surname2" => surname.push(p.value.as_str()),
                    _ => {}
                }
            }
            let joined = join_name(&surname, &given);
            let joined = joined.trim();
            if !joined.is_empty() {
                return joined.to_owned();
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
        crate::gostrings::to_lower(&self.display_name())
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

/// 中文名姓在前且不加空格, 西文名名在前以空格分隔。
fn join_name(surname: &[&str], given: &[&str]) -> String {
    let all: String = surname.iter().chain(given).copied().collect();
    if is_cjk(&all) {
        return all;
    }
    format!("{} {}", given.join(" "), surname.join(" "))
        .trim()
        .to_owned()
}

fn is_cjk(s: &str) -> bool {
    s.chars().any(|r| u32::from(r) >= 0x2E80)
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
