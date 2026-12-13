//! Read only a single account-scoped row; never try a network or EML fallback.
use crate::summary;
use czlmail_core::{Error, MessageKey};
use regex::Regex;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::LazyLock;

fn legacy_duplicate(text: &str, html: &str) -> bool {
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)<(?:/[a-zA-Z]|!--|[a-zA-Z][a-zA-Z0-9]*(?:[\t\n\x0C\r ][^<>]*)?/?>)")
            .expect("static legacy HTML marker")
    });
    text == html && !MARKUP.is_match(html)
}

pub fn read(db: &Connection, account: String, id: String) -> Result<Value, Error> {
    let keys = [MessageKey {
        account_id: account,
        id,
    }];
    let mut page = summary::page(db, &keys)?;
    let item = page
        .as_array_mut()
        .and_then(|p| p.pop())
        .ok_or(Error::NotFound)?;
    let mut fields = match item {
        Value::Object(fields) => fields,
        _ => return Err(Error::Query),
    };
    // Only lists include attachment names and per-thread totals.
    fields.remove("attachmentNames");
    fields.insert("threadCount".into(), json!(0));
    fields.insert("draftCount".into(), json!(0));

    let mut stmt = db.prepare_cached(
        "SELECT e.cc_json,e.bcc_json,e.reply_to_json,e.blob_id,e.message_id,e.in_reply_to,
                e.attachments_json,e.body_text,e.body_html,e.body_fetched_at IS NOT NULL,
                e.list_unsubscribe,EXISTS(SELECT 1 FROM email_keywords k
                    WHERE k.account_id=e.account_id AND k.email_id=e.id AND k.keyword='$mdnsent')
         FROM emails e WHERE e.account_id=?1 AND e.id=?2",
    )?;
    let mut rows = stmt.query(params![keys[0].account_id, keys[0].id])?;
    let row = rows.next()?.ok_or(Error::NotFound)?;
    for (i, key) in [(0, "cc"), (1, "bcc"), (2, "replyTo"), (6, "attachments")] {
        let value: Value =
            serde_json::from_str(&row.get::<_, String>(i)?).map_err(|_| Error::Query)?;
        fields.insert(key.to_owned(), value);
    }
    for (i, key) in [(3, "blobId"), (4, "messageId"), (5, "inReplyTo")] {
        fields.insert(key.to_owned(), Value::String(row.get(i)?));
    }
    let text = row.get::<_, Option<String>>(7)?.unwrap_or_default();
    let mut html = row.get::<_, Option<String>>(8)?.unwrap_or_default();
    if legacy_duplicate(&text, &html) {
        html.clear();
    }
    fields.insert("bodyText".into(), Value::String(text));
    fields.insert("bodyHtml".into(), Value::String(html));
    fields.insert("bodyFetched".into(), Value::Bool(row.get(9)?));
    let unsubscribe = if let Some(value) = row.get::<_, Option<String>>(10)? {
        let mut metadata = json!({"http":"","mailto":"","oneClick":false,"receiptTo":""});
        if let Ok(Value::Object(saved)) = serde_json::from_str(&value) {
            for key in ["http", "mailto", "oneClick", "receiptTo"] {
                if let Some(v) = saved.get(key) {
                    metadata[key] = v.clone();
                }
            }
        }
        metadata
    } else {
        Value::Null
    };
    fields.insert("unsubscribe".into(), unsubscribe);
    fields.insert("mdnSent".into(), Value::Bool(row.get(11)?));
    Ok(Value::Object(fields))
}

#[test]
fn old_plain_text_bodies_are_not_html() {
    for s in [
        "one\ntwo",
        "a < b",
        "<name@example.invalid>",
        "<https://example.invalid>",
    ] {
        assert!(legacy_duplicate(s, s));
    }
    for s in ["<p>sample</p>", "start<br/>end", "<!-- test -->"] {
        assert!(!legacy_duplicate(s, s));
    }
    assert!(!legacy_duplicate("a", "b"));
}
