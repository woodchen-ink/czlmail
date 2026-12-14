//! Transactional v15 SQLite writer for authenticated future sync adapters.
//! Accepts only an already owned connection and an active session gate.
//! Never opens a path, creates/migrates a database, or executes automatically.
use crate::{Cache, Mailbox, split_id};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::sync::{RwLock, atomic::{AtomicBool, Ordering}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataKind { Mailbox, Email }
impl DataKind {
    pub fn wire_name(self) -> &'static str {
        match self { Self::Mailbox => "Mailbox", Self::Email => "Email" }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError { Stopped, Scope, Stale, Schema, Sql, Encode }
impl From<rusqlite::Error> for StoreError { fn from(_: rusqlite::Error) -> Self { Self::Sql } }

#[derive(Default, Serialize)]
pub struct Address {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub email: String,
}

/// Metadata only, never body text, body HTML, attachments, or trust flags.
#[derive(Default)]
pub struct EmailMetadata {
    pub id: String,
    pub blob_id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub sent_at: Option<i64>,
    pub received_at: i64,
    pub size: i64,
    pub preview: String,
    pub has_attachment: bool,
    pub signed: bool,
    /// None preserves the historic value; Some([]) explicitly clears it.
    pub attachment_names: Option<Vec<String>>,
    pub message_id: String,
    pub in_reply_to: String,
    pub mailbox_ids: Vec<String>,
    pub keywords: Vec<String>,
}

pub enum UpdatedRows { Mailboxes(Vec<Mailbox>), Emails(Vec<EmailMetadata>) }
impl UpdatedRows {
    pub fn kind(&self) -> DataKind {
        match self { Self::Mailboxes(_) => DataKind::Mailbox, Self::Emails(_) => DataKind::Email }
    }
}
pub struct CommitPage {
    pub before: String,
    pub after: String,
    pub rows: UpdatedRows,
    pub destroyed: Vec<String>,
    pub observed_at: i64,
}

/// One gate per authenticated session generation. Stop immediately rejects new
/// writes; close_and_wait also drains existing writes before cache removal.
/// The owner must not share the gate with a replacement session.
pub struct SessionWriteGate {
    sign_in: String,
    generation: u64,
    stopped: AtomicBool,
    writes: RwLock<()>,
}
impl SessionWriteGate {
    pub fn new(sign_in: String, generation: u64) -> Self {
        Self { sign_in, generation, stopped: AtomicBool::new(false), writes: RwLock::new(()) }
    }
    pub fn stop(&self) { self.stopped.store(true, Ordering::Release); }
    pub fn is_stopped(&self) -> bool { self.stopped.load(Ordering::Acquire) }
    pub fn close_and_wait(&self) -> Result<(), StoreError> {
        self.stop();
        let _guard = self.writes.write().map_err(|_| StoreError::Stopped)?;
        Ok(())
    }
    pub fn matches_route(&self, account: &str, generation: u64) -> bool {
        self.generation == generation && !self.is_stopped() && self.owns(account)
    }
    pub fn owns(&self, account: &str) -> bool {
        let (prefix, server) = split_id(account);
        prefix == self.sign_in.as_str() && jmap_id(server)
    }
    fn permit(&self, account: &str) -> Result<std::sync::RwLockReadGuard<'_, ()>, StoreError> {
        if !self.owns(account) { return Err(StoreError::Scope); }
        let guard = self.writes.read().map_err(|_| StoreError::Stopped)?;
        if self.is_stopped() { return Err(StoreError::Stopped); }
        Ok(guard)
    }
}

pub(crate) fn jmap_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-'|b'_'))
}

pub fn read_state(db: &Connection, account: &str, kind: DataKind) -> Result<String, StoreError> {
    let value = db.query_row(
        "SELECT state FROM sync_state WHERE account_id=?1 AND data_type=?2",
        params![account, kind.wire_name()], |r| r.get(0),
    ).optional()?;
    Ok(value.unwrap_or_default())
}

fn require_existing_account(db: &Connection, account: &str) -> Result<(), StoreError> {
    let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?)",
        [account], |r| r.get(0))?;
    if !exists { return Err(StoreError::Scope); }
    Ok(())
}

pub fn reset_state(
    db: &mut Connection, gate: &SessionWriteGate, account: &str,
    kind: DataKind, expected: &str,
) -> Result<(), StoreError> {
    let _permit = gate.permit(account)?;
    Cache::new(db).map_err(|_| StoreError::Schema)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_existing_account(&tx, account)?;
    if read_state(&tx, account, kind)? != expected { return Err(StoreError::Stale); }
    tx.execute("DELETE FROM sync_state WHERE account_id=?1 AND data_type=?2",
        params![account, kind.wire_name()])?;
    tx.commit()?;
    Ok(())
}

/// Compare-and-set verifies the previously observed state within the same
/// transaction. Deleting/upserting rows and advancing the cursor are atomic.
pub fn commit_page(
    db: &mut Connection, gate: &SessionWriteGate, account: &str, page: CommitPage,
) -> Result<(), StoreError> {
    let _permit = gate.permit(account)?;
    Cache::new(db).map_err(|_| StoreError::Schema)?;
    if page.after.is_empty() || page.destroyed.iter().any(|id| !jmap_id(id)) { return Err(StoreError::Scope); }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_existing_account(&tx, account)?;
    let kind = page.rows.kind();
    if read_state(&tx, account, kind)? != page.before { return Err(StoreError::Stale); }
    match page.rows {
        UpdatedRows::Mailboxes(rows) => {
            for row in rows { upsert_mailbox(&tx, account, row)?; }
            for id in page.destroyed {
                // Go does not delete email membership before Email/changes.
                tx.execute("DELETE FROM mailboxes WHERE account_id=?1 AND id=?2", params![account, id])?;
            }
        }
        UpdatedRows::Emails(rows) => {
            for row in rows { upsert_email(&tx, account, row)?; }
            for id in page.destroyed {
                tx.execute("DELETE FROM email_keywords WHERE account_id=?1 AND email_id=?2", params![account, id])?;
                tx.execute("DELETE FROM email_mailboxes WHERE account_id=?1 AND email_id=?2", params![account, id])?;
                tx.execute("DELETE FROM emails WHERE account_id=?1 AND id=?2", params![account, id])?;
            }
        }
    }
    tx.execute(
        "INSERT INTO sync_state(account_id,data_type,state,synced_at) VALUES (?1,?2,?3,?4)
         ON CONFLICT(account_id,data_type) DO UPDATE SET state=excluded.state,synced_at=excluded.synced_at",
        params![account, kind.wire_name(), page.after, page.observed_at],
    )?;
    tx.commit()?;
    Ok(())
}

fn upsert_mailbox(tx: &Transaction<'_>, account: &str, b: Mailbox) -> Result<(), StoreError> {
    if !jmap_id(&b.id) || (!b.parent_id.is_empty() && !jmap_id(&b.parent_id)) {
        return Err(StoreError::Scope);
    }
    let rights = serde_json::to_string(&b.my_rights).map_err(|_| StoreError::Encode)?;
    let parent = (!b.parent_id.is_empty()).then_some(&b.parent_id);
    tx.execute(
        "INSERT INTO mailboxes(account_id,id,parent_id,name,role,sort_order,total_emails,unread_emails,
           total_threads,unread_threads,my_rights,is_subscribed) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
         ON CONFLICT(account_id,id) DO UPDATE SET parent_id=excluded.parent_id,name=excluded.name,
           role=excluded.role,sort_order=excluded.sort_order,total_emails=excluded.total_emails,
           unread_emails=excluded.unread_emails,total_threads=excluded.total_threads,
           unread_threads=excluded.unread_threads,my_rights=excluded.my_rights,is_subscribed=excluded.is_subscribed",
        params![account,b.id,parent,b.name,b.role,b.sort_order,b.total_emails,b.unread_emails,
            b.total_threads,b.unread_threads,rights,b.is_subscribed],
    )?;
    Ok(())
}

fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map(|raw| raw.replace('&',"\\u0026")
        .replace('<',"\\u003c").replace('>',"\\u003e")
        .replace('\u{2028}',"\\u2028").replace('\u{2029}',"\\u2029"))
        .map_err(|_| StoreError::Encode)
}
fn upsert_email(tx: &Transaction<'_>, account: &str, e: EmailMetadata) -> Result<(), StoreError> {
    if !jmap_id(&e.id) || e.mailbox_ids.iter().any(|id| !jmap_id(id)) {
        return Err(StoreError::Scope);
    }
    let (from,to,cc,bcc,reply_to) = (
        encode(&e.from)?,encode(&e.to)?,encode(&e.cc)?,encode(&e.bcc)?,encode(&e.reply_to)?,
    );
    let names = e.attachment_names.as_ref().map(encode).transpose()?;
    tx.execute(
        "INSERT INTO emails(account_id,id,blob_id,thread_id,subject,from_json,to_json,cc_json,bcc_json,reply_to_json,
           sent_at,received_at,size,preview,has_attachment,message_id,in_reply_to,signed,attachment_names)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
         ON CONFLICT(account_id,id) DO UPDATE SET blob_id=excluded.blob_id,thread_id=excluded.thread_id,
           subject=excluded.subject,from_json=excluded.from_json,to_json=excluded.to_json,cc_json=excluded.cc_json,
           bcc_json=excluded.bcc_json,reply_to_json=excluded.reply_to_json,sent_at=excluded.sent_at,
           received_at=excluded.received_at,size=excluded.size,preview=excluded.preview,
           has_attachment=excluded.has_attachment,message_id=excluded.message_id,in_reply_to=excluded.in_reply_to,
           signed=excluded.signed,attachment_names=COALESCE(excluded.attachment_names,emails.attachment_names)",
        params![account,e.id,e.blob_id,e.thread_id,e.subject,from,to,cc,bcc,reply_to,e.sent_at,e.received_at,
            e.size,e.preview,e.has_attachment,e.message_id,e.in_reply_to,e.signed,names],
    )?;
    for (table, column, values) in [
        ("email_mailboxes","mailbox_id",e.mailbox_ids),
        ("email_keywords","keyword",e.keywords),
    ] {
        // SQL identifiers originate exclusively in the static table above.
        let delete = format!("DELETE FROM {table} WHERE account_id=?1 AND email_id=?2");
        let insert = format!("INSERT INTO {table}(account_id,email_id,{column}) VALUES (?1,?2,?3)");
        tx.execute(&delete, params![account,e.id])?;
        let mut stmt = tx.prepare_cached(&insert)?;
        for value in values { stmt.execute(params![account,e.id,value])?; }
    }
    Ok(())
}
