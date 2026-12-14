//! Original local thread expansion and link resolution; no fetch or writes.
use crate::summary;
use czlmail_core::{Error, MessageKey};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

// Only declared mailbox roles count. A message with no visible folder
// membership is discarded for the same purpose as in Store.ThreadEmails.
fn discarded(alias: &str) -> String {
    "NOT EXISTS (
        SELECT 1 FROM email_mailboxes dm
        LEFT JOIN mailboxes db ON db.account_id=dm.account_id AND db.id=dm.mailbox_id
        WHERE dm.account_id=@.account_id AND dm.email_id=@.id
          AND COALESCE(LOWER(db.role),'') NOT IN ('trash','junk')
    )"
    .replace('@', alias)
}

pub(super) fn members(db: &Connection, account: &str, anchor: &str) -> Result<Value, Error> {
    if anchor.is_empty() {
        return Ok(Value::Null);
    }
    let anchor_discarded = discarded("a");
    let member_discarded = discarded("e");
    let sql = format!(
        "SELECT e.id, (SELECT json_group_array(m.mailbox_id) FROM
             (SELECT mailbox_id FROM email_mailboxes
              WHERE account_id=e.account_id AND email_id=e.id ORDER BY mailbox_id) m)
         FROM emails a JOIN emails e
           ON a.account_id=e.account_id AND a.thread_id=e.thread_id
         WHERE a.account_id=?1 AND a.id=?2 AND a.thread_id!=''
           AND ({anchor_discarded} OR NOT {member_discarded})
         ORDER BY e.received_at ASC LIMIT 200"
    );
    let mut statement = db.prepare_cached(&sql)?;
    let mut rows = statement.query(params![account, anchor])?;
    let mut keys = vec![];
    let mut memberships = vec![];
    while let Some(row) = rows.next()? {
        keys.push(MessageKey {
            account_id: account.to_owned(),
            id: row.get(0)?,
        });
        let list: Vec<String> =
            serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| Error::Query)?;
        memberships.push(list);
    }
    if keys.is_empty() {
        return Ok(Value::Null);
    }
    let Value::Array(mut page) = summary::non_listing_page(db, &keys)? else {
        return Err(Error::Query);
    };
    if page.len() != memberships.len() {
        return Err(Error::Query);
    }
    for (row, list) in page.iter_mut().zip(memberships) {
        if !list.is_empty() {
            row["mailboxIds"] = Value::from(list);
        }
    }
    Ok(Value::Array(page))
}

pub(super) fn latest(db: &Connection, account: &str, thread: &str) -> Result<Value, Error> {
    if thread.is_empty() {
        return Ok(Value::String(String::new()));
    }
    let discarded = discarded("e");
    let sql = format!(
        "SELECT e.id FROM emails e WHERE e.account_id=?1 AND e.thread_id=?2
         ORDER BY {discarded} ASC, e.received_at DESC LIMIT 1"
    );
    let mut statement = db.prepare_cached(&sql)?;
    let id: Option<String> = statement
        .query_row(params![account, thread], |row| row.get(0))
        .optional()?;
    Ok(Value::String(id.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_expansion_uses_the_original_200_row_cap() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("sample.sql")).unwrap();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<202)
             INSERT INTO emails (account_id,id,thread_id,subject,preview,received_at)
             SELECT 'c',printf('bounded-%03d',i),'bounded','bounded','',1700000000+i FROM n;",
        )
        .unwrap();
        db.pragma_update(None, "query_only", true).unwrap();
        // These synthetic messages have no folder memberships. A discarded
        // anchor sees the full thread, as Store.ThreadEmails does.
        let rows = members(&db, "c", "bounded-202").unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 200);
        assert_eq!(rows[0]["id"], "bounded-001");
        assert_eq!(rows[199]["id"], "bounded-200");
        assert!(rows[0].get("mailboxIds").is_none());
        assert_eq!(latest(&db, "c", "bounded").unwrap(), "bounded-202");
        assert_eq!(members(&db, "s2~c", "bounded-202").unwrap(), Value::Null);
    }
}
