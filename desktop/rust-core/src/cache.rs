use super::folders::{Mailbox, UnreadFolders, assign_kinds};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashSet;
use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    IncompatibleSchema,
    Query,
    Decode,
    UnknownView,
    UnknownSearchView(String),
    UnknownSmartFolder(String),
    NotFound,
    NotSignedIn,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IncompatibleSchema => "1002 unsupported cache schema",
            Self::Query => "1003 query failed",
            Self::Decode => "1006 decode mailbox rights",
            Self::NotSignedIn => "2002 not signed in",
            Self::NotFound => "1007 record not found",
            Self::UnknownSearchView(view) => {
                return write!(f, "2250 unknown unified view {view:?}");
            }
            Self::UnknownSmartFolder(id) => return write!(f, "2253 unknown smart folder {id:?}"),
            Self::UnknownView => "2250 unknown unified view",
        })
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Query
    }
}

/// A key is always scoped to one local account. This is not an EmailSummary.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageKey {
    pub account_id: String,
    pub id: String,
}

/// Read operations only. A host supplies a snapshot; there is no profile discovery,
/// migration, credential access or network fallback in this layer.
pub struct Cache<'a> {
    db: &'a Connection,
}

impl<'a> Cache<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, Error> {
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != 15 {
            return Err(Error::IncompatibleSchema);
        }
        Ok(Self { db })
    }

    pub fn mailboxes(&self, account: &str) -> Result<Vec<Mailbox>, Error> {
        let mut stmt = self.db.prepare_cached(
            "SELECT id, COALESCE(parent_id, ''), name, COALESCE(role, ''), sort_order,
                    total_emails, unread_emails, total_threads, unread_threads,
                    my_rights, is_subscribed
             FROM mailboxes WHERE account_id = ?1 ORDER BY sort_order, name",
        )?;
        let mut rows = stmt.query([account])?;
        let mut folders = vec![];
        while let Some(row) = rows.next()? {
            let rights: String = row.get(9)?;
            folders.push(Mailbox {
                id: row.get(0)?,
                parent_id: row.get(1)?,
                name: row.get(2)?,
                role: row.get(3)?,
                kind: String::new(),
                sort_order: row.get(4)?,
                total_emails: row.get(5)?,
                unread_emails: row.get(6)?,
                total_threads: row.get(7)?,
                unread_threads: row.get(8)?,
                my_rights: serde_json::from_str(&rights).map_err(|_| Error::Decode)?,
                is_subscribed: row.get::<_, i64>(10)? != 0,
            });
        }
        assign_kinds(&mut folders);
        Ok(folders)
    }

    fn setting(&self, key: &str) -> Result<String, Error> {
        Ok(self
            .db
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    fn selected_folders(&self, view: &str, only: &str) -> Result<Vec<[String; 2]>, Error> {
        if !matches!(
            view,
            "inbox" | "drafts" | "scheduled" | "sent" | "archive" | "junk" | "trash" | "unread"
        ) {
            return Err(Error::UnknownView);
        }
        let excluded: HashSet<String> =
            serde_json::from_str(&self.setting("unifiedExcludedAccounts")?).unwrap_or_default();
        let unread = UnreadFolders::from_setting(&self.setting("unreadFolders")?);
        let mut stmt = self.db.prepare_cached(
            "SELECT id FROM accounts ORDER BY is_personal DESC, is_primary DESC, name",
        )?;
        let accounts = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut folders = vec![];
        for account in accounts {
            let account = account?;
            if excluded.contains(&account) || (!only.is_empty() && only != account) {
                continue;
            }
            for folder in self.mailboxes(&account)? {
                let selected = if view == "unread" {
                    unread.contains(&account, &folder)
                } else {
                    folder.kind == view
                };
                if selected {
                    folders.push([account.clone(), folder.id]);
                }
            }
        }
        Ok(folders)
    }

    /// Local portion of ListUnified, projecting just IDs, not message content.
    /// A two-column IN set deduplicates multi-folder messages without building
    /// an unbounded SQL expression or interpolating any user-controlled values.
    pub fn unified_keys(
        &self,
        view: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<MessageKey>, Error> {
        let (base, only) = view.split_once('@').unwrap_or((view, ""));
        let folders = self.selected_folders(base, only)?;
        if folders.is_empty() {
            return Ok(vec![]);
        }
        let limit = if (1..=200).contains(&limit) {
            limit
        } else {
            50
        };
        let json = serde_json::to_string(&folders).map_err(|_| Error::Query)?;
        let mut stmt = self.db.prepare_cached(
            "SELECT e.account_id, e.id FROM emails e
             WHERE (e.account_id, e.id) IN (
                 SELECT m.account_id, m.email_id FROM json_each(?1) j
                 JOIN email_mailboxes m ON m.account_id = json_extract(j.value, '$[0]')
                                       AND m.mailbox_id = json_extract(j.value, '$[1]')
             ) AND (NOT ?2 OR NOT EXISTS (
                 SELECT 1 FROM email_keywords k
                 WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$seen'
             ))
             ORDER BY e.received_at DESC, e.account_id, e.id
             LIMIT ?3 OFFSET ?4",
        )?;
        let rows = stmt.query_map(
            params![json, base == "unread", limit, offset.max(0)],
            |row| {
                Ok(MessageKey {
                    account_id: row.get(0)?,
                    id: row.get(1)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
