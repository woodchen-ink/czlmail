//! 日记与日历里的笔记 (Go `api_notes_journal.go`)。
//!
//! 日记的位置与文件名用 Obsidian 的日期写法 (YYYY MM DD dddd…), 设置随 AI/MCP 设置一起经网盘同步
//! (`ai-settings.json`), 换设备不用重配。默认目录按界面语言命名, 但库里已有某种语言的默认目录时沿用它。

use std::collections::HashMap;

use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};

use super::{App, LocalMethod, args::reply, notes_api::string_arg};
use crate::{
    AppResult, gostrings,
    notes::{self, Entry, NoteError},
};

const SETTING_JOURNAL_FOLDER: &str = "notesJournalFolder";
const SETTING_JOURNAL_NAME: &str = "notesJournalName";
const SETTING_JOURNAL_TEMPLATE: &str = "notesJournalTemplate";

/// 日记的位置与模板。`folder` / `name` 用 Obsidian 的日期写法。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct JournalConfig {
    #[serde(deserialize_with = "crate::gojson::null_default")]
    folder: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    name: String,
    /// 笔记库内的模板笔记路径, 空则用内置模板。
    #[serde(deserialize_with = "crate::gojson::null_default")]
    template: String,
}

/// 日记文件名的默认写法, 各语言相同 (星期按语言展开)。
const DEFAULT_JOURNAL_NAME: &str = "YYYY-MM-DD-dddd";
/// 早期不分语言的默认目录。库里已有「日记」目录时继续沿用, 旧日记不会从日历里消失。
const LEGACY_JOURNAL_FOLDER: &str = "日记/YYYY/MM";
/// 「放在笔记根目录」的存法。空字符串表示未设置、取默认目录, 与旧版一致,
/// 旧版本存下的空值和新旧版本设备之间同步的值含义不变。
const JOURNAL_ROOT_FOLDER: &str = "/";
/// 其他语言目录名的查找顺序。
const JOURNAL_FOLDER_ORDER: [&str; 4] = ["zh", "en", "cs", "ru"];
/// 每天列出的笔记数上限, 悬浮列表不必列全。
const MAX_NOTES_PER_DAY: usize = 12;

/// 默认日记目录名, 按界面语言选, 未列出的语言用英文。
fn journal_folder_name(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "zh" => "日记",
        "en" => "Journal",
        "cs" => "Deník",
        "ru" => "Дневник",
        _ => return None,
    })
}

/// 内置模板, 按界面语言选, 未列出的语言用英文。
fn journal_template(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "zh" => {
            "## 今日主题\n\n- \n\n## 今日待办事项\n\n- [ ] \n\n## 情绪/身体状态\n\n- \n\n## 笔记/灵感\n\n- \n\n## 今日总结\n\n- \n"
        }
        "en" => {
            "## Highlights\n\n- \n\n## To do\n\n- [ ] \n\n## Mood & health\n\n- \n\n## Notes & ideas\n\n- \n\n## Summary\n\n- \n"
        }
        "cs" => {
            "## Hlavní téma dne\n\n- \n\n## Úkoly\n\n- [ ] \n\n## Nálada a zdraví\n\n- \n\n## Poznámky a nápady\n\n- \n\n## Shrnutí dne\n\n- \n"
        }
        "ru" => {
            "## Главное за день\n\n- \n\n## Задачи\n\n- [ ] \n\n## Настроение и самочувствие\n\n- \n\n## Заметки и идеи\n\n- \n\n## Итоги дня\n\n- \n"
        }
        _ => return None,
    })
}

/// 把界面语言 (zh-CN、cs…) 归成两字母代码。
fn lang_base(lang: &str) -> String {
    let lower = gostrings::to_lower(lang.trim());
    lower.split('-').next().unwrap_or_default().to_owned()
}

/// 取某语言的值, 没有就用英文。
fn localized(values: fn(&str) -> Option<&'static str>, lang: &str) -> &'static str {
    values(&lang_base(lang))
        .or_else(|| values("en"))
        .unwrap_or_default()
}

/// 先找旧默认的「日记」, 再找当前语言的目录名, 再找其他语言的目录名,
/// 库里都没有 (或 `has_folder` 为 `None`) 才按当前语言命名。
fn pick_journal_folder(lang: &str, has_folder: Option<&dyn Fn(&str) -> bool>) -> String {
    let own = localized(journal_folder_name, lang);
    if let Some(has) = has_folder {
        let legacy_root = LEGACY_JOURNAL_FOLDER.split('/').next().unwrap_or_default();
        let mut candidates = vec![legacy_root, own];
        candidates.extend(
            JOURNAL_FOLDER_ORDER
                .iter()
                .filter_map(|c| journal_folder_name(c)),
        );
        if let Some(name) = candidates.into_iter().find(|name| has(name)) {
            return format!("{name}/YYYY/MM");
        }
    }
    format!("{own}/YYYY/MM")
}

/// 把设置展开成目录链与文件名。
fn journal_path(
    cfg: &JournalConfig,
    at: DateTime,
    lang: &str,
) -> Result<(Vec<String>, String), NoteError> {
    let folders: Vec<String> = notes::format_date(&cfg.folder, at, lang)
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    let name = notes::format_date(&cfg.name, at, lang).trim().to_owned();
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(NoteError::Invalid);
    }
    Ok((folders, name))
}

/// 日历某天下列出的一篇笔记。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteDayItem {
    vault_id: String,
    id: String,
    name: String,
    path: String,
    /// 这篇是当天的日记 (按日记设置推出的路径)。
    journal: bool,
}

/// 日历一天的笔记, 日记排在最前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct NoteDay {
    day: String,
    notes: Vec<NoteDayItem>,
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetJournalConfig" => |a, args| reply(a.journal_config(&string_arg(args, 0)?)),
        "SetJournalConfig" => |a, args| {
            let cfg = args.get::<Option<JournalConfig>>(0)?.unwrap_or_default();
            reply(set_journal_config(a, cfg, &string_arg(args, 1)?)?)
        },
        "OpenJournal" => |a, args| {
            reply(open_journal(
                a,
                &string_arg(args, 0)?,
                &string_arg(args, 1)?,
                &string_arg(args, 2)?,
            )?)
        },
        "ListNotesByDay" => |a, args| {
            reply(list_notes_by_day(
                a,
                &string_arg(args, 0)?,
                &string_arg(args, 1)?,
                &string_arg(args, 2)?,
            )?)
        },
        _ => return None,
    })
}

/// 本地日期 YYYY-MM-DD (与 Go 的 `time.ParseInLocation("2006-01-02", …)` 一样只认这一种写法)。
fn parse_day(text: &str) -> Result<Date, NoteError> {
    let b = text.as_bytes();
    let digits = |r: std::ops::Range<usize>| {
        b.get(r.clone())
            .filter(|s| s.iter().all(u8::is_ascii_digit))
            .and_then(|_| text.get(r))
            .and_then(|s| s.parse::<i16>().ok())
    };
    if b.len() != 10 || b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return Err(NoteError::Invalid);
    }
    let (Some(y), Some(m), Some(d)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return Err(NoteError::Invalid);
    };
    let (Ok(m), Ok(d)) = (i8::try_from(m), i8::try_from(d)) else {
        return Err(NoteError::Invalid);
    };
    Date::new(y, m, d).map_err(|_| NoteError::Invalid)
}

/// 本地时区里某天零点的 Unix 毫秒。
fn local_midnight_ms(day: Date, tz: &TimeZone) -> Result<i64, NoteError> {
    day.to_datetime(jiff::civil::Time::midnight())
        .to_zoned_datetime(tz.clone())
        .map(|z| z.timestamp().as_millisecond())
        .map_err(|_| NoteError::Invalid)
}

impl App {
    /// 读日记设置, 未设置的项取默认值; 默认目录按界面语言 `lang` 命名 (Go 的 `GetJournalConfig`)。
    /// 读取从不写入设置。
    pub(super) fn journal_config(&self, lang: &str) -> JournalConfig {
        let mut cfg = JournalConfig {
            name: DEFAULT_JOURNAL_NAME.to_owned(),
            ..JournalConfig::default()
        };
        if let Ok(store) = self.store() {
            if let Ok(v) = store.string_setting(SETTING_JOURNAL_FOLDER) {
                cfg.folder = v;
            }
            if let Ok(v) = store.string_setting(SETTING_JOURNAL_NAME)
                && !v.is_empty()
            {
                cfg.name = v;
            }
            if let Ok(v) = store.string_setting(SETTING_JOURNAL_TEMPLATE) {
                cfg.template = v;
            }
        }
        if cfg.folder.is_empty() {
            cfg.folder = self.default_journal_folder(lang);
        }
        cfg
    }

    /// 未设置时的日记目录, 按库里已有的默认目录推出, 不写进设置: 换界面语言后已有日记仍在原处,
    /// 也不会因为某台设备笔记还没同步完就把它猜的目录推给所有设备。
    fn default_journal_folder(&self, lang: &str) -> String {
        let Ok(service) = self.note_service() else {
            return pick_journal_folder(lang, None);
        };
        let Ok(vaults) = service.vaults() else {
            return pick_journal_folder(lang, None);
        };
        let has = |name: &str| vaults.iter().any(|v| service.has_folder(&v.id, name));
        pick_journal_folder(lang, Some(&has))
    }
}

/// 校验后保存日记设置, 返回按界面语言展开默认值后的设置。
/// 空的文件名恢复默认; 空的位置恢复默认目录, 只填 / 表示笔记根目录。
fn set_journal_config(a: &App, mut cfg: JournalConfig, lang: &str) -> AppResult<JournalConfig> {
    let folder = cfg.folder.trim().to_owned();
    cfg.folder = folder.trim_matches('/').to_owned();
    if cfg.folder.is_empty() && !folder.is_empty() {
        cfg.folder = JOURNAL_ROOT_FOLDER.to_owned();
    }
    let name = cfg.name.trim();
    cfg.name = name.strip_suffix(".md").unwrap_or(name).trim().to_owned();
    cfg.template = cfg.template.trim().trim_matches('/').to_owned();
    if cfg.name.is_empty() {
        cfg.name = DEFAULT_JOURNAL_NAME.to_owned();
    }
    journal_path(&cfg, jiff::ZonedDateTime::now().datetime(), "zh")?;
    let store = a.store()?;
    for (key, value) in [
        (SETTING_JOURNAL_FOLDER, &cfg.folder),
        (SETTING_JOURNAL_NAME, &cfg.name),
        (SETTING_JOURNAL_TEMPLATE, &cfg.template),
    ] {
        store.set_string_setting(key, value)?;
    }
    // 日记设置随 `ai-settings.json` 同步 (Go 的 `syncAISettingsSoon`)。
    a.hooks
        .drive_file_changed(super::hooks::DriveFile::AiSettings);
    if cfg.folder.is_empty() {
        cfg.folder = a.default_journal_folder(lang);
    }
    Ok(cfg)
}

/// 打开某天 (本地日期 YYYY-MM-DD) 的日记, 没有就按模板新建; 已有的日记原样返回。
fn open_journal(a: &App, vault: &str, date: &str, lang: &str) -> AppResult<Entry> {
    let service = a.note_service()?;
    let now = jiff::ZonedDateTime::now();
    let day = parse_day(date)?;
    // 模板里的 {{time}} 取当前钟点, 日期取所选那天。
    let at = day.to_datetime(
        jiff::civil::Time::new(now.hour(), now.minute(), now.second(), 0).unwrap_or_default(),
    );
    let cfg = a.journal_config(lang);
    let (folders, name) = journal_path(&cfg, at, lang)?;
    let mut template = localized(journal_template, lang).to_owned();
    if !cfg.template.is_empty() {
        let mut path = cfg.template.clone();
        if !gostrings::to_lower(&path).ends_with(".md") {
            path.push_str(".md");
        }
        template = service.read_path(vault, &path)?.content;
    }
    let content = notes::expand_template(&template, at, &name, lang);
    let (e, created) = service.ensure_note(vault, &folders, &name, &content)?;
    if created {
        a.wake_notes(true);
    }
    Ok(e)
}

/// 列出 [from, to) 每天的日记以及当天新建或修改过的笔记, 日期为本地 YYYY-MM-DD。
/// 笔记模块关闭或尚未初始化时返回空列表而不是报错: 日历不应因此弹错误。
fn list_notes_by_day(a: &App, from: &str, to: &str, lang: &str) -> AppResult<Vec<NoteDay>> {
    let tz = TimeZone::system();
    let start = parse_day(from)?;
    let end = parse_day(to)?;
    let (start_ms, end_ms) = (local_midnight_ms(start, &tz)?, local_midnight_ms(end, &tz)?);
    if end_ms <= start_ms || end_ms - start_ms > 62 * 24 * 3_600_000 {
        return Err(NoteError::Invalid.into());
    }
    let Ok(service) = a.note_service() else {
        return Ok(Vec::new());
    };
    if !service.config().enabled {
        return Ok(Vec::new());
    }
    let Ok(vaults) = service.vaults() else {
        return Ok(Vec::new());
    };
    let cfg = a.journal_config(lang);
    let mut days: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<NoteDay> = Vec::new();
    let mut add = |day: String, item: NoteDayItem| {
        let index = *days.entry(day.clone()).or_insert_with(|| {
            out.push(NoteDay {
                day,
                notes: Vec::new(),
            });
            out.len() - 1
        });
        let Some(d) = out.get_mut(index) else {
            return;
        };
        if d.notes.iter().any(|existing| existing.id == item.id) {
            return;
        }
        if d.notes.len() < MAX_NOTES_PER_DAY {
            d.notes.push(item);
        }
    };
    for v in &vaults {
        let mut day = start;
        while day < end {
            let Ok((folders, name)) =
                journal_path(&cfg, day.to_datetime(jiff::civil::Time::midnight()), lang)
            else {
                break;
            };
            let mut parts = folders.clone();
            parts.push(format!("{name}.md"));
            if let Ok(e) = service.read_path(&v.id, &parts.join("/")) {
                add(
                    day.to_string(),
                    NoteDayItem {
                        vault_id: v.id.clone(),
                        id: e.id,
                        name: e.name,
                        path: folders.join("/"),
                        journal: true,
                    },
                );
            }
            let Ok(next) = day.tomorrow() else {
                break;
            };
            day = next;
        }
        let Ok(touched) = service.touched(&v.id, start_ms, end_ms) else {
            continue;
        };
        for e in touched {
            let item = NoteDayItem {
                vault_id: v.id.clone(),
                id: e.id.clone(),
                name: e.name.clone(),
                path: e.path.clone(),
                journal: false,
            };
            for at in [e.created, e.modified] {
                if at > 0
                    && (start_ms..end_ms).contains(&at)
                    && let Ok(t) = Timestamp::from_millisecond(at)
                {
                    add(
                        t.to_zoned_datetime(tz.clone()).date().to_string(),
                        item.clone(),
                    );
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;
    use crate::app::testing::TestApp;

    /// TestJournalDefaultsFollowLanguage: 默认目录与模板按界面语言, 其它语言用英文。
    #[test]
    fn journal_defaults_follow_language() {
        for (lang, want) in [
            ("zh-CN", "日记"),
            ("en", "Journal"),
            ("cs", "Deník"),
            ("ru", "Дневник"),
            ("fr", "Journal"),
            ("", "Journal"),
        ] {
            assert_eq!(localized(journal_folder_name, lang), want, "{lang:?}");
        }
        for lang in JOURNAL_FOLDER_ORDER {
            assert!(journal_template(lang).is_some() && journal_folder_name(lang).is_some());
        }
        assert_eq!(
            localized(journal_template, "de"),
            localized(journal_template, "en")
        );
    }

    /// TestJournalConfigStoredValuesWin: 存的空目录仍是默认, "/" 是笔记根目录, 读取从不写入。
    #[test]
    fn journal_config_stored_values_win() {
        let t = TestApp::new();
        let a = &t.app;
        let st = t.store();
        let cfg = a.journal_config("cs");
        assert_eq!(
            (
                cfg.folder.as_str(),
                cfg.name.as_str(),
                cfg.template.as_str()
            ),
            ("Deník/YYYY/MM", DEFAULT_JOURNAL_NAME, "")
        );
        assert_eq!(a.journal_config("zh-CN").folder, LEGACY_JOURNAL_FOLDER);
        assert!(
            st.string_setting(SETTING_JOURNAL_FOLDER).is_err(),
            "reading the journal config must not persist a default folder"
        );
        for (stored, want) in [
            (LEGACY_JOURNAL_FOLDER, LEGACY_JOURNAL_FOLDER),
            ("", "Deník/YYYY/MM"),
            (JOURNAL_ROOT_FOLDER, JOURNAL_ROOT_FOLDER),
        ] {
            st.set_string_setting(SETTING_JOURNAL_FOLDER, stored)
                .unwrap();
            assert_eq!(a.journal_config("cs").folder, want, "stored {stored:?}");
        }
        st.set_string_setting(SETTING_JOURNAL_NAME, "").unwrap();
        assert_eq!(a.journal_config("cs").name, DEFAULT_JOURNAL_NAME);
    }

    /// TestSetJournalConfigFolder: "/" 存成根目录, 空的存 "" 并展开返回, 其它去掉两端的斜杠。
    #[tokio::test]
    async fn set_journal_config_folder() {
        let t = TestApp::new();
        for (input, stored, shown) in [
            ("/", JOURNAL_ROOT_FOLDER, JOURNAL_ROOT_FOLDER),
            (" // ", JOURNAL_ROOT_FOLDER, JOURNAL_ROOT_FOLDER),
            ("", "", "Journal/YYYY/MM"),
            ("  ", "", "Journal/YYYY/MM"),
            ("/dailynote/YYYY/", "dailynote/YYYY", "dailynote/YYYY"),
        ] {
            let got = t
                .app
                .call(
                    "SetJournalConfig",
                    vec![
                        serde_json::json!({"folder": input, "name": null, "template": null}),
                        "en".into(),
                    ],
                )
                .await
                .unwrap();
            assert_eq!(got["folder"], shown, "{input:?}");
            assert_eq!(got["name"], DEFAULT_JOURNAL_NAME);
            assert_eq!(
                t.store().string_setting(SETTING_JOURNAL_FOLDER).unwrap(),
                stored
            );
        }
        let cfg = JournalConfig {
            folder: JOURNAL_ROOT_FOLDER.into(),
            name: DEFAULT_JOURNAL_NAME.into(),
            ..JournalConfig::default()
        };
        let (folders, name) = journal_path(&cfg, date(2025, 3, 21).at(0, 0, 0, 0), "en").unwrap();
        assert!(folders.is_empty());
        assert_eq!(name, "2025-03-21-Friday");
        // 文件名不能带路径分隔符。
        let err = t
            .app
            .call(
                "SetJournalConfig",
                vec![serde_json::json!({"name": "a/b"}), "en".into()],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2203);
    }

    /// TestPickJournalFolder: 库里已有的任何语言的默认目录都沿用, 旧的「日记」优先。
    #[test]
    fn pick_journal_folder_keeps_existing() {
        let has = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
        assert_eq!(pick_journal_folder("cs", None), "Deník/YYYY/MM");
        for (lang, names, folder) in [
            ("cs", &[][..], "Deník/YYYY/MM"),
            ("en", &["日记", "Journal"][..], LEGACY_JOURNAL_FOLDER),
            ("cs", &["Journal", "Deník"][..], "Deník/YYYY/MM"),
            ("zh", &["Journal"][..], "Journal/YYYY/MM"),
            ("fr", &["Дневник"][..], "Дневник/YYYY/MM"),
        ] {
            let f = has(names);
            assert_eq!(pick_journal_folder(lang, Some(&f)), folder, "{lang}");
        }
    }

    #[test]
    fn parse_day_is_strict() {
        assert_eq!(parse_day("2025-03-21").unwrap(), date(2025, 3, 21));
        for bad in [
            "20250321",
            "2025-3-21",
            "2025-02-30",
            "2025-03-21T00",
            "",
            "+202-03-21",
        ] {
            assert!(parse_day(bad).is_err(), "{bad:?}");
        }
    }

    /// 打开日记: 按模板新建目录与笔记, 第二次原样返回; 日历里那天列出它。
    #[tokio::test]
    async fn open_journal_and_list_by_day() {
        let t = super::super::notes_api::notes_app();
        let service = t.app.note_service().unwrap();
        let remote = crate::notes::testing_remote();
        service.set_remote(Some(remote));
        let vault = service.bind("a", "root").await.unwrap();
        let today = jiff::ZonedDateTime::now().date();
        let tomorrow = today.tomorrow().unwrap();
        let first = t
            .app
            .call(
                "OpenJournal",
                vec![
                    vault.id.clone().into(),
                    today.to_string().into(),
                    "en".into(),
                ],
            )
            .await
            .unwrap();
        assert!(
            first["content"]
                .as_str()
                .unwrap()
                .starts_with("## Highlights")
        );
        assert_eq!(
            first["path"],
            format!("Journal/{}", today.strftime("%Y/%m"))
        );
        let again = t
            .app
            .call(
                "OpenJournal",
                vec![
                    vault.id.clone().into(),
                    today.to_string().into(),
                    "en".into(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(again["id"], first["id"]);
        let days = t
            .app
            .call(
                "ListNotesByDay",
                vec![
                    today.to_string().into(),
                    tomorrow.to_string().into(),
                    "en".into(),
                ],
            )
            .await
            .unwrap();
        let days = days.as_array().unwrap();
        assert_eq!(days.len(), 1, "{days:?}");
        assert_eq!(days[0]["day"], today.to_string());
        let items = days[0]["notes"].as_array().unwrap();
        assert_eq!(items.len(), 1, "journal listed once: {items:?}");
        assert_eq!(items[0]["journal"], true);
        assert_eq!(items[0]["vaultId"], vault.id);
        // 区间不对报 2203; 超过 62 天也不行。
        for (from, to) in [
            ("2025-03-21", "2025-03-21"),
            ("2025-01-01", "2025-03-21"),
            ("x", "2025-03-21"),
        ] {
            let err = t
                .app
                .call("ListNotesByDay", vec![from.into(), to.into(), "en".into()])
                .await
                .unwrap_err();
            assert_eq!(err.code, 2203, "{from}..{to}");
        }
        // 没有日期写法的模板路径: 读库里的模板笔记, 不存在时报 2204。
        t.store()
            .set_string_setting(SETTING_JOURNAL_TEMPLATE, "模板/日记")
            .unwrap();
        let err = t
            .app
            .call(
                "OpenJournal",
                vec![
                    vault.id.clone().into(),
                    tomorrow.to_string().into(),
                    "en".into(),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2204);
    }

    /// 笔记模块不可用 (没有登录) 时日历照常拿到空列表。
    #[tokio::test]
    async fn list_by_day_without_notes_is_empty() {
        let t = TestApp::new();
        let got = t
            .app
            .call(
                "ListNotesByDay",
                vec!["2025-03-01".into(), "2025-03-08".into(), "en".into()],
            )
            .await
            .unwrap();
        assert_eq!(got, serde_json::json!([]));
    }
}
