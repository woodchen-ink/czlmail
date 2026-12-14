//! Read-only startup projection for the deliberately synthetic host.
use crate::startup_caps::{capabilities, order_array};
use czlmail_core::{Error, split_id};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashMap};

#[derive(Clone, Copy)]
pub(super) struct SignIn<'a> {
    pub prefix: &'a str,
    pub endpoint: &'a str,
    pub username: &'a str,
    pub server: &'a str,
}

const PRIMARY: SignIn<'static> = SignIn {
    prefix: "",
    endpoint: "https://primary.example.invalid/jmap",
    username: "offline-fixture@primary.example.invalid",
    server: "primary.example.invalid",
};

pub(super) const SIGN_INS: [SignIn<'static>; 2] = [
    PRIMARY,
    SignIn {
        prefix: "s2",
        endpoint: "https://shared.example.invalid/jmap",
        username: "offline-fixture@shared.example.invalid",
        server: "shared.example.invalid",
    },
];

pub(super) fn status() -> Value {
    // configured selects the cached-data screen in the old Next page; this
    // fixture has no network/client, no stored credentials and cannot log in.
    json!({
        "configured": true,
        "connected": false,
        "username": PRIMARY.username,
        "server": PRIMARY.server,
        "authMethod": "",
        "signInRequired": false,
        "signInReason": "",
        "signedOut": false,
    })
}

pub(super) fn accounts(db: &Connection) -> Result<Value, Error> {
    accounts_for(db, &SIGN_INS)
}

/// Reuse the same merge and stable ranks, substituting a verified explicit
/// owned config only for the production-candidate runtime.
pub(super) fn accounts_for(db: &Connection, signs: &[SignIn<'_>]) -> Result<Value, Error> {
    let order: Option<String> = db
        .query_row(
            "SELECT value FROM app_settings WHERE key='accountOrder:list'",
            [],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or_default();
    let keys = order.as_deref().map(order_array).unwrap_or_default();
    let mut positions = HashMap::new();
    for (i, key) in keys.iter().enumerate() {
        positions.entry(key.as_str()).or_insert(i);
    }
    let rank = |key: &str, fallback: usize| {
        positions
            .get(key)
            .copied()
            .unwrap_or(positions.len() + fallback)
    };
    let mut stmt = db.prepare_cached(
        "SELECT id,name,is_personal,is_primary,account_capabilities
         FROM accounts ORDER BY is_personal DESC,is_primary DESC,name",
    )?;
    let mut rows = stmt.query([])?;
    let mut ranked = vec![];
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let personal = row.get::<_, i64>(2)? != 0;
        let primary = row.get::<_, i64>(3)? != 0;
        let (features, upstream) = capabilities(&row.get::<_, String>(4)?);
        let (prefix, server_id) = split_id(&id);
        let (group_rank, account_rank, host) = match signs
            .iter()
            .enumerate()
            .find(|(_, s)| s.prefix == prefix)
        {
            Some((index, s)) => (
                rank(&format!("{}#@{}", s.endpoint, s.username), index),
                rank(&format!("{}#{server_id}", s.endpoint), ranked.len()),
                s.server,
            ),
            None => (
                positions.len() + signs.len(),
                positions.len() + ranked.len(),
                "",
            ),
        };
        ranked.push((
            (group_rank, Reverse(personal), account_rank),
            json!({
                "id":id,"name":name,"isPersonal":personal,"signIn":prefix,"signInHost":host,
                "primary":primary,"features":features,"upstream":upstream,
            }),
        ));
    }
    if ranked.is_empty() {
        return Ok(Value::Null);
    }
    ranked.sort_by_key(|(order, _)| *order);
    Ok(Value::Array(
        ranked.into_iter().map(|(_, account)| account).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_features_recognize_old_lists_new_objects_and_unknown_capabilities() {
        assert_eq!(capabilities("").0["submission"], true);
        assert_eq!(capabilities("{}").0["contacts"], true);
        assert_eq!(capabilities("malformed").0["files"], true);
        let (old, upstream) = capabilities(
            r#"["urn:ietf:params:jmap:mail","urn:ietf:params:jmap:submission","https://czl.net/jmap/upstream"]"#,
        );
        assert!(upstream.is_none());
        assert_eq!(old["submission"], true);
        assert_eq!(old["maxDelayedSend"], 0);
        assert_eq!(old["contacts"], false);

        let (modern, status) = capabilities(
            r#"{"urn:ietf:params:jmap:submission":{"maxDelayedSend":2592000},
                "urn:ietf:params:jmap:calendars":{},
                "urn:ietf:params:jmap:calendars:parse":{},
                "urn:ietf:params:jmap:contacts:parse":{},
                "https://czl.net/jmap/upstream":{"kind":"imap","status":"syncing","initialSync":{"done":4,"total":10}}}"#,
        );
        assert_eq!(modern["maxDelayedSend"], 2592000);
        assert_eq!(modern["calendarParse"], true);
        assert_eq!(modern["contactParse"], false);
        assert_eq!(json!(status)["initialSync"]["done"], 4);
        let (_, damaged) = capabilities(r#"{"https://czl.net/jmap/upstream":{"initialSync":2}}"#);
        assert_eq!(json!(damaged)["initialSync"], Value::Null);
    }

    #[test]
    fn saved_sign_in_rank_precedes_personal_then_account_rank() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("sample.sql")).unwrap();
        db.execute_batch(
            r#"
            INSERT INTO accounts (id,name,is_personal,is_primary,updated_at) VALUES
                ('s2~p','Another personal',1,1,0),
                ('orphan~a','Cache-only unknown sign-in',1,0,0),
                ('z','Another personal',1,0,0),
                ('sh','Another shared',0,1,0);
            INSERT INTO app_settings (key,value) VALUES
                ('accountOrder:list','["https://shared.example.invalid/jmap#@offline-fixture@shared.example.invalid",
                "https://shared.example.invalid/jmap#c","https://primary.example.invalid/jmap#sh",
                "https://primary.example.invalid/jmap#z","https://primary.example.invalid/jmap#z"]');
            PRAGMA query_only=1;
            "#,
        )
        .unwrap();
        let list = accounts(&db).unwrap();
        let ids: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["s2~p", "s2~c", "z", "c", "sh", "orphan~a"]);
        assert_eq!(list[0]["signInHost"], "shared.example.invalid");
        assert_eq!(list[5]["signInHost"], "");
    }

    #[test]
    fn empty_cache_has_nil_list() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE accounts (id, name, is_personal, is_primary, account_capabilities);
             CREATE TABLE app_settings (key,value);",
        )
        .unwrap();
        assert_eq!(accounts(&db).unwrap(), Value::Null);
    }
}
