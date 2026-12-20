//! 联系人 → 系统通讯录里的一个联系人 (Android `ContactsContract` 的数据行, 见壳的 `SystemContacts.java`)。
//!
//! 字段取自联系人表单 ([`contact_form_from`]), 与本程序联系人详情里看到的一致。
//! 群组卡片、只在「信任的发件人」通讯录里的卡片 (放行远程图片时自动记下的地址, 不是联系人) 不进系统通讯录;
//! 照片也不带 (要另外下载)。

use std::collections::HashSet;

use serde::Serialize;

use super::{
    contacts_form::{contact_form_from, items},
    system_sync_events::row_hash,
};
use crate::pim::parse_card;

/// 邮箱或电话。`context` 取 work / private / 空, `feature` 只有电话有 (mobile / fax / pager …)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemField {
    pub(super) value: String,
    pub(super) context: String,
    pub(super) feature: String,
    pub(super) label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemAddress {
    pub(super) street: String,
    pub(super) city: String,
    pub(super) region: String,
    pub(super) postcode: String,
    pub(super) country: String,
    /// 服务器给的整段地址 (没有分量时)。
    pub(super) full: String,
    pub(super) context: String,
}

/// 系统通讯录里的一个联系人。`key` 是 `<账号>/<联系人 id>`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemContact {
    pub(super) key: String,
    /// 其余字段的摘要; 原生壳比对它决定要不要重写这个联系人。
    pub(super) hash: String,
    pub(super) display_name: String,
    pub(super) prefix: String,
    pub(super) given: String,
    pub(super) middle: String,
    pub(super) surname: String,
    pub(super) suffix: String,
    pub(super) nickname: String,
    pub(super) organization: String,
    pub(super) department: String,
    pub(super) job_title: String,
    pub(super) emails: Vec<SystemField>,
    pub(super) phones: Vec<SystemField>,
    pub(super) addresses: Vec<SystemAddress>,
    pub(super) websites: Vec<String>,
    /// YYYY-MM-DD, 不含年份时为 --MM-DD; 没有为空。
    pub(super) birthday: String,
    pub(super) notes: String,
}

/// 把一张卡片换成系统联系人。`trusted_books` 是这个账号「信任的发件人」通讯录的 id。
/// 群组、只在信任通讯录里的、既没有名字也没有邮箱电话的卡片返回 `None`。
pub(super) fn system_contact(
    account_id: &str,
    raw: &str,
    trusted_books: &HashSet<String>,
) -> Option<SystemContact> {
    let f = contact_form_from(raw);
    if f.id.is_empty() || f.kind == "group" {
        return None;
    }
    let books = parse_card(raw).ok()?.address_book_id_list();
    if !books.is_empty() && books.iter().all(|b| trusted_books.contains(b)) {
        return None;
    }
    let field = |c: &super::contacts_form::ContactField| SystemField {
        value: c.value.trim().to_owned(),
        context: c.context.clone(),
        feature: c.feature.clone(),
        label: c.label.clone(),
    };
    let emails: Vec<SystemField> = items(&f.emails).iter().map(field).collect();
    let phones: Vec<SystemField> = items(&f.phones).iter().map(field).collect();
    if f.display_name.is_empty() && emails.is_empty() && phones.is_empty() {
        return None;
    }
    // 只有全名的卡片, 表单把全名放在「名」里; 这里不拆, 系统通讯录按显示名展示。
    let only_full = f.surname.is_empty() && f.given.trim() == f.display_name;
    let mut c = SystemContact {
        key: format!("{account_id}/{}", f.id),
        display_name: f.display_name.clone(),
        prefix: f.prefix.clone(),
        given: if only_full {
            String::new()
        } else {
            f.given.clone()
        },
        middle: f.middle.clone(),
        surname: f.surname.clone(),
        suffix: f.suffix.clone(),
        nickname: f.nickname.clone(),
        organization: f.organization.clone(),
        department: f.department.clone(),
        job_title: f.job_title.clone(),
        emails,
        phones,
        addresses: items(&f.addresses)
            .iter()
            .map(|a| SystemAddress {
                street: a.street.clone(),
                city: a.locality.clone(),
                region: a.region.clone(),
                postcode: a.postcode.clone(),
                country: a.country.clone(),
                full: a.full.clone(),
                context: a.context.clone(),
            })
            .collect(),
        websites: items(&f.online_services)
            .iter()
            .filter(|s| s.link)
            .map(|s| s.uri.clone())
            .collect(),
        birthday: items(&f.anniversaries)
            .iter()
            .find(|d| d.kind == "birth")
            .map(|d| d.date.clone())
            .unwrap_or_default(),
        notes: f.notes.clone(),
        ..SystemContact::default()
    };
    c.hash = row_hash(&c);
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted() -> HashSet<String> {
        ["bt".to_owned()].into()
    }

    #[test]
    fn card_fields_reach_the_system_contact() {
        let raw = r#"{
            "id":"k1","addressBookIds":{"b1":true},
            "name":{"components":[{"kind":"given","value":"Jan"},{"kind":"surname","value":"Novák"}]},
            "nicknames":{"n":{"name":"Honza"}},
            "organizations":{"o":{"name":"Example s.r.o.","units":[{"name":"Sales"}]}},
            "titles":{"t":{"name":"Manager"}},
            "emails":{"e1":{"address":" jan@example.com ","contexts":{"work":true}}},
            "phones":{"p1":{"number":"+420 123 456 789","features":{"mobile":true},"contexts":{"private":true}},
                      "p2":{"number":"+420 222","label":"Reception"}},
            "addresses":{"a1":{"contexts":{"work":true},"components":[
                {"kind":"name","value":"Dlouhá"},{"kind":"number","value":"12"},
                {"kind":"locality","value":"Praha"},{"kind":"postcode","value":"110 00"},{"kind":"country","value":"CZ"}]}},
            "links":{"l1":{"uri":"https://example.com"}},
            "onlineServices":{"s1":{"service":"Mastodon","uri":"https://social.example/@jan"}},
            "anniversaries":{"b":{"kind":"birth","date":{"year":1990,"month":4,"day":2}},
                             "w":{"kind":"wedding","date":{"year":2015,"month":6,"day":1}}},
            "notes":{"n1":{"note":"Met in Brno"}}
        }"#;
        let c = system_contact("a", raw, &trusted()).unwrap();
        assert_eq!(c.key, "a/k1");
        assert_eq!(c.display_name, "Jan Novák");
        assert_eq!((c.given.as_str(), c.surname.as_str()), ("Jan", "Novák"));
        assert_eq!(c.nickname, "Honza");
        assert_eq!(
            (
                c.organization.as_str(),
                c.department.as_str(),
                c.job_title.as_str()
            ),
            ("Example s.r.o.", "Sales", "Manager")
        );
        assert_eq!(
            c.emails,
            vec![SystemField {
                value: "jan@example.com".into(),
                context: "work".into(),
                ..SystemField::default()
            }]
        );
        assert_eq!(c.phones.len(), 2);
        assert_eq!(
            (c.phones[0].feature.as_str(), c.phones[0].context.as_str()),
            ("mobile", "private")
        );
        assert_eq!(c.phones[1].label, "Reception");
        assert_eq!(
            c.addresses,
            vec![SystemAddress {
                street: "Dlouhá 12".into(),
                city: "Praha".into(),
                postcode: "110 00".into(),
                country: "CZ".into(),
                context: "work".into(),
                ..SystemAddress::default()
            }]
        );
        // 只有网站算网址, 社交账号不算。
        assert_eq!(c.websites, ["https://example.com"]);
        assert_eq!(c.birthday, "1990-04-02");
        assert_eq!(c.notes, "Met in Brno");
        assert_eq!(c.hash.len(), 16);
    }

    #[test]
    fn full_name_only_is_not_split() {
        let c = system_contact("a", r#"{"id":"k2","name":{"full":"张三"}}"#, &trusted()).unwrap();
        assert_eq!(c.display_name, "张三");
        assert!(c.given.is_empty() && c.surname.is_empty());
    }

    #[test]
    fn groups_trusted_only_and_empty_cards_are_skipped() {
        let t = trusted();
        assert!(
            system_contact(
                "a",
                r#"{"id":"g","kind":"group","name":{"full":"Team"}}"#,
                &t
            )
            .is_none()
        );
        assert!(
            system_contact(
                "a",
                r#"{"id":"t","addressBookIds":{"bt":true},"emails":{"e":{"address":"x@example.com"}}}"#,
                &t
            )
            .is_none()
        );
        // 同时在别的通讯录里的卡片是联系人。
        assert!(
            system_contact(
                "a",
                r#"{"id":"t2","addressBookIds":{"bt":true,"b1":true},"emails":{"e":{"address":"x@example.com"}}}"#,
                &t
            )
            .is_some()
        );
        assert!(system_contact("a", r#"{"id":"e","addressBookIds":{"b1":true}}"#, &t).is_none());
        assert!(system_contact("a", "not json", &t).is_none());
    }

    #[test]
    fn hash_follows_content() {
        let raw = |n: &str| format!(r#"{{"id":"k","name":{{"full":"{n}"}}}}"#);
        let t = trusted();
        let (a, b, c) = (
            system_contact("a", &raw("A"), &t).unwrap(),
            system_contact("a", &raw("A"), &t).unwrap(),
            system_contact("a", &raw("B"), &t).unwrap(),
        );
        assert_eq!(a.hash, b.hash);
        assert_ne!(a.hash, c.hash);
    }
}
