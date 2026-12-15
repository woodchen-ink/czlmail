//! 邮件模板的跨设备同步文件与合并规则。
//!
//! 模板存成个人账号网盘里的 `CZL Mail/email-templates.json`, 格式沿用 Bulwark 的导出格式
//! (`type = webmail-templates`), 两边的导出文件可以直接互相导入。在此基础上多一个
//! `deletedAt` 字段表示墓碑, Bulwark 导入时会忽略它。
//!
//! 合并规则是逐条 "最后修改者胜": 比较 `updatedAt` (墓碑取删除时间)。两台设备同时改同一个
//! 模板时后改的覆盖先改的, 对模板这种低频编辑的数据足够。
//!
//! 读写网盘与调度不在这里, 由上层负责; 这里只有文件格式与纯函数的合并。

use std::collections::{BTreeMap, HashSet};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::{template::Template, template::null_default, template_sync::SyncedTemplate};

pub const TEMPLATE_FILE_NAME: &str = "email-templates.json";
pub const TEMPLATE_FILE_TYPE: &str = "webmail-templates";
/// 墓碑保留 90 天, 足够让长期离线的设备也收到删除。
pub const TOMBSTONE_TTL: SignedDuration = SignedDuration::from_hours(90 * 24);
/// 本机给无名模板补的名字 (按界面语言翻译), 只在本机显示, 不写进同步文件。
pub const UNTITLED_TEMPLATE: &str = "(未命名模板)";

/// 界面语言词典里与模板同步有关的能力 (词典本身由 i18n 模块提供)。
pub trait Translations {
    /// `text` 是否是中文原文 `source` 在任一界面语言里的译文。
    fn is_translation_of(&self, source: &str, text: &str) -> bool;
}

/// 同步文件的整体。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TemplateFile {
    #[serde(deserialize_with = "null_default")]
    pub version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub exported_at: String,
    #[serde(deserialize_with = "null_default")]
    pub templates: Vec<TemplateEntry>,
}

/// 同步文件里的一条模板。字段名照 Bulwark (`isHTML` 是大写)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TemplateEntry {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub subject: String,
    #[serde(deserialize_with = "null_default")]
    pub body: String,
    #[serde(rename = "isHTML", deserialize_with = "null_default")]
    pub is_html: bool,
    #[serde(deserialize_with = "null_default")]
    pub category: String,
    #[serde(deserialize_with = "null_default")]
    pub is_favorite: bool,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub default_to: Vec<String>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub default_cc: Vec<String>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub default_bcc: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub created_at: String,
    #[serde(deserialize_with = "null_default")]
    pub updated_at: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub deleted_at: String,
}

/// 解析同步文件或导出文件; 不是模板文件 (解不开或 `type` 不对) 时返回 `None`。
pub fn parse_template_file(data: &[u8]) -> Option<Vec<TemplateEntry>> {
    let file: TemplateFile = serde_json::from_slice(data).ok()?;
    (file.kind == TEMPLATE_FILE_TYPE).then_some(file.templates)
}

/// 生成要写回网盘的文件内容 (两格缩进)。
pub fn encode_template_file(
    templates: Vec<TemplateEntry>,
    now: Timestamp,
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&TemplateFile {
        version: 1,
        kind: TEMPLATE_FILE_TYPE.to_owned(),
        exported_at: iso_time(now.as_second()),
        templates,
    })
}

/// 合并的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateMerge {
    /// 合并后应写进同步文件的全部条目。
    pub merged: Vec<TemplateEntry>,
    /// 需要写回本机的条目。
    pub local_changes: Vec<SyncedTemplate>,
    /// 远端文件是否需要更新。
    pub remote_changed: bool,
}

/// 合并本地与远端。
pub fn merge_templates(
    local: Vec<SyncedTemplate>,
    remote: Vec<TemplateEntry>,
    now: Timestamp,
    names: &impl Translations,
) -> TemplateMerge {
    let mut by_id: BTreeMap<String, SyncedTemplate> = local
        .into_iter()
        .map(|t| (t.template.id.clone(), t))
        .collect();
    let mut seen_remote = HashSet::new();
    let mut local_changes = Vec::new();
    let mut remote_changed = false;
    let cutoff = (now - TOMBSTONE_TTL).as_second();
    let expired = |t: &SyncedTemplate| t.deleted_at > 0 && t.deleted_at < cutoff;

    for r in remote {
        seen_remote.insert(r.id.clone());
        let mut rt = entry_to_template(r);
        let lt = by_id.get(&rt.template.id);
        let local_stamp = lt.map(stamp);
        if local_stamp.is_none_or(|ls| stamp(&rt) > ls) {
            rt.template.remote_rev = lt
                .map(|l| l.template.remote_rev.clone())
                .unwrap_or_default();
            local_changes.push(rt.clone());
            by_id.insert(rt.template.id.clone(), rt);
        } else if local_stamp.is_some_and(|ls| ls > stamp(&rt)) {
            remote_changed = true;
        }
    }
    // 远端没有的本机条目要传上去, 过期的墓碑除外 (它不会写进文件, 每轮都算 "要上传" 就会一直写)。
    if by_id
        .iter()
        .any(|(id, t)| !seen_remote.contains(id) && !expired(t))
    {
        remote_changed = true;
    }

    let mut merged = Vec::new();
    for (id, t) in by_id {
        if expired(&t) {
            if seen_remote.contains(&id) {
                remote_changed = true;
            }
            continue;
        }
        merged.push(template_to_entry(t, names));
    }
    TemplateMerge {
        merged,
        local_changes,
        remote_changed,
    }
}

fn stamp(t: &SyncedTemplate) -> i64 {
    t.template.updated_at.max(t.deleted_at)
}

fn entry_to_template(e: TemplateEntry) -> SyncedTemplate {
    SyncedTemplate {
        template: Template {
            id: e.id,
            name: e.name,
            category: e.category,
            subject: e.subject,
            body: e.body,
            is_html: e.is_html,
            is_favorite: e.is_favorite,
            default_to: e.default_to,
            default_cc: e.default_cc,
            default_bcc: e.default_bcc,
            created_at: parse_iso(&e.created_at),
            updated_at: parse_iso(&e.updated_at),
            ..Template::default()
        },
        deleted_at: parse_iso(&e.deleted_at),
    }
}

/// 名字是不是某种语言的补名, 换过界面语言后旧语言的补名也能认出来。
fn is_untitled_placeholder(name: &str, names: &impl Translations) -> bool {
    name == UNTITLED_TEMPLATE || names.is_translation_of(UNTITLED_TEMPLATE, name)
}

fn template_to_entry(st: SyncedTemplate, names: &impl Translations) -> TemplateEntry {
    let t = st.template;
    let name = if is_untitled_placeholder(&t.name, names) {
        String::new()
    } else {
        t.name
    };
    TemplateEntry {
        id: t.id,
        name,
        subject: t.subject,
        body: t.body,
        is_html: t.is_html,
        category: t.category,
        is_favorite: t.is_favorite,
        default_to: t.default_to,
        default_cc: t.default_cc,
        default_bcc: t.default_bcc,
        created_at: iso_time(t.created_at),
        updated_at: iso_time(t.updated_at),
        deleted_at: if st.deleted_at > 0 {
            iso_time(st.deleted_at)
        } else {
            String::new()
        },
    }
}

/// RFC 3339 时间 (可带小数秒) 转 Unix 秒; 空串或解不开为 0。
fn parse_iso(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    s.parse::<Timestamp>().map_or(0, |t| t.as_second())
}

/// Unix 秒转 UTC 的 RFC 3339 (不带小数秒)。
fn iso_time(unix: i64) -> String {
    Timestamp::from_second(unix)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use jiff::{SignedDuration, Timestamp};

    use super::{
        TOMBSTONE_TTL, TemplateEntry, Translations, UNTITLED_TEMPLATE, encode_template_file,
        entry_to_template, merge_templates, parse_template_file, template_to_entry,
    };
    use crate::store::{SyncedTemplate, Template};

    /// 界面语言词典里 "(未命名模板)" 的译文 (取自 `frontend/lib/i18n/*.json`)。
    struct Catalog;

    impl Translations for Catalog {
        fn is_translation_of(&self, source: &str, text: &str) -> bool {
            source == UNTITLED_TEMPLATE
                && [
                    "(Untitled template)",
                    "(Šablona bez názvu)",
                    "(Шаблон без названия)",
                ]
                .contains(&text)
        }
    }

    fn template(id: &str, name: &str, updated_at: i64, deleted_at: i64) -> SyncedTemplate {
        SyncedTemplate {
            template: Template {
                id: id.to_owned(),
                name: name.to_owned(),
                updated_at,
                ..Template::default()
            },
            deleted_at,
        }
    }

    fn entry(id: &str, name: &str, updated_at: String) -> TemplateEntry {
        TemplateEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            updated_at,
            ..TemplateEntry::default()
        }
    }

    fn sept_17() -> Timestamp {
        "2026-09-17T00:00:00Z".parse().unwrap()
    }

    #[test]
    fn merge_templates_last_writer_wins() {
        let now = sept_17();
        let hours = |h: i64| now + SignedDuration::from_hours(h);
        let iso = |h: i64| hours(h).to_string();
        let local = vec![
            template("a", "本地较新", hours(-1).as_second(), 0),
            template("b", "本地较旧", hours(-3).as_second(), 0),
            template("c", "只在本地", now.as_second(), 0),
            template(
                "d",
                "本地已删",
                hours(-1).as_second(),
                hours(-1).as_second(),
            ),
        ];
        let remote = vec![
            entry("a", "远端较旧", iso(-2)),
            entry("b", "远端较新", iso(-2)),
            entry("d", "远端未删", iso(-2)),
            entry("e", "只在远端", iso(-5)),
        ];

        let result = merge_templates(local, remote, now, &Catalog);
        assert!(
            result.remote_changed,
            "remote should be updated (a newer locally, c missing, d deleted)"
        );
        let mut names = HashMap::new();
        for e in &result.merged {
            names.insert(e.id.as_str(), e.name.as_str());
            if e.id == "d" {
                assert!(!e.deleted_at.is_empty(), "tombstone for d must propagate");
            }
        }
        for (id, n) in [
            ("a", "本地较新"),
            ("b", "远端较新"),
            ("c", "只在本地"),
            ("d", "本地已删"),
            ("e", "只在远端"),
        ] {
            assert_eq!(names.get(id).copied(), Some(n), "merged[{id}]");
        }
        let changed: HashSet<&str> = result
            .local_changes
            .iter()
            .map(|c| c.template.id.as_str())
            .collect();
        assert_eq!(changed, HashSet::from(["b", "e"]), "local changes");

        // 合并结果再作为远端合并一次, 应当稳定, 不再触发上传。
        let after: Vec<SyncedTemplate> = result
            .merged
            .iter()
            .cloned()
            .map(entry_to_template)
            .collect();
        let again = merge_templates(after, result.merged, now, &Catalog);
        assert!(
            !again.remote_changed && again.local_changes.is_empty(),
            "merge not idempotent: remoteChanged={} changes={}",
            again.remote_changed,
            again.local_changes.len()
        );
    }

    // 本机给无名模板补的名字 (任一界面语言) 不写回同步文件; 真名照写。
    #[test]
    fn untitled_placeholder_not_uploaded() {
        for (name, want) in [
            (UNTITLED_TEMPLATE, ""),
            ("(Untitled template)", ""),
            ("(Šablona bez názvu)", ""),
            ("Weekly report", "Weekly report"),
        ] {
            let got = template_to_entry(template("x", name, 0, 0), &Catalog).name;
            assert_eq!(got, want, "{name:?}");
        }
    }

    // 过期的墓碑不写进文件, 也不能每轮都算作 "要上传": 否则每次写网盘都触发下一轮同步, 一直写下去。
    #[test]
    fn merge_templates_expired_tombstone_is_quiet() {
        let now = sept_17();
        let old = (now - TOMBSTONE_TTL - SignedDuration::from_hours(1)).as_second();
        let result = merge_templates(
            vec![template("gone", "", old, old)],
            Vec::new(),
            now,
            &Catalog,
        );
        assert!(
            !result.remote_changed && result.local_changes.is_empty() && result.merged.is_empty(),
            "{result:?}"
        );
    }

    #[test]
    fn file_format_matches_bulwark() {
        let now = sept_17();
        let entry = template_to_entry(
            SyncedTemplate {
                template: Template {
                    id: "t".to_owned(),
                    name: "N".to_owned(),
                    is_html: true,
                    created_at: 0,
                    updated_at: now.as_second(),
                    ..Template::default()
                },
                deleted_at: 0,
            },
            &Catalog,
        );
        assert_eq!(entry.updated_at, "2026-09-17T00:00:00Z");
        assert_eq!(entry.created_at, "1970-01-01T00:00:00Z");

        let data = encode_template_file(vec![entry], now).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(json["type"], "webmail-templates");
        assert_eq!(json["version"], 1);
        assert_eq!(json["exportedAt"], "2026-09-17T00:00:00Z");
        let t = &json["templates"][0];
        assert_eq!(t["isHTML"], true);
        // omitempty: 空收件人与未删除不写。
        assert!(t.get("defaultTo").is_none() && t.get("deletedAt").is_none());

        let parsed = parse_template_file(&data).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "t");
        assert!(parse_template_file(br#"{"type":"other","templates":[]}"#).is_none());
        assert!(parse_template_file(b"not json").is_none());
        // Bulwark 导出的文件: 带小数秒与时区, 收件人为 null。
        let bulwark = br#"{"version":1,"type":"webmail-templates","templates":[
            {"id":"b","name":"B","updatedAt":"2026-09-17T08:00:00.123+08:00","defaultTo":null}]}"#;
        let parsed = parse_template_file(bulwark).unwrap();
        assert_eq!(
            entry_to_template(parsed[0].clone()).template.updated_at,
            now.as_second()
        );
    }
}
