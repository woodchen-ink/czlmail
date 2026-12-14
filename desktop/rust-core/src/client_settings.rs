//! Exact allowlisted v15 UI preferences; never read credential, MCP, or
//! account-connection secret keys. No effects or write commands are registered.
use crate::Cache;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const BOOLS: &[(&str,bool)] = &[
    ("trustAddressBookSenders",true),("senderAvatars",true),("notifyMail",true),
    ("notifyEvents",true),("notifyTasks",true),("taskFlags",false),
    ("signatureSeparator",true),("readReceiptDefault",false),("warnEmptySubject",true),
    ("warnMissingAttachment",true),("meetingSuggestions",true),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsError { Schema, Read, Encode, Write }

fn string(db: &Connection, key: &str) -> Result<Option<String>,SettingsError> {
    db.query_row("SELECT value FROM app_settings WHERE key=?1",[key],|r| r.get(0))
        .optional().map_err(|_| SettingsError::Read)
}
fn stored_json<T: Serialize + serde::de::DeserializeOwned>(
    db: &Connection, key: &str, fallback: T,
) -> Value {
    let parsed: Option<Option<T>> = string(db,key).ok().flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok());
    match parsed {
        Some(v) => json!(v),
        None => json!(fallback),
    }
}

pub fn read_settings(db: &Connection) -> Result<Value,SettingsError> {
    Cache::new(db).map_err(|_| SettingsError::Schema)?;
    let mut fields = Map::new();
    for &(key, fallback) in BOOLS {
        let value = string(db,key)?.map_or(fallback,|raw| raw=="true");
        fields.insert(key.to_owned(),json!(value));
    }
    let read = string(db,"markRead").ok().flatten().filter(|s| !s.is_empty());
    fields.insert("markRead".to_owned(),json!(read.as_deref().unwrap_or("immediate")));
    fields.insert("defaultIdentities".to_owned(),
        stored_json(db,"defaultIdentities",BTreeMap::<String,String>::new()));
    let account = string(db,"defaultComposeAccount").ok().flatten().unwrap_or_default();
    fields.insert("defaultComposeAccount".to_owned(),json!(account));
    for key in ["mutedMailAccounts","unifiedExcludedAccounts"] {
        fields.insert(key.to_owned(),stored_json(db,key,Vec::<String>::new()));
    }
    fields.insert("smimeSigning".to_owned(),stored_json(db,"smimeSigning",BTreeMap::<String,SmimeChoice>::new()));
    Ok(Value::Object(fields))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SmimeChoice { pub thumbprint: String, pub auto: bool }

#[derive(Default, Deserialize)]
#[serde(default,rename_all="camelCase")]
pub struct SettingsUpdate {
    pub trust_address_book_senders: bool,
    pub sender_avatars: bool,
    pub notify_mail: bool,
    pub notify_events: bool,
    pub notify_tasks: bool,
    pub task_flags: bool,
    pub signature_separator: bool,
    pub read_receipt_default: bool,
    pub warn_empty_subject: bool,
    pub warn_missing_attachment: bool,
    pub meeting_suggestions: bool,
    pub mark_read: String,
    pub default_identities: Option<BTreeMap<String,String>>,
    pub default_compose_account: String,
    pub muted_mail_accounts: Option<Vec<String>>,
    pub unified_excluded_accounts: Option<Vec<String>>,
    pub smime_signing: Option<BTreeMap<String,SmimeChoice>>,
}

pub struct CommittedSettings {
    // These are explicit native follow-up intents, not granted capabilities.
    pub refresh_tray_unread: bool,
    pub emit_settings_changed: bool,
    pub enqueue_settings_sync: bool,
    pub recompute_reminders: bool,
}
fn stringify<T: Serialize>(value: &T) -> Result<String,SettingsError> {
    serde_json::to_string(value).map_err(|_| SettingsError::Encode)
}

/// Only a future trusted application owner may invoke this method.
/// All writes are in one transaction; on failure nothing is acknowledged.
/// Go writes some keys in separate transactions, so its partial-write error
/// behavior is intentionally not reproduced and needs migration review.
pub fn save_settings(
    db: &mut Connection, update: SettingsUpdate, now_seconds: i64,
) -> Result<CommittedSettings,SettingsError> {
    Cache::new(db).map_err(|_| SettingsError::Schema)?;
    let booleans = [
        update.trust_address_book_senders,update.sender_avatars,update.notify_mail,
        update.notify_events,update.notify_tasks,update.task_flags,update.signature_separator,
        update.read_receipt_default,update.warn_empty_subject,update.warn_missing_attachment,
        update.meeting_suggestions,
    ];
    let mut entries: Vec<(String,String)> = BOOLS.iter().zip(booleans)
        .map(|((key,_),on)| (key.to_string(),on.to_string())).collect();
    let read = match update.mark_read.as_str() {
        "delay" => "delay", "never" => "never", _ => "immediate",
    };
    entries.push(("markRead".to_owned(),read.to_owned()));
    entries.push(("defaultIdentities".to_owned(),stringify(&update.default_identities)?));
    entries.push(("defaultComposeAccount".to_owned(),update.default_compose_account));
    if let Some(signing) = update.smime_signing {
        let clean: BTreeMap<_,_> = signing.into_iter().filter_map(|(address,mut choice)| {
            let address = address.trim().to_lowercase();
            choice.thumbprint = choice.thumbprint.replace(' ',"").to_uppercase();
            (!address.is_empty() && !choice.thumbprint.is_empty()).then_some((address,choice))
        }).collect();
        entries.push(("smimeSigning".to_owned(),stringify(&clean)?));
    }
    entries.push(("mutedMailAccounts".to_owned(),stringify(&update.muted_mail_accounts.unwrap_or_default())?));
    entries.push(("unifiedExcludedAccounts".to_owned(),stringify(&update.unified_excluded_accounts.unwrap_or_default())?));

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_| SettingsError::Write)?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO app_settings(key,value,updated_at) VALUES (?1,?2,?3)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
        ).map_err(|_| SettingsError::Write)?;
        for (key,value) in entries {
            stmt.execute(params![key,value,now_seconds]).map_err(|_| SettingsError::Write)?;
        }
    }
    tx.commit().map_err(|_| SettingsError::Write)?;
    Ok(CommittedSettings {refresh_tray_unread:true,emit_settings_changed:true,
        enqueue_settings_sync:true,recompute_reminders:true})
}
