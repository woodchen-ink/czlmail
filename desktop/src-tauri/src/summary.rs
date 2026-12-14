use czlmail_core::{Error, MessageKey};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// Pinned messages lead a single mailbox, never the combined view.
pub fn mailbox_keys(
    db: &Connection,
    account: &str,
    mailbox: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<MessageKey>, Error> {
    let limit = if (1..=200).contains(&limit) {
        limit
    } else {
        50
    };
    let mut stmt = db.prepare_cached(
        "SELECT e.account_id, e.id FROM emails e
         JOIN email_mailboxes m ON (e.account_id,e.id)=(m.account_id,m.email_id)
         WHERE m.account_id=?1 AND m.mailbox_id=?2
         ORDER BY EXISTS(SELECT 1 FROM email_keywords k WHERE k.account_id=e.account_id
                         AND k.email_id=e.id AND k.keyword='$pinned') DESC, e.received_at DESC
         LIMIT ?3 OFFSET ?4",
    )?;
    let rows = stmt.query_map(params![account, mailbox, limit, offset.max(0)], |row| {
        Ok(MessageKey {
            account_id: row.get(0)?,
            id: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One batch per page, retaining the order selected by the Rust cache layer.
/// All JSON in this module comes from the compiled synthetic sample only.
pub fn page(db: &Connection, keys: &[MessageKey]) -> Result<Value, Error> {
    project(db, keys, true)
}

pub fn non_listing_page(db: &Connection, keys: &[MessageKey]) -> Result<Value, Error> {
    project(db, keys, false)
}

fn project(db: &Connection, keys: &[MessageKey], counts: bool) -> Result<Value, Error> {
    let ids = serde_json::to_string(keys).map_err(|_| Error::Query)?;
    let mut stmt = db.prepare_cached(include_str!("summary.sql"))?;
    let mut rows = stmt.query(params![ids, counts])?;
    let mut out = Vec::with_capacity(keys.len());
    while let Some(r) = rows.next()? {
        let mut item: Value =
            serde_json::from_str(&r.get::<_, String>(0)?).map_err(|_| Error::Query)?;
        let keywords: Vec<String> =
            serde_json::from_str(&r.get::<_, String>(1)?).map_err(|_| Error::Query)?;
        let has = |key: &str| keywords.iter().any(|k| k == key);
        item["isUnread"] = json!(!has("$seen"));
        item["isFlagged"] = json!(has("$flagged"));
        item["isPinned"] = json!(has("$pinned"));
        item["isDraft"] = json!(has("$draft"));
        item["isCompleted"] = json!(has("$completed"));
        let mut labels: Vec<_> = keywords
            .iter()
            .filter(|k| {
                !k.starts_with('$')
                    && !matches!(
                        k.to_ascii_lowercase().as_str(),
                        "junk" | "nonjunk" | "notjunk"
                    )
            })
            .collect();
        labels.sort_unstable();
        item["labels"] = json!(labels);
        let attached = r.get::<_, bool>(2)?;
        item["hasAttachment"] = json!(attached);
        item["signed"] = json!(r.get::<_, bool>(3)?);
        if attached
            && let Some(names) = r.get::<_, Option<String>>(4)?
            && let Ok(names) = serde_json::from_str::<Vec<String>>(&names)
            && !names.is_empty()
        {
            item["attachmentNames"] = json!(names);
        }
        if !counts {
            item["receivedAt"] = json!(crate::scoped_time::received_at(r.get(5)?)?);
        }
        out.push(item);
    }
    Ok(Value::Array(out))
}
