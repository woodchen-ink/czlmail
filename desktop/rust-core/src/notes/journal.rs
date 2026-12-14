//! 日记: Obsidian (Moment.js) 日期写法与核心模板标签的展开, 以及一键打开今天日记所需的读写。

use std::sync::LazyLock;

use jiff::civil::DateTime;
use regex::Regex;

use super::{
    Entry, Inner, NoteError, NoteResult, Service,
    ids::new_id,
    model::{MAX_TEXT, stamp, valid_name},
    text::{equal_fold, lower},
};

/// 星期名按 Moment.js 的语言包 (星期日在前); 其它语言用英文。
const WEEKDAYS_EN: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn weekdays(lang: &str) -> Option<[&'static str; 7]> {
    match lang {
        "zh" => Some([
            "星期日",
            "星期一",
            "星期二",
            "星期三",
            "星期四",
            "星期五",
            "星期六",
        ]),
        "cs" => Some([
            "neděle",
            "pondělí",
            "úterý",
            "středa",
            "čtvrtek",
            "pátek",
            "sobota",
        ]),
        "ru" => Some([
            "воскресенье",
            "понедельник",
            "вторник",
            "среда",
            "четверг",
            "пятница",
            "суббота",
        ]),
        _ => None,
    }
}

fn weekdays_short(lang: &str) -> Option<[&'static str; 7]> {
    match lang {
        "zh" => Some(["周日", "周一", "周二", "周三", "周四", "周五", "周六"]),
        "cs" => Some(["ne", "po", "út", "st", "čt", "pá", "so"]),
        "ru" => Some(["вс", "пн", "вт", "ср", "чт", "пт", "сб"]),
        _ => None,
    }
}

/// Go RE2 的 `\s` 只认 `[\t\n\f\r ]`, 这里照写, 不用 Unicode 空白。
static TEMPLATE_TAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\{\{[\t\n\f\r ]*(date|time|title)[\t\n\f\r ]*(?::([^}]*))?\}\}").ok()
});

const TOKENS: [&str; 12] = [
    "YYYY", "dddd", "ddd", "YY", "MM", "DD", "HH", "mm", "ss", "M", "D", "H",
];

/// 展开 Obsidian 日期写法: YYYY YY MM M DD D dddd ddd HH H mm ss; `[方括号]` 里是原文。
/// `lang` 为 "zh…"、"cs…"、"ru…" 时星期用中文、捷克语、俄语, 其它用英文。
pub fn format_date(layout: &str, t: DateTime, lang: &str) -> String {
    let base_lang = lower(lang);
    let base_lang = base_lang.split('-').next().unwrap_or_default();
    let weekday = usize::try_from(t.weekday().to_sunday_zero_offset()).unwrap_or(0);
    let mut out = String::new();
    let mut rest = layout;
    while !rest.is_empty() {
        if rest.starts_with('[')
            && let Some(end) = rest.find(']')
        {
            out.push_str(&rest[1..end]);
            rest = &rest[end + 1..];
            continue;
        }
        let Some(token) = TOKENS.iter().find(|tok| rest.starts_with(**tok)) else {
            let Some(c) = rest.chars().next() else {
                break;
            };
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        let english = WEEKDAYS_EN.get(weekday).copied().unwrap_or_default();
        let value = match *token {
            "YYYY" => format!("{:04}", t.year()),
            "YY" => format!("{:02}", t.year() % 100),
            "MM" => format!("{:02}", t.month()),
            "M" => t.month().to_string(),
            "DD" => format!("{:02}", t.day()),
            "D" => t.day().to_string(),
            "dddd" => weekdays(base_lang)
                .and_then(|names| names.get(weekday).copied())
                .unwrap_or(english)
                .to_string(),
            "ddd" => weekdays_short(base_lang)
                .and_then(|names| names.get(weekday).copied())
                .map_or_else(|| english.chars().take(3).collect(), str::to_string),
            "HH" => format!("{:02}", t.hour()),
            "H" => t.hour().to_string(),
            "mm" => format!("{:02}", t.minute()),
            _ => format!("{:02}", t.second()),
        };
        out.push_str(&value);
        rest = &rest[token.len()..];
    }
    out
}

/// 填 Obsidian 核心模板标签: {{date}}、{{time}}、{{title}}、{{date:格式}}、{{time:格式}}。
/// 其它文字 (含别的 {{标签}}) 原样保留。
pub fn expand_template(template: &str, t: DateTime, title: &str, lang: &str) -> String {
    let Some(re) = TEMPLATE_TAG.as_ref() else {
        return template.into();
    };
    re.replace_all(template, |caps: &regex::Captures<'_>| {
        let layout = caps.get(2).map_or("", |m| m.as_str()).trim();
        match caps.get(1).map_or("", |m| m.as_str()) {
            "title" => title.to_string(),
            "time" => format_date(if layout.is_empty() { "HH:mm" } else { layout }, t, lang),
            _ => format_date(
                if layout.is_empty() {
                    "YYYY-MM-DD"
                } else {
                    layout
                },
                t,
                lang,
            ),
        }
    })
    .into_owned()
}

impl Inner {
    /// 不分大小写按名字找没进回收站的子项。
    fn live_child(&self, vault: &str, parent: &str, name: &str) -> Option<&Entry> {
        self.entries.values().find(|e| {
            e.vault_id == vault && e.parent_id == parent && !e.deleted && equal_fold(&e.name, name)
        })
    }
}

impl Service {
    /// 打开 folders/name: 缺的目录先建, 再用 content 新建笔记。已有的笔记原样返回,
    /// 所以第二次点「今天」不会覆盖日记。返回 (笔记, 是否新建)。
    pub fn ensure_note(
        &self,
        vault: &str,
        folders: &[String],
        name: &str,
        content: &str,
    ) -> NoteResult<(Entry, bool)> {
        let mut g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if !g.vaults.contains_key(vault) {
            return Err(NoteError::NotFound);
        }
        let mut name = name.to_string();
        if !lower(&name).ends_with(".md") {
            name.push_str(".md");
        }
        if !valid_name(&name) || content.len() > MAX_TEXT {
            return Err(NoteError::Invalid);
        }
        let mut parent = String::new();
        for folder in folders {
            if !valid_name(folder) {
                return Err(NoteError::Invalid);
            }
            let next = match g.live_child(vault, &parent, folder) {
                Some(existing) if !existing.directory => return Err(NoteError::Invalid),
                Some(existing) => existing.id.clone(),
                None => {
                    let mut created = Entry {
                        id: new_id()?,
                        vault_id: vault.into(),
                        parent_id: parent.clone(),
                        name: folder.clone(),
                        directory: true,
                        status: "pending".into(),
                        ..Entry::default()
                    };
                    stamp(&mut created);
                    let id = created.id.clone();
                    g.commit(created, "", "")?;
                    id
                }
            };
            parent = next;
        }
        if let Some(existing) = g.live_child(vault, &parent, &name) {
            if existing.directory || existing.attachment {
                return Err(NoteError::Invalid);
            }
            let mut existing = existing.clone();
            existing.path = g.folder_path(&existing);
            return Ok((existing, false));
        }
        let mut e = Entry {
            id: new_id()?,
            vault_id: vault.into(),
            parent_id: parent,
            name,
            content: content.into(),
            status: "pending".into(),
            kind: "text/markdown".into(),
            generated: true,
            ..Entry::default()
        };
        stamp(&mut e);
        g.commit(e.clone(), "", "")?;
        e.path = g.folder_path(&e);
        Ok((e, true))
    }

    /// 读库根相对路径 (如 "模板/日记.md") 上活着的笔记。
    pub fn read_path(&self, vault: &str, path: &str) -> NoteResult<Entry> {
        let g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        let mut parent = String::new();
        let mut found: Option<&Entry> = None;
        for part in path.trim_matches('/').split('/') {
            let e = g
                .live_child(vault, &parent, part)
                .ok_or(NoteError::NotFound)?;
            parent = e.id.clone();
            found = Some(e);
        }
        match found {
            Some(e) if !e.directory && !e.attachment => Ok(e.clone()),
            _ => Err(NoteError::NotFound),
        }
    }

    /// 库根相对路径 (如 "日记") 上是否有活着的目录。
    pub fn has_folder(&self, vault: &str, path: &str) -> bool {
        let g = self.lock();
        if !g.config.enabled {
            return false;
        }
        let mut parent = String::new();
        for part in path.trim_matches('/').split('/') {
            match g.live_child(vault, &parent, part) {
                Some(e) if e.directory => parent = e.id.clone(),
                _ => return false,
            }
        }
        !parent.is_empty()
    }

    /// 在 [from, to) (Unix 毫秒) 内新建或修改过的活着的 Markdown 笔记, 最新的在前。
    pub fn touched(&self, vault: &str, from: i64, to: i64) -> NoteResult<Vec<Entry>> {
        let g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        let mut out = Vec::new();
        for e in g.entries.values() {
            if e.vault_id != vault || e.directory || e.attachment || g.effectively_deleted(e) {
                continue;
            }
            if (from..to).contains(&e.created) || (from..to).contains(&e.modified) {
                let mut e = e.clone();
                e.content.clear();
                e.remote_content.clear();
                e.path = g.folder_path(&e);
                out.push(e);
            }
        }
        out.sort_by_key(|e| std::cmp::Reverse(e.modified));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;
    use crate::notes::{
        Edit,
        ids::now_ms,
        testing::{Device, FakeRemote, vault_id},
    };

    /// TestFormatDateTokens: 与迁移前 Obsidian 日记的写法一致。
    #[test]
    fn format_date_tokens() {
        let day = date(2025, 3, 21).at(9, 5, 7, 0);
        for (layout, want) in [
            ("dailynote/YYYY/MM", "dailynote/2025/03"),
            ("YYYY-MM-DD-dddd", "2025-03-21-星期五"),
            ("YY.M.D ddd HH:mm:ss", "25.3.21 周五 09:05:07"),
            ("[Week of] YYYY-MM-DD", "Week of 2025-03-21"),
            ("日记 YYYY年M月D日", "日记 2025年3月21日"),
        ] {
            assert_eq!(format_date(layout, day, "zh"), want, "{layout}");
        }
        for (lang, want) in [
            ("en", "Friday Fri"),
            ("cs", "pátek pá"),
            ("ru", "пятница пт"),
            ("zh-CN", "星期五 周五"),
            ("fr", "Friday Fri"),
        ] {
            assert_eq!(format_date("dddd ddd", day, lang), want, "{lang} weekday");
        }
        let got = expand_template(
            "# {{title}}\ncreated: {{date}} {{time}}\n{{date:YYYY/MM}} {{ other }}",
            day,
            "2025-03-21-星期五",
            "zh",
        );
        assert_eq!(
            got,
            "# 2025-03-21-星期五\ncreated: 2025-03-21 09:05\n2025/03 {{ other }}"
        );
    }

    /// TestEnsureNoteCreatesOnceAndReadsTemplates: 一键日记的路径。
    #[tokio::test]
    async fn ensure_note_creates_once_and_reads_templates() {
        let s = Device::bound(FakeRemote::new()).await;
        let vault = vault_id(&s);
        let folders: Vec<String> = ["dailynote", "2025", "03"].map(String::from).to_vec();
        let (first, created) = s
            .ensure_note(&vault, &folders, "2025-03-21-星期五", "# 今日主题")
            .unwrap();
        assert!(
            created && first.path == "dailynote/2025/03" && first.created != 0,
            "first: {created} {first:?}"
        );
        let (second, created) = s
            .ensure_note(&vault, &folders, "2025-03-21-星期五.md", "other")
            .unwrap();
        assert!(
            !created && second.id == first.id,
            "second: {created} {}",
            second.id
        );
        assert_eq!(
            s.read(&vault, &first.id).unwrap().content,
            "# 今日主题",
            "existing diary overwritten"
        );
        s.create(
            Edit {
                vault_id: vault.clone(),
                name: "模板".into(),
                ..Edit::default()
            },
            true,
        )
        .unwrap();
        s.ensure_note(&vault, &["模板".to_string()], "日记", "{{date}}")
            .unwrap();
        let tpl = s.read_path(&vault, "模板/日记.md").unwrap();
        assert_eq!(tpl.content, "{{date}}", "template");
        assert_eq!(
            s.read_path(&vault, "模板/missing.md"),
            Err(NoteError::NotFound),
            "missing template"
        );
        // has_folder 决定是否保留旧的默认日记目录; 笔记不算目录。
        for (path, want) in [
            ("dailynote", true),
            ("dailynote/2025/03", true),
            ("DailyNote", true),
            ("日记", false),
            ("模板/日记.md", false),
            ("dailynote/2025/03/2025-03-21-星期五.md", false),
        ] {
            assert_eq!(s.has_folder(&vault, path), want, "has_folder({path:?})");
        }
    }

    /// TestTouchedWindow: 列出窗口内新建或修改的笔记, 不含目录与回收站。
    #[tokio::test]
    async fn touched_window() {
        let s = Device::bound(FakeRemote::new()).await;
        let vault = vault_id(&s);
        let edit = |name: &str| Edit {
            vault_id: vault.clone(),
            name: name.into(),
            ..Edit::default()
        };
        let note = s.create(edit("a"), false).unwrap();
        s.create(edit("dir"), true).unwrap();
        let trashed = s.create(edit("b"), false).unwrap();
        s.trash(&vault, &trashed.id, trashed.revision, false)
            .unwrap();
        let now = now_ms();
        let got = s.touched(&vault, now - 60_000, now + 60_000).unwrap();
        assert!(got.len() == 1 && got[0].id == note.id, "touched: {got:?}");
        let got = s.touched(&vault, now + 60_000, now + 120_000).unwrap();
        assert!(got.is_empty(), "outside window: {got:?}");
    }
}
