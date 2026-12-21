//! 联系人的可编辑形态 (Go `api_contacts.go` 的 `ContactForm` 与 `contactFormFrom`)。
//! 表单字段与 Bulwark 的联系人表单对齐 (RFC 9553 JSContact)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use super::contacts_extra::{ContactExtra, contact_extras};
use crate::{
    gojson::null_default,
    pim::{full_is_automatic, parse_card},
};

/// 早期版本把 links 转成在线服务时写进 service 的固定中文名; 读到时按网站处理。
pub(super) const LEGACY_LINK_SERVICE: &str = "网站";

/// 邮箱 / 电话条目。`context` 取 work / private / 空; `feature` 只用于电话 (mobile/voice/fax/...)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactField {
    /// 条目在 JSContact 里的 key, 新加的条目为空; 保存时按它写回原条目。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    pub(super) value: String,
    pub(super) context: String,
    pub(super) feature: String,
    pub(super) label: String,
}

/// 结构化地址。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactAddress {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    pub(super) street: String,
    pub(super) locality: String,
    pub(super) region: String,
    pub(super) postcode: String,
    pub(super) country: String,
    pub(super) context: String,
    /// 服务器给的整段地址 (没有分量时), 只读展示。
    pub(super) full: String,
}

/// 在线服务 (社交账号、网站等)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactService {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    pub(super) service: String,
    pub(super) uri: String,
    pub(super) label: String,
    /// 来自 JSContact links (网站), 保存时写回 links; 界面显示为「网站」。
    #[serde(skip_serializing_if = "is_false")]
    pub(super) link: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 纪念日。`date` 为 YYYY-MM-DD, 不含年份时为 --MM-DD。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactDate {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    /// birth / death / wedding / 其它
    pub(super) kind: String,
    pub(super) date: String,
}

/// 个人信息 (专长、爱好、兴趣)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactInfo {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    /// expertise / hobby / interest
    pub(super) kind: String,
    pub(super) value: String,
    /// high / medium / low
    pub(super) level: String,
}

/// 相关的人 (JSContact relatedTo)。服务器以对方的 uid 或一段文字为键。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactRelation {
    /// 原卡片里的键, 新加的条目为空; 键没变时保存沿用原条目 (保留编辑器不管的关系种类)。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    /// 对方的名字 (文字), 或指向通讯录里联系人的 uid。
    pub(super) value: String,
    /// 关系种类: spouse / child / parent / sibling / friend / colleague ... (RFC 9553 的 relation), 空为未注明。
    pub(super) relation: String,
    /// value 是同账号某个联系人的 uid 时, 那个联系人的 id (界面据此显示其名字); 保存时由 id 换回 uid。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) contact_id: String,
}

/// 偏好的语言 (JSContact preferredLanguages)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactLanguage {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) key: String,
    /// 语言标签 (BCP 47), 如 cs、en-GB。
    pub(super) language: String,
}

/// 联系人的完整可编辑形态, 读写共用。列表在 Go 里是 nil 切片时给界面 null。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ContactForm {
    pub(super) account_id: String,
    pub(super) id: String,
    pub(super) uid: String,
    pub(super) address_book_id: String,
    /// individual / org / group
    pub(super) kind: String,

    pub(super) prefix: String,
    pub(super) given: String,
    pub(super) middle: String,
    pub(super) surname: String,
    pub(super) suffix: String,
    pub(super) nickname: String,
    /// 自己起的显示名 (name.full); 空表示按姓名自动组合 (先后见设置)。
    /// 全名只是姓名换了个顺序 (Exchange 导入的 "姓 名") 时读成空。
    pub(super) full_name: String,
    /// 名与姓的读音 (name 组件的 phonetic), 如中文的拼音、日文的假名。
    pub(super) phonetic_given: String,
    pub(super) phonetic_surname: String,

    pub(super) organization: String,
    pub(super) department: String,
    pub(super) job_title: String,
    pub(super) role: String,

    pub(super) emails: Option<Vec<ContactField>>,
    pub(super) phones: Option<Vec<ContactField>>,
    pub(super) addresses: Option<Vec<ContactAddress>>,
    pub(super) online_services: Option<Vec<ContactService>>,
    pub(super) anniversaries: Option<Vec<ContactDate>>,
    pub(super) personal_info: Option<Vec<ContactInfo>>,
    pub(super) related: Option<Vec<ContactRelation>>,
    pub(super) languages: Option<Vec<ContactLanguage>>,
    pub(super) keywords: Option<Vec<String>>,
    pub(super) notes: String,

    /// data URI 或空。读取时带 `photo_url` 供显示; 保存时 `photo_changed` 为真才改照片。
    pub(super) photo: String,
    pub(super) photo_url: String,
    pub(super) photo_changed: bool,

    /// 群组成员的联系人 id (同账号)。服务器按 uid 存成员, 映射在后端完成。
    pub(super) member_ids: Option<Vec<String>>,
    /// 成员的 uid (不给界面)。
    #[serde(skip)]
    pub(super) members: Vec<String>,

    pub(super) display_name: String,
    pub(super) read_only: bool,

    /// 卡片上编辑器不管的属性, 只读 (详情页的「更多信息」); 界面发回来的不看。
    #[serde(skip_deserializing)]
    pub(super) extras: Option<Vec<ContactExtra>>,
}

/// 列表字段的只读视图 (Go 里 nil 与空切片一样遍历)。
pub(super) fn items<T>(list: &Option<Vec<T>>) -> &[T] {
    list.as_deref().unwrap_or_default()
}

fn push<T>(list: &mut Option<Vec<T>>, item: T) {
    list.get_or_insert_with(Vec::new).push(item);
}

/// 一个属性按 Go 的宽松规则解码: 缺、null 或类型不对时取零值, 不影响别的属性
/// (Go 的 `json.Unmarshal` 遇到类型不对的字段会跳过它继续解别的)。
fn field<T: DeserializeOwned + Default>(top: &Map<String, Value>, name: &str) -> T {
    top.get(name)
        .and_then(|v| {
            serde_json::from_value::<Option<T>>(v.clone())
                .ok()
                .flatten()
        })
        .unwrap_or_default()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Component {
    #[serde(deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    value: String,
    #[serde(deserialize_with = "null_default")]
    phonetic: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Name {
    #[serde(deserialize_with = "null_default")]
    full: String,
    #[serde(deserialize_with = "null_default")]
    components: Vec<Component>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Named {
    #[serde(deserialize_with = "null_default")]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Organization {
    #[serde(deserialize_with = "null_default")]
    name: String,
    #[serde(deserialize_with = "null_default")]
    units: Vec<Named>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Title {
    #[serde(deserialize_with = "null_default")]
    name: String,
    #[serde(deserialize_with = "null_default")]
    kind: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Email {
    #[serde(deserialize_with = "null_default")]
    address: String,
    #[serde(deserialize_with = "null_default")]
    contexts: BTreeMap<String, bool>,
    #[serde(deserialize_with = "null_default")]
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Phone {
    #[serde(deserialize_with = "null_default")]
    number: String,
    #[serde(deserialize_with = "null_default")]
    contexts: BTreeMap<String, bool>,
    #[serde(deserialize_with = "null_default")]
    features: BTreeMap<String, bool>,
    #[serde(deserialize_with = "null_default")]
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Address {
    #[serde(deserialize_with = "null_default")]
    full: String,
    #[serde(deserialize_with = "null_default")]
    components: Vec<Component>,
    #[serde(deserialize_with = "null_default")]
    contexts: BTreeMap<String, bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Service {
    #[serde(deserialize_with = "null_default")]
    service: String,
    #[serde(deserialize_with = "null_default")]
    uri: String,
    #[serde(deserialize_with = "null_default")]
    user: String,
    #[serde(deserialize_with = "null_default")]
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Link {
    #[serde(deserialize_with = "null_default")]
    uri: String,
    #[serde(deserialize_with = "null_default")]
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Anniversary {
    #[serde(deserialize_with = "null_default")]
    kind: String,
    date: Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Info {
    #[serde(deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    value: String,
    #[serde(deserialize_with = "null_default")]
    level: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Relation {
    #[serde(deserialize_with = "null_default")]
    relation: BTreeMap<String, bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LanguagePref {
    #[serde(deserialize_with = "null_default")]
    language: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Note {
    #[serde(deserialize_with = "null_default")]
    note: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Media {
    #[serde(deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    uri: String,
    #[serde(deserialize_with = "null_default")]
    blob_id: String,
}

/// 条目映射里 null 的条目当作零值条目 (Go 把 null 解进结构体得到零值)。
type Entries<T> = BTreeMap<String, Option<T>>;

fn entries<T: DeserializeOwned + Default>(
    top: &Map<String, Value>,
    name: &str,
) -> BTreeMap<String, T> {
    field::<Entries<T>>(top, name)
        .into_iter()
        .map(|(k, v)| (k, v.unwrap_or_default()))
        .collect()
}

/// 从服务器原文读出表单。读不懂的部分取零值, 不报错。
pub(super) fn contact_form_from(raw: &str) -> ContactForm {
    let top: Map<String, Value> = serde_json::from_str(raw).unwrap_or_default();
    let mut f = ContactForm {
        id: field(&top, "id"),
        uid: field(&top, "uid"),
        kind: field(&top, "kind"),
        ..ContactForm::default()
    };
    if f.kind.is_empty() {
        f.kind = "individual".into();
    }
    if let Ok(card) = parse_card(raw) {
        f.display_name = card.display_name();
        f.address_book_id = card
            .address_book_id_list()
            .into_iter()
            .next()
            .unwrap_or_default();
    }

    if let Some(name) = field::<Option<Name>>(&top, "name") {
        for p in &name.components {
            match p.kind.as_str() {
                "title" | "prefix" => f.prefix.clone_from(&p.value),
                "given" => {
                    f.given.clone_from(&p.value);
                    f.phonetic_given.clone_from(&p.phonetic);
                }
                "given2" | "additional" | "middle" => f.middle.clone_from(&p.value),
                "surname" | "surname2" => {
                    f.surname = format!("{} {}", f.surname, p.value).trim().to_owned();
                    f.phonetic_surname = format!("{} {}", f.phonetic_surname, p.phonetic)
                        .trim()
                        .to_owned();
                }
                "generation" | "suffix" | "credential" => f.suffix.clone_from(&p.value),
                _ => {}
            }
        }
        // 只有全名没有分量 (常见于从其它客户端导入的卡片) 时, 把全名放进"名", 保存时不丢名字。
        if f.given.is_empty() && f.surname.is_empty() && !name.full.is_empty() && f.kind != "org" {
            f.given = name.full;
        } else if f.kind == "individual" {
            let values: Vec<&str> = name.components.iter().map(|c| c.value.as_str()).collect();
            if !full_is_automatic(&name.full, &values) {
                f.full_name = name.full.trim().to_owned();
            }
        }
    }
    if let Some(n) = entries::<Named>(&top, "nicknames")
        .into_values()
        .find(|n| !n.name.is_empty())
    {
        f.nickname = n.name;
    }
    if let Some(o) = entries::<Organization>(&top, "organizations")
        .into_values()
        .next()
    {
        f.organization = o.name;
        if let Some(u) = o.units.into_iter().next() {
            f.department = u.name;
        }
    }
    for t in entries::<Title>(&top, "titles").into_values() {
        if t.kind == "role" {
            f.role = t.name;
        } else if f.job_title.is_empty() {
            f.job_title = t.name;
        }
    }
    for (k, e) in entries::<Email>(&top, "emails") {
        if !e.address.is_empty() {
            push(
                &mut f.emails,
                ContactField {
                    key: k,
                    value: e.address,
                    context: first_context(&e.contexts),
                    label: e.label,
                    ..ContactField::default()
                },
            );
        }
    }
    for (k, p) in entries::<Phone>(&top, "phones") {
        if !p.number.is_empty() {
            push(
                &mut f.phones,
                ContactField {
                    key: k,
                    value: p.number,
                    context: first_context(&p.contexts),
                    feature: first_feature(&p.features),
                    label: p.label,
                },
            );
        }
    }
    for (k, ad) in entries::<Address>(&top, "addresses") {
        let mut out = ContactAddress {
            key: k,
            context: first_context(&ad.contexts),
            full: ad.full,
            ..ContactAddress::default()
        };
        for c in ad.components {
            match c.kind.as_str() {
                "name" | "number" | "street" | "direction" | "building" | "floor" | "apartment"
                | "room" | "subdistrict" | "district" | "block" => {
                    out.street = format!("{} {}", out.street, c.value).trim().to_owned();
                }
                "locality" => out.locality = c.value,
                "region" => out.region = c.value,
                "postcode" => out.postcode = c.value,
                "country" => out.country = c.value,
                _ => {}
            }
        }
        push(&mut f.addresses, out);
    }
    for (k, s) in entries::<Service>(&top, "onlineServices") {
        let uri = if s.uri.is_empty() { s.user } else { s.uri };
        if uri.is_empty() {
            continue;
        }
        let item = if s.service == LEGACY_LINK_SERVICE {
            ContactService {
                uri,
                label: s.label,
                link: true,
                ..ContactService::default()
            }
        } else {
            ContactService {
                key: k,
                service: s.service,
                uri,
                label: s.label,
                link: false,
            }
        };
        push(&mut f.online_services, item);
    }
    for (k, l) in entries::<Link>(&top, "links") {
        if !l.uri.is_empty() {
            push(
                &mut f.online_services,
                ContactService {
                    key: k,
                    uri: l.uri,
                    label: l.label,
                    link: true,
                    ..ContactService::default()
                },
            );
        }
    }
    for (k, an) in entries::<Anniversary>(&top, "anniversaries") {
        let date = partial_date(&an.date);
        if !date.is_empty() {
            push(
                &mut f.anniversaries,
                ContactDate {
                    key: k,
                    kind: an.kind,
                    date,
                },
            );
        }
    }
    for (k, p) in entries::<Info>(&top, "personalInfo") {
        if !p.value.is_empty() {
            push(
                &mut f.personal_info,
                ContactInfo {
                    key: k,
                    kind: p.kind,
                    value: p.value,
                    level: p.level,
                },
            );
        }
    }
    for (k, r) in entries::<Relation>(&top, "relatedTo") {
        if k.trim().is_empty() {
            continue;
        }
        push(
            &mut f.related,
            ContactRelation {
                value: k.clone(),
                key: k,
                relation: first_relation(&r.relation),
                ..ContactRelation::default()
            },
        );
    }
    for (k, l) in entries::<LanguagePref>(&top, "preferredLanguages") {
        if !l.language.trim().is_empty() {
            push(
                &mut f.languages,
                ContactLanguage {
                    key: k,
                    language: l.language.trim().to_owned(),
                },
            );
        }
    }
    for (k, on) in field::<BTreeMap<String, bool>>(&top, "keywords") {
        if on {
            push(&mut f.keywords, k);
        }
    }
    if let Some(n) = entries::<Note>(&top, "notes")
        .into_values()
        .find(|n| !n.note.is_empty())
    {
        f.notes = n.note;
    }
    if let Some(m) = entries::<Media>(&top, "media")
        .into_values()
        .find(|m| m.kind == "photo")
    {
        if m.uri.starts_with("data:") {
            f.photo = m.uri;
        } else if !m.blob_id.is_empty() {
            f.photo_url = format!("blob:{}", m.blob_id);
        }
    }
    f.members = field::<BTreeMap<String, bool>>(&top, "members")
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(uid, _)| uid)
        .collect();
    let extras = contact_extras(&top);
    if !extras.is_empty() {
        f.extras = Some(extras);
    }
    f
}

fn first_context(m: &BTreeMap<String, bool>) -> String {
    first_of(m, &["work", "private"])
}

/// 编辑器只给一个关系种类: 常见的优先, 都不是时取第一个 (保留服务器上的写法)。
fn first_relation(m: &BTreeMap<String, bool>) -> String {
    let known = first_of(m, RELATIONS);
    if !known.is_empty() {
        return known;
    }
    m.iter()
        .find(|(_, on)| **on)
        .map(|(k, _)| k.clone())
        .unwrap_or_default()
}

/// 编辑器列出的关系种类 (RFC 9553 relation 的一部分), 先后即界面里的顺序。
pub(super) const RELATIONS: &[&str] = &[
    "spouse",
    "sweetheart",
    "child",
    "parent",
    "sibling",
    "kin",
    "friend",
    "colleague",
    "co-worker",
    "agent",
    "emergency",
];

fn first_feature(m: &BTreeMap<String, bool>) -> String {
    first_of(
        m,
        &[
            "mobile",
            "voice",
            "fax",
            "pager",
            "text",
            "video",
            "textphone",
            "main-number",
        ],
    )
}

fn first_of(m: &BTreeMap<String, bool>, order: &[&str]) -> String {
    order
        .iter()
        .find(|k| m.get(**k).copied().unwrap_or(false))
        .map(|k| (*k).to_owned())
        .unwrap_or_default()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PartialDate {
    year: i64,
    month: i64,
    day: i64,
}

/// 纪念日日期: 字符串 (YYYY-MM-DD) 或 PartialDate 对象, 也认 Timestamp (`utc`)。
fn partial_date(raw: &Value) -> String {
    if let Value::String(s) = raw {
        return s.get(..10).unwrap_or(s).to_owned();
    }
    let pd = serde_json::from_value::<PartialDate>(raw.clone()).ok();
    match pd {
        Some(pd) if pd.month != 0 => {
            if pd.year > 0 {
                format!("{:04}-{:02}-{:02}", pd.year, pd.month, pd.day)
            } else {
                format!("--{:02}-{:02}", pd.month, pd.day)
            }
        }
        _ => raw
            .get("utc")
            .or_else(|| raw.get("UTC"))
            .and_then(Value::as_str)
            .and_then(|s| s.get(..10))
            .unwrap_or_default()
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// 对应 Go TestContactLinksRoundTrip 的读取部分: 网站是 links, 旧版存成「网站」服务的也读成网站。
    #[test]
    fn contact_links_read_as_websites() {
        let raw = r#"{"id":"c1","uid":"u1","kind":"individual","name":{"full":"Jana"},
            "links":{"k1":{"uri":"https://example.cz"}},
            "onlineServices":{"s1":{"service":"网站","uri":"https://old.example.cz"},"s2":{"service":"Mastodon","uri":"@jana@example.social"}}}"#;
        let f = contact_form_from(raw);
        let (mut links, mut services) = (0, 0);
        for s in items(&f.online_services) {
            assert_ne!(
                s.service, LEGACY_LINK_SERVICE,
                "Chinese service name leaked"
            );
            if s.link {
                links += 1;
            } else if s.service == "Mastodon" {
                services += 1;
            }
        }
        assert_eq!((links, services), (2, 1));
        assert_eq!(f.given, "Jana");
    }

    #[test]
    fn form_reads_every_part() {
        let raw = json!({
            "id": "c1", "uid": "u1", "addressBookIds": {"b": true},
            "name": {"components": [{"kind": "title", "value": "Dr."}, {"kind": "given", "value": "Jana"},
                {"kind": "surname", "value": "Nováková"}, {"kind": "surname2", "value": "Malá"}]},
            "nicknames": {"n": {"name": "J"}},
            "organizations": {"o": {"name": "ACME", "units": [{"name": "R&D"}]}},
            "titles": {"a": {"name": "Boss", "kind": "role"}, "b": {"name": "Engineer"}},
            "phones": {"p": {"number": "+420 1", "features": {"text": true, "mobile": true}, "contexts": {"private": true}}},
            "addresses": {"a": {"components": [{"kind": "name", "value": "Main"}, {"kind": "number", "value": "1"},
                {"kind": "locality", "value": "Praha"}, {"kind": "country", "value": "CZ"}]}},
            "anniversaries": {"b": {"kind": "birth", "date": {"@type": "PartialDate", "month": 3, "day": 21}},
                "w": {"kind": "wedding", "date": "2001-05-06T00:00:00Z"},
                "t": {"kind": "death", "date": {"@type": "Timestamp", "utc": "2020-01-02T00:00:00Z"}}},
            "personalInfo": {"x": {"kind": "hobby", "value": "chess", "level": "high"}},
            "keywords": {"vip": true, "old": false, "a": true},
            "notes": {"n": {"note": "hi"}},
            "media": {"m": {"kind": "photo", "blobId": "B1"}},
            "members": {"u2": true, "u3": false}
        })
        .to_string();
        let f = contact_form_from(&raw);
        assert_eq!(
            (f.prefix.as_str(), f.given.as_str(), f.surname.as_str()),
            ("Dr.", "Jana", "Nováková Malá")
        );
        assert_eq!(f.address_book_id, "b");
        assert_eq!(f.kind, "individual");
        assert_eq!(f.nickname, "J");
        assert_eq!(
            (f.organization.as_str(), f.department.as_str()),
            ("ACME", "R&D")
        );
        assert_eq!(
            (f.role.as_str(), f.job_title.as_str()),
            ("Boss", "Engineer")
        );
        let p = &items(&f.phones)[0];
        assert_eq!(
            (p.feature.as_str(), p.context.as_str()),
            ("mobile", "private")
        );
        let a = &items(&f.addresses)[0];
        assert_eq!(
            (a.street.as_str(), a.locality.as_str()),
            ("Main 1", "Praha")
        );
        let dates: Vec<&str> = items(&f.anniversaries)
            .iter()
            .map(|d| d.date.as_str())
            .collect();
        assert_eq!(dates, ["--03-21", "2020-01-02", "2001-05-06"]);
        assert_eq!(f.keywords, Some(vec!["a".to_owned(), "vip".to_owned()]));
        assert_eq!(f.notes, "hi");
        assert_eq!(f.photo_url, "blob:B1");
        assert_eq!(f.members, ["u2"]);
        assert!(f.emails.is_none());
        // 给界面的 JSON: 没有的列表是 null, key 为空时省略。
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["emails"], json!(null));
        assert!(v.get("members").is_none());
        assert_eq!(v["phones"][0]["key"], json!("p"));
    }

    /// 全名只是姓名换了顺序时不算自定义的显示名; 读音、相关的人与偏好语言都读出来。
    #[test]
    fn form_reads_display_name_and_extras() {
        let raw = json!({
            "id": "c1",
            "name": {"full": "Hernady Michaela", "phoneticScript": "Latn", "components": [
                {"kind": "given", "value": "Michaela", "phonetic": "mi-cha-e-la"},
                {"kind": "surname", "value": "Hernady", "phonetic": "her-na-dy"}]},
            "relatedTo": {"urn:uuid:u2": {"relation": {"spouse": true}},
                "Jan Novák": {"relation": {"x-boss": true, "friend": true}}, " ": {}},
            "preferredLanguages": {"l1": {"language": "cs", "pref": 1}, "l2": {"language": " "}}
        })
        .to_string();
        let f = contact_form_from(&raw);
        assert_eq!(f.full_name, "");
        assert_eq!(
            (f.phonetic_given.as_str(), f.phonetic_surname.as_str()),
            ("mi-cha-e-la", "her-na-dy")
        );
        let related: Vec<(&str, &str)> = items(&f.related)
            .iter()
            .map(|r| (r.value.as_str(), r.relation.as_str()))
            .collect();
        assert_eq!(
            related,
            [("Jan Novák", "friend"), ("urn:uuid:u2", "spouse")]
        );
        assert_eq!(items(&f.related)[0].key, "Jan Novák");
        let langs: Vec<&str> = items(&f.languages)
            .iter()
            .map(|l| l.language.as_str())
            .collect();
        assert_eq!(langs, ["cs"]);

        let custom = contact_form_from(
            r#"{"name":{"full":"Míša Hernady","components":[{"kind":"given","value":"Michaela"},{"kind":"surname","value":"Hernady"}]}}"#,
        );
        assert_eq!(custom.full_name, "Míša Hernady");
        let only_full = contact_form_from(r#"{"name":{"full":"Jana"}}"#);
        assert_eq!(
            (only_full.given.as_str(), only_full.full_name.as_str()),
            ("Jana", "")
        );
    }

    #[test]
    fn bad_types_do_not_spoil_other_fields() {
        let f = contact_form_from(
            r#"{"id":"c","emails":"oops","name":{"full":"Org"},"kind":"org","organizations":{"o":{"name":"ACME"}}}"#,
        );
        assert_eq!(f.kind, "org");
        assert_eq!(f.given, "");
        assert_eq!(f.organization, "ACME");
        assert!(f.emails.is_none());
    }
}
