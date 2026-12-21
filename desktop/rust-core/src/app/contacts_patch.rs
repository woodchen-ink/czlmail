//! 联系人表单 → JSContact 属性, 修改时以原卡片为底只发改动 (Go `api_contacts.go` 的 `contactProps`
//! 与 `contact_patch.go`)。
//!
//! 编辑器只管理 JSContact 的一部分字段: 邮箱只认一个 context、电话只认一个 feature、地址把街道类分量合成一栏,
//! pref、kind、mediaType、countryCode 等一概不管。整体重写会把这些连同条目原有的 key 一起丢掉,
//! 所以写回时以原卡片为底: 编辑器里没改的属性不发, 改过的列表按原 key 写回, 条目上只改用户动过的字段。

use std::{collections::BTreeMap, sync::LazyLock};

use jiff::Timestamp;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::contacts_form::{
    ContactAddress, ContactDate, ContactField, ContactForm, ContactInfo, ContactLanguage,
    ContactService, contact_form_from, items,
};
use crate::{AppError, AppResult, pim::NameParts};

/// Go 正则的 `\s` 只是 ASCII 空白, `\d` 只是 ASCII 数字。
static EMAIL_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[^\t\n\x0C\r @]+@[^\t\n\x0C\r @]+\.[^\t\n\x0C\r @]+$").ok());
static DATE_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^([0-9]{4}|-)-([0-9]{2})-([0-9]{2})$").ok());

/// 保存联系人时服务器上的原卡片 (取自本机缓存)。
pub(super) struct ContactOrig {
    form: ContactForm,
    /// 原卡片的 name (组件以外的 sortAs、phoneticSystem 等要保留)。
    name: Map<String, Value>,
    /// 属性名 → 条目 key → 条目。
    entries: BTreeMap<String, BTreeMap<String, Map<String, Value>>>,
}

impl ContactOrig {
    /// 解析原卡片; 解析不了时为 None, 保存退回整体重写。
    pub(super) fn new(raw: &str) -> Option<Self> {
        let top: Map<String, Value> = serde_json::from_str(raw).ok()?;
        let mut entries = BTreeMap::new();
        for name in [
            "emails",
            "phones",
            "addresses",
            "onlineServices",
            "links",
            "anniversaries",
            "personalInfo",
            "relatedTo",
            "preferredLanguages",
        ] {
            if let Some(v) = top.get(name)
                && let Ok(Some(m)) = serde_json::from_value::<
                    Option<BTreeMap<String, Map<String, Value>>>,
                >(v.clone())
            {
                entries.insert(name.to_owned(), m);
            }
        }
        let name = top
            .get("name")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Some(Self {
            form: contact_form_from(raw),
            name,
            entries,
        })
    }

    fn list(o: Option<&Self>, name: &str, prefix: &'static str) -> Entries {
        Entries {
            orig: o
                .and_then(|o| o.entries.get(name))
                .cloned()
                .unwrap_or_default(),
            prefix,
            out: BTreeMap::new(),
        }
    }

    /// 按 key 取原卡片在编辑器里的样子, 用来判断用户改了哪些字段。
    fn field(
        o: Option<&Self>,
        list: fn(&ContactForm) -> &[ContactField],
        key: &str,
    ) -> ContactField {
        o.filter(|_| !key.is_empty())
            .and_then(|o| list(&o.form).iter().find(|v| v.key == key).cloned())
            .unwrap_or_default()
    }

    fn address(o: Option<&Self>, key: &str) -> ContactAddress {
        o.filter(|_| !key.is_empty())
            .and_then(|o| {
                items(&o.form.addresses)
                    .iter()
                    .find(|v| v.key == key)
                    .cloned()
            })
            .unwrap_or_default()
    }

    fn service(o: Option<&Self>, key: &str, link: bool) -> ContactService {
        o.filter(|_| !key.is_empty())
            .and_then(|o| {
                items(&o.form.online_services)
                    .iter()
                    .find(|v| v.key == key && v.link == link)
                    .cloned()
            })
            .unwrap_or_default()
    }

    fn date(o: Option<&Self>, key: &str) -> ContactDate {
        o.filter(|_| !key.is_empty())
            .and_then(|o| {
                items(&o.form.anniversaries)
                    .iter()
                    .find(|v| v.key == key)
                    .cloned()
            })
            .unwrap_or_default()
    }

    fn language(o: Option<&Self>, key: &str) -> ContactLanguage {
        o.filter(|_| !key.is_empty())
            .and_then(|o| {
                items(&o.form.languages)
                    .iter()
                    .find(|v| v.key == key)
                    .cloned()
            })
            .unwrap_or_default()
    }

    fn info(o: Option<&Self>, key: &str) -> ContactInfo {
        o.filter(|_| !key.is_empty())
            .and_then(|o| {
                items(&o.form.personal_info)
                    .iter()
                    .find(|v| v.key == key)
                    .cloned()
            })
            .unwrap_or_default()
    }
}

/// 一个列表属性的条目: 沿用原 key 时以原条目为底, 新条目取不冲突的新 key。
struct Entries {
    orig: BTreeMap<String, Map<String, Value>>,
    prefix: &'static str,
    out: BTreeMap<String, Map<String, Value>>,
}

impl Entries {
    /// 返回条目与 fresh: fresh 为真表示新条目, 所有字段都要写。
    fn entry(&mut self, key: &str, i: usize) -> (&mut Map<String, Value>, bool) {
        if !key.is_empty()
            && !self.out.contains_key(key)
            && let Some(src) = self.orig.get(key)
        {
            let e = self
                .out
                .entry(key.to_owned())
                .or_insert_with(|| src.clone());
            return (e, false);
        }
        let mut k = format!("{}{i}", self.prefix);
        let mut n = 1;
        while self.taken(&k) {
            k = format!("{}{i}_{n}", self.prefix);
            n += 1;
        }
        (self.out.entry(k).or_default(), true)
    }

    fn taken(&self, key: &str) -> bool {
        self.out.contains_key(key) || self.orig.contains_key(key)
    }

    /// 写出属性值; 一条都没有时为 null (删除该属性)。
    fn value(self) -> Value {
        if self.out.is_empty() {
            return Value::Null;
        }
        Value::Object(
            self.out
                .into_iter()
                .map(|(k, v)| (k, Value::Object(v)))
                .collect(),
        )
    }
}

/// fresh 或字段被改动时写入字段; 值为 null 或空串表示去掉该字段。
fn put(e: &mut Map<String, Value>, fresh: bool, changed: bool, field: &str, value: Value) {
    if !fresh && !changed {
        return;
    }
    if value.is_null() || value.as_str() == Some("") {
        e.remove(field);
        return;
    }
    e.insert(field.to_owned(), value);
}

/// 编辑器里的单个取值写成 JSContact 的集合 (`{"work": true}`); 空值为 null, 表示去掉该字段。
fn context_map(v: &str) -> Value {
    if v.is_empty() {
        return Value::Null;
    }
    Value::Object(Map::from_iter([(v.to_owned(), Value::Bool(true))]))
}

fn null_if_empty(m: Map<String, Value>) -> Value {
    if m.is_empty() {
        Value::Null
    } else {
        Value::Object(m)
    }
}

/// 表单转成 JSContact 属性。取值为 null 的属性在更新时表示删除。
/// `o` 是原卡片 (修改时): 列表条目按原 key 写回, 只改用户动过的字段; 为 None 时整体重写 (新建)。
pub(super) fn contact_props(
    f: &ContactForm,
    o: Option<&ContactOrig>,
) -> AppResult<Map<String, Value>> {
    let kind = if f.kind.is_empty() {
        "individual"
    } else {
        f.kind.as_str()
    };
    let org = f.organization.trim();
    let mut props = Map::new();
    props.insert("kind".into(), json!(kind));
    props.insert("updated".into(), json!(now_rfc3339()));

    if kind == "group" {
        if f.given.trim().is_empty() {
            return Err(AppError::new(2110, "group name is required"));
        }
        props.insert("name".into(), json!({"full": f.given.trim()}));
        let members: Map<String, Value> = f
            .members
            .iter()
            .map(|m| m.trim())
            .filter(|m| !m.is_empty())
            .map(|m| (m.to_owned(), Value::Bool(true)))
            .collect();
        props.insert("members".into(), Value::Object(members));
        return Ok(props);
    }

    let mut comps = Vec::new();
    let mut phonetic = String::new();
    if kind != "org" {
        for (k, v, ph) in [
            ("title", &f.prefix, ""),
            ("given", &f.given, f.phonetic_given.trim()),
            ("given2", &f.middle, ""),
            ("surname", &f.surname, f.phonetic_surname.trim()),
            ("generation", &f.suffix, ""),
        ] {
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            let mut c = json!({"kind": k, "value": v});
            if !ph.is_empty() {
                c["phonetic"] = json!(ph);
                phonetic.push_str(ph);
            }
            comps.push(c);
        }
    }
    if kind == "org" && org.is_empty() {
        return Err(AppError::new(2110, "organization name is required"));
    }
    if kind != "org" && f.given.trim().is_empty() && f.surname.trim().is_empty() && org.is_empty() {
        return Err(AppError::new(2110, "contact needs a name or organization"));
    }
    if comps.is_empty() {
        // 没有个人姓名时把组织名放进 name.full: vCard 的 FN 由它生成, 缺了会被严格的客户端丢弃。
        props.insert("name".into(), json!({"full": org}));
    } else {
        props.insert(
            "name".into(),
            Value::Object(name_prop(f, o, comps, &phonetic)),
        );
    }

    let nickname = f.nickname.trim();
    props.insert(
        "nicknames".into(),
        if nickname.is_empty() {
            Value::Null
        } else {
            json!({"n0": {"name": nickname}})
        },
    );

    let mut emails = ContactOrig::list(o, "emails", "e");
    for (i, e) in items(&f.emails).iter().enumerate() {
        let v = e.value.trim();
        if v.is_empty() {
            continue;
        }
        if !EMAIL_PATTERN.as_ref().is_some_and(|re| re.is_match(v)) {
            tracing::debug!(email = v, "invalid email");
            return Err(AppError::new(2112, "invalid email"));
        }
        let was = ContactOrig::field(o, |c| items(&c.emails), &e.key);
        let (entry, fresh) = emails.entry(&e.key, i);
        let label = e.label.trim();
        put(entry, fresh, v != was.value, "address", json!(v));
        put(
            entry,
            fresh,
            e.context != was.context,
            "contexts",
            context_map(&e.context),
        );
        put(entry, fresh, label != was.label, "label", json!(label));
    }
    props.insert("emails".into(), emails.value());

    let mut phones = ContactOrig::list(o, "phones", "p");
    for (i, p) in items(&f.phones).iter().enumerate() {
        let v = p.value.trim();
        if v.is_empty() {
            continue;
        }
        let was = ContactOrig::field(o, |c| items(&c.phones), &p.key);
        let (entry, fresh) = phones.entry(&p.key, i);
        let label = p.label.trim();
        put(entry, fresh, v != was.value, "number", json!(v));
        put(
            entry,
            fresh,
            p.context != was.context,
            "contexts",
            context_map(&p.context),
        );
        put(
            entry,
            fresh,
            p.feature != was.feature,
            "features",
            context_map(&p.feature),
        );
        put(entry, fresh, label != was.label, "label", json!(label));
    }
    props.insert("phones".into(), phones.value());

    if org.is_empty() {
        props.insert("organizations".into(), Value::Null);
    } else {
        let mut o0 = Map::new();
        o0.insert("name".into(), json!(org));
        let dept = f.department.trim();
        if !dept.is_empty() {
            o0.insert("units".into(), json!([{"name": dept}]));
        }
        props.insert("organizations".into(), json!({"o0": o0}));
    }
    let mut titles = Map::new();
    if !f.job_title.trim().is_empty() {
        titles.insert(
            "t0".into(),
            json!({"name": f.job_title.trim(), "kind": "title"}),
        );
    }
    if !f.role.trim().is_empty() {
        titles.insert("t1".into(), json!({"name": f.role.trim(), "kind": "role"}));
    }
    props.insert("titles".into(), null_if_empty(titles));

    let mut addrs = ContactOrig::list(o, "addresses", "a");
    for (i, ad) in items(&f.addresses).iter().enumerate() {
        let comps: Vec<Value> = [
            ("name", &ad.street),
            ("locality", &ad.locality),
            ("region", &ad.region),
            ("postcode", &ad.postcode),
            ("country", &ad.country),
        ]
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| json!({"kind": k, "value": v.trim()}))
        .collect();
        if comps.is_empty() && ad.full.trim().is_empty() {
            continue;
        }
        let was = ContactOrig::address(o, &ad.key);
        let (entry, fresh) = addrs.entry(&ad.key, i);
        // 分量 (连同 full) 是一个整体: 编辑器把街道类分量合成了一栏, 只有用户改过才按编辑器的写法重写。
        let parts = |a: &ContactAddress| {
            [
                a.street.trim().to_owned(),
                a.locality.trim().to_owned(),
                a.region.trim().to_owned(),
                a.postcode.trim().to_owned(),
                a.country.trim().to_owned(),
            ]
        };
        let moved = parts(ad) != parts(&was) || ad.full.trim() != was.full.trim();
        if fresh || moved {
            for k in ["components", "isOrdered", "defaultSeparator", "full"] {
                entry.remove(k);
            }
            if comps.is_empty() {
                entry.insert("full".into(), json!(ad.full.trim()));
            } else {
                entry.insert("components".into(), Value::Array(comps));
                entry.insert("isOrdered".into(), Value::Bool(true));
                entry.insert("defaultSeparator".into(), json!(", "));
            }
        }
        put(
            entry,
            fresh,
            ad.context != was.context,
            "contexts",
            context_map(&ad.context),
        );
    }
    props.insert("addresses".into(), addrs.value());

    // 网站 (link 且没填服务名) 写回 links, 其余写 onlineServices。
    // 原 key 只在同一属性里沿用: 网站填了服务名就从 links 挪到 onlineServices, 当新条目处理。
    let mut services = ContactOrig::list(o, "onlineServices", "os");
    let mut links = ContactOrig::list(o, "links", "l");
    for (i, sv) in items(&f.online_services).iter().enumerate() {
        let (uri, label, service) = (sv.uri.trim(), sv.label.trim(), sv.service.trim());
        if uri.is_empty() {
            continue;
        }
        if sv.link && service.is_empty() {
            let was = ContactOrig::service(o, &sv.key, true);
            let (entry, fresh) = links.entry(&sv.key, i);
            put(entry, fresh, uri != was.uri, "uri", json!(uri));
            put(entry, fresh, label != was.label, "label", json!(label));
            continue;
        }
        let key = if sv.link { "" } else { sv.key.as_str() };
        let was = ContactOrig::service(o, key, false);
        let (entry, fresh) = services.entry(key, i);
        if fresh || uri != was.uri {
            // 原条目可能只有 user (账号名) 没有 uri; 改过之后统一写进 uri。
            entry.remove("user");
            entry.insert("uri".into(), json!(uri));
        }
        put(
            entry,
            fresh,
            service != was.service,
            "service",
            json!(service),
        );
        put(entry, fresh, label != was.label, "label", json!(label));
    }
    props.insert("onlineServices".into(), services.value());
    props.insert("links".into(), links.value());

    let mut anns = ContactOrig::list(o, "anniversaries", "an");
    for (i, an) in items(&f.anniversaries).iter().enumerate() {
        let text = an.date.trim();
        let Some(m) = DATE_PATTERN.as_ref().and_then(|re| re.captures(text)) else {
            if !text.is_empty() {
                tracing::debug!(date = %an.date, "invalid anniversary date");
                return Err(AppError::new(2113, "invalid date"));
            }
            continue;
        };
        let group = |n: usize| m.get(n).map_or("", |g| g.as_str());
        let mut date = Map::new();
        date.insert("@type".into(), json!("PartialDate"));
        date.insert("month".into(), json!(atoi(group(2))));
        date.insert("day".into(), json!(atoi(group(3))));
        if group(1) != "-" {
            date.insert("year".into(), json!(atoi(group(1))));
        }
        let kind = if an.kind.is_empty() {
            "birth"
        } else {
            an.kind.as_str()
        };
        let was = ContactOrig::date(o, &an.key);
        let (entry, fresh) = anns.entry(&an.key, i);
        put(entry, fresh, kind != was.kind, "kind", json!(kind));
        // 日期没改时保留原写法 (可能带 calendarScale, 或是 Timestamp)。
        put(entry, fresh, text != was.date, "date", Value::Object(date));
    }
    props.insert("anniversaries".into(), anns.value());

    let mut info = ContactOrig::list(o, "personalInfo", "pi");
    for (i, p) in items(&f.personal_info).iter().enumerate() {
        let v = p.value.trim();
        if v.is_empty() {
            continue;
        }
        let was = ContactOrig::info(o, &p.key);
        let (entry, fresh) = info.entry(&p.key, i);
        put(entry, fresh, p.kind != was.kind, "kind", json!(p.kind));
        put(entry, fresh, v != was.value, "value", json!(v));
        put(entry, fresh, p.level != was.level, "level", json!(p.level));
    }
    props.insert("personalInfo".into(), info.value());

    props.insert("relatedTo".into(), related_prop(f, o));

    let mut langs = ContactOrig::list(o, "preferredLanguages", "lang");
    for (i, l) in items(&f.languages).iter().enumerate() {
        let v = l.language.trim();
        if v.is_empty() {
            continue;
        }
        let was = ContactOrig::language(o, &l.key);
        let (entry, fresh) = langs.entry(&l.key, i);
        put(entry, fresh, v != was.language, "language", json!(v));
    }
    props.insert("preferredLanguages".into(), langs.value());

    let keywords: Map<String, Value> = items(&f.keywords)
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(|k| (k.to_owned(), Value::Bool(true)))
        .collect();
    props.insert("keywords".into(), null_if_empty(keywords));

    let notes = f.notes.trim();
    props.insert(
        "notes".into(),
        if notes.is_empty() {
            Value::Null
        } else {
            json!({"n0": {"note": notes}})
        },
    );

    if f.id.is_empty() && !f.photo.is_empty() {
        props.insert("media".into(), json!({"photo": photo_media(&f.photo)}));
    }
    Ok(props)
}

/// 去掉编辑器里没改过的属性, 让服务器上的原值 (含编辑器不认识的部分) 原样保留。
/// 判断方式: 把原卡片与修改后的表单各自按整体重写生成一遍, 结果相同就说明用户没动这个属性。
pub(super) fn drop_unchanged(
    props: &mut Map<String, Value>,
    f: &ContactForm,
    o: Option<&ContactOrig>,
) {
    let Some(o) = o else {
        return;
    };
    let (Ok(before), Ok(after)) = (contact_props(&o.form, None), contact_props(f, None)) else {
        return;
    };
    let json_of = |m: &Map<String, Value>, k: &str| {
        serde_json::to_string(m.get(k).unwrap_or(&Value::Null)).unwrap_or_default()
    };
    props.retain(|k, _| {
        if k == "updated" {
            return true;
        }
        let a = json_of(&after, k);
        a.is_empty() || a != json_of(&before, k)
    });
}

/// 写进 name.full 的全名: 自己起的显示名原样写; 没有时按 名 中间名 姓 组合 (vCard 的 FN 由它生成,
/// 别的客户端多半直接显示它), 中文姓名姓在前且不加空格。
fn full_name(f: &ContactForm) -> String {
    let custom = f.full_name.trim();
    if !custom.is_empty() {
        return custom.to_owned();
    }
    NameParts {
        prefix: f.prefix.trim().to_owned(),
        given: f.given.trim().to_owned(),
        middle: f.middle.trim().to_owned(),
        surname: f.surname.trim().to_owned(),
        suffix: f.suffix.trim().to_owned(),
    }
    .compose(false)
}

/// 个人姓名的 name 属性。以原卡片的 name 为底, 换掉组件与全名: 读音的书写系统 (phoneticSystem /
/// phoneticScript) 保留; 名或姓改了时去掉 sortAs, 免得别的客户端按旧名字排序。
fn name_prop(
    f: &ContactForm,
    o: Option<&ContactOrig>,
    comps: Vec<Value>,
    phonetic: &str,
) -> Map<String, Value> {
    let mut name = o.map(|o| o.name.clone()).unwrap_or_default();
    for k in ["components", "isOrdered", "defaultSeparator", "full"] {
        name.remove(k);
    }
    if let Some(o) = o
        && (o.form.given.trim() != f.given.trim() || o.form.surname.trim() != f.surname.trim())
    {
        name.remove("sortAs");
    }
    if phonetic.is_empty() {
        name.remove("phoneticScript");
        name.remove("phoneticSystem");
    } else if !name.contains_key("phoneticScript") && !name.contains_key("phoneticSystem") {
        // RFC 9553: 组件带 phonetic 时 phoneticSystem 与 phoneticScript 至少要有一个。
        name.insert("phoneticScript".into(), json!(phonetic_script(phonetic)));
    }
    name.insert("components".into(), Value::Array(comps));
    name.insert("isOrdered".into(), Value::Bool(true));
    name.insert("full".into(), json!(full_name(f)));
    name
}

/// 读音所用文字的 ISO 15924 代码: 假名 Hrkt、韩文 Hang、西里尔 Cyrl, 其余 (拼音、拉丁转写) Latn。
fn phonetic_script(s: &str) -> &'static str {
    let any = |lo: u32, hi: u32| s.chars().any(|c| (lo..=hi).contains(&u32::from(c)));
    if any(0x3040, 0x30FF) || any(0x31F0, 0x31FF) || any(0xFF66, 0xFF9F) {
        "Hrkt"
    } else if any(0xAC00, 0xD7AF) || any(0x1100, 0x11FF) || any(0x3130, 0x318F) {
        "Hang"
    } else if any(0x0400, 0x04FF) {
        "Cyrl"
    } else {
        "Latn"
    }
}

/// relatedTo: 键是对方的 uid 或名字。键没变时以原条目为底 (保留编辑器只显示一个的其它关系种类),
/// 只有关系种类改了才重写 relation。
fn related_prop(f: &ContactForm, o: Option<&ContactOrig>) -> Value {
    let orig = o.and_then(|o| o.entries.get("relatedTo"));
    let mut out = Map::new();
    for r in items(&f.related) {
        let target = r.value.trim();
        if target.is_empty() || out.contains_key(target) {
            continue;
        }
        let kept = (r.key == target)
            .then(|| orig.and_then(|m| m.get(target)))
            .flatten();
        let was = o
            .and_then(|o| items(&o.form.related).iter().find(|v| v.key == target))
            .map(|v| v.relation.as_str());
        let mut entry = kept.cloned().unwrap_or_default();
        if kept.is_none() || was != Some(r.relation.as_str()) {
            if r.relation.trim().is_empty() {
                entry.remove("relation");
            } else {
                let kinds = Map::from_iter([(r.relation.trim().to_owned(), Value::Bool(true))]);
                entry.insert("relation".into(), Value::Object(kinds));
            }
        }
        out.insert(target.to_owned(), Value::Object(entry));
    }
    null_if_empty(out)
}

/// 照片的 media 条目, 媒体类型取自 data URI。
pub(super) fn photo_media(data_uri: &str) -> Value {
    let media_type = data_uri
        .strip_prefix("data:")
        .and_then(|rest| rest.find(';').filter(|i| *i > 0).map(|i| &rest[..i]))
        .unwrap_or("image/jpeg");
    json!({"kind": "photo", "uri": data_uri, "mediaType": media_type})
}

/// 替换照片, 保留其它媒体 (logo、声音等)。photo 为空表示删除照片。
pub(super) fn merge_photo(raw: &str, photo: &str) -> Value {
    let top: Map<String, Value> = serde_json::from_str(raw).unwrap_or_default();
    let media = top
        .get("media")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Map::new();
    let mut key = "photo".to_owned();
    for (k, m) in media {
        if m.get("kind").and_then(Value::as_str) == Some("photo") {
            key = k;
            continue;
        }
        out.insert(k, m);
    }
    if !photo.is_empty() {
        out.insert(key, photo_media(photo));
    }
    null_if_empty(out)
}

fn atoi(s: &str) -> i64 {
    s.bytes()
        .fold(0, |n, d| n * 10 + i64::from(d.wrapping_sub(b'0')))
}

fn now_rfc3339() -> String {
    Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::{super::contacts_form::ContactRelation, *};

    /// 带编辑器不管的属性: pref、多个 context / feature、links 的 kind 与 mediaType、
    /// 地址的 countryCode 与细分分量、第二个组织。
    const CONTACT_RAW_WITH_EXTRAS: &str = r#"{"id":"c1","uid":"u1","kind":"individual",
	"name":{"components":[{"kind":"given","value":"Jana"},{"kind":"surname","value":"Nováková"}],"isOrdered":true},
	"organizations":{"o1":{"name":"ACME"},"o2":{"name":"Second Org"}},
	"emails":{"e0":{"address":"jana@example.cz","contexts":{"work":true,"x-cell":true},"pref":1,"label":"main"},
		"k2":{"address":"home@example.cz","contexts":{"private":true}}},
	"phones":{"p9":{"number":"+420 1","features":{"mobile":true,"text":true},"pref":2}},
	"addresses":{"a1":{"components":[{"kind":"name","value":"Main"},{"kind":"number","value":"1"},{"kind":"locality","value":"Praha"}],
		"countryCode":"CZ","isOrdered":true,"contexts":{"work":true}}},
	"links":{"w1":{"uri":"https://example.cz","kind":"contact","mediaType":"text/html"}},
	"anniversaries":{"b1":{"kind":"birth","date":{"@type":"PartialDate","month":3,"day":21,"calendarScale":"gregorian"}}}}"#;

    fn patch_for(edit: impl FnOnce(&mut ContactForm)) -> Map<String, Value> {
        let o = ContactOrig::new(CONTACT_RAW_WITH_EXTRAS).expect("original not parsed");
        let mut f = contact_form_from(CONTACT_RAW_WITH_EXTRAS);
        edit(&mut f);
        let mut props = contact_props(&f, Some(&o)).unwrap();
        drop_unchanged(&mut props, &f, Some(&o));
        props
    }

    fn entries_of(v: &Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    /// 没改就保存: 只发时间戳。
    #[test]
    fn test_contact_patch_unchanged() {
        let props = patch_for(|_| {});
        assert_eq!(props.len(), 1, "{props:?}");
        assert!(props.contains_key("updated"));
    }

    /// 改一个条目: 保留它的 key 与编辑器不管的属性, 其它条目不动, 新条目的 key 不冲突。
    #[test]
    fn test_contact_patch_keeps_keys_and_extras() {
        let props = patch_for(|f| {
            f.emails.as_mut().unwrap()[0].label = "work mail".into();
            f.emails.as_mut().unwrap().push(ContactField {
                value: "new@example.cz".into(),
                ..ContactField::default()
            });
            f.online_services.as_mut().unwrap()[0].uri = "https://example.cz/jana".into();
            f.addresses.as_mut().unwrap()[0].context = "private".into();
        });
        for k in ["name", "organizations", "phones", "anniversaries"] {
            assert!(
                !props.contains_key(k),
                "untouched {k} was sent: {:?}",
                props.get(k)
            );
        }

        let emails = entries_of(&props["emails"]);
        assert_eq!(emails.len(), 3, "{emails:?}");
        let e0 = &emails["e0"];
        assert_eq!(e0["label"], json!("work mail"));
        assert_eq!(e0["pref"], json!(1));
        assert_eq!(e0["contexts"]["x-cell"], json!(true));
        assert_eq!(emails["k2"]["address"], json!("home@example.cz"));
        for (k, e) in &emails {
            if e["address"] == json!("new@example.cz") {
                assert!(k != "e0" && k != "k2", "new email overwrote {k}");
            }
        }

        let links = entries_of(&props["links"]);
        let w = &links["w1"];
        assert_eq!(links.len(), 1);
        assert_eq!(w["uri"], json!("https://example.cz/jana"));
        assert_eq!(w["kind"], json!("contact"));
        assert_eq!(w["mediaType"], json!("text/html"));

        let addr = &entries_of(&props["addresses"])["a1"];
        assert_eq!(addr["countryCode"], json!("CZ"));
        assert_eq!(addr["components"].as_array().unwrap().len(), 3);
        assert_eq!(addr["contexts"]["private"], json!(true));
    }

    /// 改过的字段按编辑器的写法重写, 删掉的条目随之消失。
    #[test]
    fn test_contact_patch_rewrites_edited_fields() {
        let props = patch_for(|f| {
            f.addresses.as_mut().unwrap()[0].street = "Nová 5".into();
            f.phones = None;
            f.anniversaries.as_mut().unwrap()[0].date = "1990-03-21".into();
        });
        assert_eq!(
            props.get("phones"),
            Some(&Value::Null),
            "phones should be cleared"
        );
        let addr = &entries_of(&props["addresses"])["a1"];
        let comps = addr["components"].as_array().unwrap();
        assert_eq!(comps.len(), 2);
        assert_eq!(comps[0]["value"], json!("Nová 5"));
        assert_eq!(addr["countryCode"], json!("CZ"));
        let date = &entries_of(&props["anniversaries"])["b1"]["date"];
        assert_eq!(date["year"], json!(1990));
    }

    /// 对应 Go TestContactLinksRoundTrip 的写入部分: 填了服务名的网站写进 onlineServices,
    /// 不会出现没有名字或叫「网站」的服务。
    #[test]
    fn test_contact_links_round_trip() {
        let raw = r#"{"id":"c1","uid":"u1","kind":"individual","name":{"full":"Jana"},
            "links":{"k1":{"uri":"https://example.cz"}},
            "onlineServices":{"s1":{"service":"网站","uri":"https://old.example.cz"},"s2":{"service":"Mastodon","uri":"@jana@example.social"}}}"#;
        let mut f = contact_form_from(raw);
        f.given = "Jana".into();
        f.online_services
            .get_or_insert_with(Vec::new)
            .push(ContactService {
                service: "Blog".into(),
                uri: "https://blog.example.cz".into(),
                link: true,
                ..ContactService::default()
            });
        let props = contact_props(&f, None).unwrap();
        let links = entries_of(&props["links"]);
        let services = entries_of(&props["onlineServices"]);
        assert_eq!((links.len(), services.len()), (2, 2), "{props:?}");
        for s in services.values() {
            let name = s["service"].as_str().unwrap_or_default();
            assert!(!name.is_empty() && name != "网站", "{s}");
        }
    }

    /// Exchange 导入的 "姓 名" 全名: 没改姓名就不发 name; 起了显示名、填了读音时写进 name,
    /// 原 name 里编辑器不管的部分 (phoneticSystem) 保留, 改了名或姓时去掉 sortAs。
    #[test]
    fn test_contact_patch_display_name_and_phonetic() {
        const RAW: &str = r#"{"id":"c1","uid":"u1","kind":"individual",
            "name":{"full":"Hernady Michaela","sortAs":{"surname":"Hernady"},"phoneticSystem":"ipa",
                "components":[{"kind":"given","value":"Michaela"},{"kind":"surname","value":"Hernady"}]},
            "relatedTo":{"Jan":{"relation":{"friend":true,"x-boss":true},"note":"keep"}},
            "preferredLanguages":{"l1":{"language":"cs","pref":1}}}"#;
        let o = ContactOrig::new(RAW).unwrap();
        let patch = |edit: &dyn Fn(&mut ContactForm)| {
            let mut f = contact_form_from(RAW);
            edit(&mut f);
            let mut props = contact_props(&f, Some(&o)).unwrap();
            drop_unchanged(&mut props, &f, Some(&o));
            props
        };

        let props = patch(&|f| {
            f.phones = Some(vec![ContactField {
                value: "+420 1".into(),
                ..ContactField::default()
            }])
        });
        assert!(!props.contains_key("name"), "{props:?}");
        assert!(!props.contains_key("relatedTo"), "{props:?}");
        assert!(!props.contains_key("preferredLanguages"), "{props:?}");

        let props = patch(&|f| f.full_name = "Míša Hernady".into());
        assert_eq!(props["name"]["full"], json!("Míša Hernady"));
        assert_eq!(props["name"]["sortAs"]["surname"], json!("Hernady"));
        assert!(
            props["name"].get("phoneticSystem").is_none(),
            "no phonetic left"
        );

        let props = patch(&|f| {
            f.phonetic_given = "ミカエラ".into();
            f.given = "Míša".into();
        });
        let name = &props["name"];
        assert_eq!(name["full"], json!("Míša Hernady"));
        assert_eq!(name["components"][0]["phonetic"], json!("ミカエラ"));
        assert_eq!(name["phoneticSystem"], json!("ipa"));
        assert!(name.get("phoneticScript").is_none());
        assert!(name.get("sortAs").is_none());

        let props = patch(&|f| {
            let r = f.related.as_mut().unwrap();
            r.push(ContactRelation {
                value: "urn:uuid:u9".into(),
                relation: "spouse".into(),
                ..ContactRelation::default()
            });
            f.languages.as_mut().unwrap().push(ContactLanguage {
                language: "en".into(),
                ..ContactLanguage::default()
            });
        });
        let related = entries_of(&props["relatedTo"]);
        assert_eq!(related["Jan"]["relation"]["x-boss"], json!(true));
        assert_eq!(related["Jan"]["note"], json!("keep"));
        assert_eq!(
            related["urn:uuid:u9"],
            json!({"relation": {"spouse": true}})
        );
        let langs = entries_of(&props["preferredLanguages"]);
        assert_eq!(langs["l1"], json!({"language": "cs", "pref": 1}));
        assert_eq!(langs.len(), 2);

        let props = patch(&|f| f.related.as_mut().unwrap()[0].relation = "colleague".into());
        assert_eq!(
            entries_of(&props["relatedTo"])["Jan"],
            json!({"relation": {"colleague": true}, "note": "keep"})
        );
    }

    #[test]
    fn phonetic_scripts() {
        let f = ContactForm {
            given: "三".into(),
            surname: "张".into(),
            phonetic_given: "sān".into(),
            phonetic_surname: "zhāng".into(),
            ..ContactForm::default()
        };
        let props = contact_props(&f, None).unwrap();
        assert_eq!(props["name"]["phoneticScript"], json!("Latn"));
        assert_eq!(props["name"]["components"][1]["phonetic"], json!("zhāng"));
        assert_eq!(phonetic_script("みかえら"), "Hrkt");
        assert_eq!(phonetic_script("미카엘라"), "Hang");
        assert_eq!(phonetic_script("Микаэла"), "Cyrl");
    }

    #[test]
    fn validation_and_names() {
        let mut f = ContactForm {
            surname: "张".into(),
            given: "三".into(),
            ..ContactForm::default()
        };
        let props = contact_props(&f, None).unwrap();
        assert_eq!(props["name"]["full"], json!("张三"));
        assert_eq!(props["kind"], json!("individual"));
        f.surname = "Novák".into();
        f.given = "Jan".into();
        assert_eq!(
            contact_props(&f, None).unwrap()["name"]["full"],
            json!("Jan Novák")
        );

        f.emails = Some(vec![ContactField {
            value: "not an address".into(),
            ..ContactField::default()
        }]);
        assert_eq!(contact_props(&f, None).unwrap_err().code, 2112);
        f.emails = None;
        f.anniversaries = Some(vec![ContactDate {
            date: "21.3.".into(),
            ..ContactDate::default()
        }]);
        assert_eq!(contact_props(&f, None).unwrap_err().code, 2113);

        let empty = ContactForm::default();
        assert_eq!(contact_props(&empty, None).unwrap_err().code, 2110);
        let org = ContactForm {
            kind: "org".into(),
            organization: "ACME".into(),
            ..ContactForm::default()
        };
        assert_eq!(
            contact_props(&org, None).unwrap()["name"],
            json!({"full": "ACME"})
        );
        let group = ContactForm {
            kind: "group".into(),
            given: "Team".into(),
            members: vec!["u1".into(), " ".into()],
            ..ContactForm::default()
        };
        let props = contact_props(&group, None).unwrap();
        assert_eq!(props["members"], json!({"u1": true}));
        assert_eq!(props.len(), 4);
    }

    #[test]
    fn photo_merging() {
        assert_eq!(
            photo_media("data:image/png;base64,AA")["mediaType"],
            json!("image/png")
        );
        assert_eq!(photo_media("x")["mediaType"], json!("image/jpeg"));
        let raw =
            r#"{"media":{"p":{"kind":"photo","uri":"data:a"},"l":{"kind":"logo","uri":"x"}}}"#;
        let merged = merge_photo(raw, "data:image/png;base64,BB");
        assert_eq!(merged["p"]["uri"], json!("data:image/png;base64,BB"));
        assert_eq!(merged["l"]["kind"], json!("logo"));
        assert_eq!(
            merge_photo(r#"{"media":{"p":{"kind":"photo"}}}"#, ""),
            Value::Null
        );
    }
}
