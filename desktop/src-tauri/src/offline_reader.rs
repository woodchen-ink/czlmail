//! Display-only reader; original GetEmail wire details remain separate.
use czlmail_core::Error;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedAttachment {
    name: Option<String>,
    #[serde(rename = "type")]
    mime: Option<String>,
    size: Option<i64>,
    inline: Option<bool>,
}

fn attachment_display(raw: &str) -> Result<Vec<Value>, Error> {
    // Store.SetEmailContent writes a canonical Go JSON array. Its historical
    // null (or null element) decodes into [] (or a zero-valued attachment).
    let saved: Option<Vec<Option<CachedAttachment>>> =
        serde_json::from_str(raw).map_err(|_| Error::Query)?;
    Ok(saved
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| match a {
            Some(a) if a.inline == Some(true) => None,
            Some(a) => Some(json!({
                "name": a.name.unwrap_or_default(),
                "mime": a.mime.unwrap_or_default(),
                "sizeBytes": a.size.unwrap_or_default().to_string(),
            })),
            None => Some(json!({"name": "", "mime": "", "sizeBytes": "0"})),
        })
        .collect())
}

pub fn read(db: &Connection, account: &str, id: &str) -> Result<Value, Error> {
    // Intentionally no HTML, body structure, blob, unsubscribe, origin or
    // download lookup. Account is part of the exact primary-key lookup.
    let mut stmt = db.prepare_cached(
        "SELECT thread_id, subject, from_json, preview, body_text,
                body_fetched_at IS NOT NULL, attachments_json
           FROM emails WHERE account_id=?1 AND id=?2",
    )?;
    let mut rows = stmt.query(params![account, id])?;
    let row = rows.next()?.ok_or(Error::NotFound)?;
    #[derive(Deserialize)]
    struct Address {
        name: Option<String>,
        email: Option<String>,
    }
    let from: Option<Vec<Option<Address>>> =
        serde_json::from_str(&row.get::<_, String>(2)?).map_err(|_| Error::Query)?;
    let sender: Vec<_> = from
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            let Some(address) = item else {
                return String::new();
            };
            match address.name {
                Some(name) if !name.is_empty() => name,
                _ => address.email.unwrap_or_default(),
            }
        })
        .collect();
    let fetched: bool = row.get(5)?;
    let attachments = if fetched {
        attachment_display(&row.get::<_, String>(6)?)?
    } else {
        Vec::new()
    };
    Ok(json!({
        "accountId": account, "id": id,
        "threadId": row.get::<_, String>(0)?,
        "subject": row.get::<_, String>(1)?,
        "sender": sender.join("、"),
        "preview": row.get::<_, String>(3)?,
        "bodyText": if fetched { row.get::<_, Option<String>>(4)?.unwrap_or_default() } else { String::new() },
        "bodyFetched": fetched,
        "attachments": attachments,
    }))
}

#[test]
fn attachment_contract_has_no_identifiers_or_actions_and_preserves_exact_i64() {
    assert!(attachment_display("null").unwrap().is_empty());
    assert!(attachment_display(r#"[{"size":"7"}]"#).is_err());
    let values = attachment_display(
        r#"[
      {"name":"计划.pdf","type":"application/pdf","size":9007199254740993,
       "cid":"marker","blobId":"not display data","partId":"2","path":"not display data"},
      {"name":"inline.jpg","inline":true},null
    ]"#,
    )
    .unwrap();
    assert_eq!(
        values,
        vec![
            json!({"name":"计划.pdf","mime":"application/pdf","sizeBytes":"9007199254740993"}),
            json!({"name":"","mime":"","sizeBytes":"0"}),
        ]
    );
}
