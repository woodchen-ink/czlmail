//! Small, typed, read-only bridge. No arbitrary path, SQL or dynamic method names.
mod detail;
mod summary;

use czlmail_core::{Cache, Error};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Debug)]
#[serde(tag = "method", content = "args", deny_unknown_fields)]
pub enum Request {
    GetEmail(String, String),
    ListMailboxes((String,)),
    ListEmails(String, String, i64, i64),
    ListUnified(String, i64, i64),
}

/// No constructor accepting an external database or file name is exposed.
pub struct Preview(Connection);

impl Preview {
    pub fn synthetic() -> Result<Self, Error> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("sample.sql"))?;
        db.pragma_update(None, "query_only", true)?;
        Cache::new(&db)?;
        Ok(Self(db))
    }

    pub fn dispatch(&self, request: Request) -> Result<Value, Error> {
        let cache = Cache::new(&self.0)?;
        let keys = match request {
            Request::GetEmail(account, id) => return detail::read(&self.0, account, id),
            Request::ListMailboxes((account,)) => {
                let folders = cache.mailboxes(&account)?;
                if folders.is_empty() {
                    return Ok(Value::Null);
                }
                return serde_json::to_value(folders).map_err(|_| Error::Query);
            }
            Request::ListEmails(account, mailbox, limit, offset) => {
                summary::mailbox_keys(&self.0, &account, &mailbox, limit, offset)?
            }
            Request::ListUnified(view, limit, offset) => {
                cache.unified_keys(&view, limit, offset)?
            }
        };
        if keys.is_empty() {
            return Ok(Value::Null);
        }
        summary::page(&self.0, &keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_v15_schema_matches_sample_projection() {
        let schema = [
            include_str!("../../internal/store/schema.go"),
            include_str!("../../internal/store/pim_schema.go"),
        ]
        .join("\n");
        let db = Connection::open_in_memory().unwrap();
        assert!(schema.contains("const schemaVersion = 15\n"));
        for number in 1..=15 {
            let marker = format!("const migration{number:03} = {}", char::from(96));
            let sql = schema
                .split_once(&marker)
                .unwrap()
                .1
                .split_once(char::from(96))
                .unwrap()
                .0;
            db.execute_batch(sql).unwrap();
            db.pragma_update(None, "user_version", number).unwrap();
        }
        db.execute_batch(
            include_str!("sample.sql")
                .split_once(
                    "-- Synthetic rows begin here; tests replay them against the full Go schema.",
                )
                .unwrap()
                .1,
        )
        .unwrap();
        db.pragma_update(None, "query_only", true).unwrap();
        let baseline = Preview(db);
        let sample = Preview::synthetic().unwrap();
        for request in [
            r#"{"method":"GetEmail","args":["c","1"]}"#,
            r#"{"method":"GetEmail","args":["s2~c","1"]}"#,
            r#"{"method":"ListMailboxes","args":["c"]}"#,
            r#"{"method":"ListUnified","args":["inbox",50,0]}"#,
            r#"{"method":"ListUnified","args":["unread",50,0]}"#,
            r#"{"method":"ListEmails","args":["c","in",50,0]}"#,
        ] {
            assert_eq!(
                baseline
                    .dispatch(serde_json::from_str(request).unwrap())
                    .unwrap(),
                sample
                    .dispatch(serde_json::from_str(request).unwrap())
                    .unwrap()
            );
        }
        for instance in [&baseline, &sample] {
            assert!(
                instance
                    .0
                    .execute("UPDATE emails SET subject='x'", [])
                    .is_err()
            );
        }
    }
}
