use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub role: String,
    pub kind: String,
    pub sort_order: i64,
    pub total_emails: i64,
    pub unread_emails: i64,
    pub total_threads: i64,
    pub unread_threads: i64,
    pub my_rights: Option<BTreeMap<String, bool>>,
    pub is_subscribed: bool,
}

// Go strings.ToLower maps one rune to one rune, including capital dotted I.
fn lower(value: &str) -> String {
    value
        .chars()
        .filter_map(|ch| ch.to_lowercase().next())
        .collect()
}

pub fn infer_kind(role: &str, name: &str) -> String {
    if !role.is_empty() {
        return lower(role);
    }
    let normalized = lower(name.trim());
    let tail = normalized.rsplit(['/', '.']).next().unwrap_or_default();
    match tail {
        "inbox" | "收件箱" | "收件匣" | "posteingang" => "inbox",
        "draft" | "drafts" | "草稿" | "草稿箱" | "entwürfe" => "drafts",
        "scheduled" | "已计划" | "定时发送" => "scheduled",
        "sent" | "sent items" | "sent mail" | "sent messages" | "已发送" | "已发送邮件"
        | "发件箱" | "gesendet" => "sent",
        "archive" | "archives" | "all mail" | "归档" | "存档" | "archiv" => "archive",
        "junk" | "junk mail" | "junk e-mail" | "junk email" | "spam" | "bulk mail" | "垃圾邮件"
        | "垃圾箱" | "spam-ordner" => "junk",
        "trash" | "deleted" | "deleted items" | "deleted messages" | "bin" | "已删除"
        | "已删除邮件" | "回收站" | "papierkorb" => "trash",
        _ => "",
    }
    .to_owned()
}

/// Use one account's ordered rows. A declared role beats an earlier guessed name.
pub fn assign_kinds(boxes: &mut [Mailbox]) {
    let mut claimed: HashSet<_> = boxes
        .iter()
        .filter(|b| !b.role.is_empty())
        .map(|b| lower(&b.role))
        .collect();
    for b in boxes {
        b.kind = infer_kind(&b.role, &b.name);
        if b.role.is_empty() && !b.kind.is_empty() && !claimed.insert(b.kind.clone()) {
            b.kind.clear();
        }
    }
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct UnreadFolders {
    include: BTreeSet<String>,
    exclude: BTreeSet<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedFolders {
    include: Option<Vec<String>>,
    exclude: Option<Vec<String>>,
}

impl UnreadFolders {
    pub fn from_setting(value: &str) -> Self {
        fn clean(values: Option<Vec<String>>) -> BTreeSet<String> {
            values
                .into_iter()
                .flatten()
                .filter_map(|raw| {
                    let key = raw.trim();
                    super::mail_action_target(key).map(|_| key.to_owned())
                })
                .collect()
        }

        let saved: SavedFolders = serde_json::from_str(value).unwrap_or_default();
        let exclude = clean(saved.exclude);
        let mut include = clean(saved.include);
        include.retain(|key| !exclude.contains(key));
        Self { include, exclude }
    }

    pub fn contains(&self, account: &str, mailbox: &Mailbox) -> bool {
        let key = format!("{account}/{}", mailbox.id);
        match mailbox.kind.as_str() {
            "junk" | "trash" | "sent" | "drafts" | "scheduled" => self.include.contains(&key),
            _ => !self.exclude.contains(&key),
        }
    }
}
