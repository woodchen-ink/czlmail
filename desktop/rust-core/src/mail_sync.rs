//! Incremental JMAP mail metadata coordinator. Core owns transaction ordering,
//! not authentication, session discovery, HTTP, or native store opening.
use crate::{Mailbox, split_id, mail_store::{
    CommitPage, DataKind, EmailMetadata, SessionWriteGate, StoreError, UpdatedRows,
    commit_page, jmap_id, read_state, reset_state,
}};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::HashSet;

const MAIL_CAPABILITY: &str = "urn:ietf:params:jmap:mail";
const CORE_CAPABILITY: &str = "urn:ietf:params:jmap:core";
const BOOTSTRAP_WINDOW: usize = 500;
const DEFAULT_MAX_OBJECTS: usize = 100;
const META: &[&str] = &[
    "id","blobId","threadId","mailboxIds","keywords","size","receivedAt","sentAt",
    "from","to","cc","bcc","replyTo","subject","preview","hasAttachment","messageId","inReplyTo","bodyStructure",
];
const PARTS: &[&str] = &["type","disposition","name"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError { Stopped, Unavailable, Unauthorized, CannotCalculateChanges, Unexpected }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError { Store(StoreError), Wire(WireError), WrongAccount, InvalidCursor, InvalidRow }
impl From<StoreError> for SyncError { fn from(error: StoreError) -> Self { Self::Store(error) } }
impl From<WireError> for SyncError { fn from(error: WireError) -> Self { Self::Wire(error) } }

pub struct Changes {
    pub account: String,
    pub old_state: String,
    pub new_state: String,
    pub has_more: bool,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
}

pub struct MailboxGet { pub account: String, pub state: String, pub rows: Vec<Mailbox> }
pub struct EmailGet { pub account: String, pub state: String, pub rows: Vec<EmailMetadata> }

/// Exactly the local-read mail JMAP operations emitted by the legacy syncer.
/// The adapter binds these inputs to an already authenticated and pinned
/// session; it must not choose a server/account from arbitrary UI strings.
pub enum MailRead<'a> {
    Changes { kind: DataKind, account: &'a str, since: &'a str, limit: usize },
    Mailboxes { account: &'a str, ids: Option<&'a [String]> },
    Emails { account: &'a str, ids: &'a [String] },
    BootstrapEmails { account: &'a str },
}

impl MailRead<'_> {
    pub fn wire(&self) -> Value {
        let calls = match self {
            Self::Changes { kind: DataKind::Mailbox, account, since, .. } => json!([
                ["Mailbox/changes", {"accountId":account,"sinceState":since}, "changes"],
            ]),
            Self::Changes { kind: DataKind::Email, account, since, limit } => json!([
                ["Email/changes", {"accountId":account,"sinceState":since,"maxChanges":limit}, "changes"],
            ]),
            Self::Mailboxes { account, ids: None } => json!([
                ["Mailbox/get", {"accountId":account}, "get"],
            ]),
            Self::Mailboxes { account, ids: Some(ids) } => json!([
                ["Mailbox/get", {"accountId":account,"ids":ids}, "get"],
            ]),
            Self::Emails { account, ids } => json!([
                ["Email/get", {"accountId":account,"ids":ids,"properties":META,"bodyProperties":PARTS}, "get"],
            ]),
            Self::BootstrapEmails { account } => json!([
                ["Email/query", {"accountId":account,"sort":[{"property":"receivedAt","isAscending":false}],"limit":BOOTSTRAP_WINDOW}, "query"],
                ["Email/get", {"accountId":account,"#ids":{"resultOf":"query","name":"Email/query","path":"/ids"},
                    "properties":META,"bodyProperties":PARTS}, "get"],
            ]),
        };
        json!({"using":[CORE_CAPABILITY,MAIL_CAPABILITY],"methodCalls":calls})
    }
}
pub enum MailReply { Changes(Changes), Mailboxes(MailboxGet), Emails(EmailGet) }

pub trait MailTransport {
    /// Validate method and invocation IDs (bootstrap has two responses), and
    /// decode only bounded metadata to the corresponding typed reply. No
    /// provider or implementation is included or registered by this module.
    fn read(&mut self, request: MailRead<'_>) -> Result<MailReply, WireError>;

    /// Best-effort legacy rebootstrap reconciliation, owned by the same
    /// authenticated session and transaction policy. The caller cannot infer
    /// any reconciliation succeeded from this method merely being requested.
    fn reconcile_after_expired_email_state(&mut self, local_account: &str) -> Result<(), WireError>;
}

pub trait SyncObserver {
    fn unix_seconds(&mut self) -> i64;
    fn new_mail_committed(&mut self, local_account: &str, new_ids: &[String]);
    fn mail_round_committed(&mut self, local_account: &str);
    fn reconcile_failed(&mut self, local_account: &str, error: WireError);
}

pub struct MailCoordinator<'a, T, O> {
    database: &'a mut Connection,
    gate: &'a SessionWriteGate,
    transport: &'a mut T,
    observer: &'a mut O,
    max_objects: usize,
}
impl<'a, T: MailTransport, O: SyncObserver> MailCoordinator<'a, T, O> {
    pub fn new(
        database: &'a mut Connection, gate: &'a SessionWriteGate,
        transport: &'a mut T, observer: &'a mut O, max_objects: Option<usize>,
    ) -> Self {
        Self { database, gate, transport, observer,
            max_objects: max_objects.filter(|v| *v > 0).unwrap_or(DEFAULT_MAX_OBJECTS) }
    }

    pub fn sync_mail(&mut self, account: &str) -> Result<(), SyncError> {
        if !self.gate.owns(account) { return Err(SyncError::WrongAccount); }
        self.ensure_active()?;
        let (_, server) = split_id(account);
        self.sync_kind(account, server, DataKind::Mailbox)?;
        self.sync_kind(account, server, DataKind::Email)?;
        self.ensure_active()?;
        self.observer.mail_round_committed(account);
        Ok(())
    }

    /// Apply a validated push hint only when it differs from the local
    /// committed cursor; never advance state from an EventSource payload.
    pub fn sync_notice(&mut self,account:&str,kind:DataKind,remote_state:&str)
        ->Result<bool,SyncError>
    {
        if !self.gate.owns(account) { return Err(SyncError::WrongAccount); }
        self.ensure_active()?;
        if remote_state.is_empty() ||
            read_state(self.database,account,kind)?==remote_state { return Ok(false); }
        self.sync_kind(account,split_id(account).1,kind)?;
        self.ensure_active()?;
        self.observer.mail_round_committed(account);
        Ok(true)
    }

    fn ensure_active(&self) -> Result<(), SyncError> {
        if self.gate.is_stopped() { Err(WireError::Stopped.into()) } else { Ok(()) }
    }
    fn read(&mut self, request: MailRead<'_>) -> Result<MailReply, SyncError> {
        self.ensure_active()?;
        Ok(self.transport.read(request)?)
    }
    fn bootstrap(&mut self, account: &str, server: &str, kind: DataKind) -> Result<(), SyncError> {
        let (state, rows) = match (kind, self.read(match kind {
            DataKind::Mailbox => MailRead::Mailboxes { account:server, ids:None },
            DataKind::Email => MailRead::BootstrapEmails { account:server },
        })?) {
            (DataKind::Mailbox, MailReply::Mailboxes(got)) if got.account == server =>
                (got.state, UpdatedRows::Mailboxes(got.rows)),
            (DataKind::Email, MailReply::Emails(got)) if got.account == server =>
                (got.state, UpdatedRows::Emails(got.rows)),
            _ => return Err(WireError::Unexpected.into()),
        };
        let observed_at = self.observer.unix_seconds();
        Ok(commit_page(self.database, self.gate, account, CommitPage {
            before:String::new(), after:state, rows, destroyed:vec![], observed_at,
        })?)
    }

    fn sync_kind(&mut self, account: &str, server: &str, kind: DataKind) -> Result<(), SyncError> {
        let mut state = read_state(self.database, account, kind)?;
        if state.is_empty() { return self.bootstrap(account, server, kind); }
        loop {
            let changes = match self.read(MailRead::Changes {
                kind, account:server, since:&state, limit:self.max_objects,
            }) {
                Ok(MailReply::Changes(changes)) => changes,
                Err(SyncError::Wire(WireError::CannotCalculateChanges)) => {
                    reset_state(self.database, self.gate, account, kind, &state)?;
                    self.bootstrap(account, server, kind)?;
                    if kind == DataKind::Email {
                        self.ensure_active()?;
                        if let Err(error) = self.transport.reconcile_after_expired_email_state(account) {
                            self.observer.reconcile_failed(account, error);
                        }
                    }
                    return Ok(());
                }
                Ok(_) => return Err(WireError::Unexpected.into()),
                Err(error) => return Err(error),
            };
            if changes.account != server { return Err(SyncError::WrongAccount); }
            if changes.old_state != state || changes.new_state.is_empty() ||
                (changes.has_more && changes.new_state == state) {
                return Err(SyncError::InvalidCursor);
            }
            let mut new_ids = vec![];
            let rows = match kind {
                DataKind::Mailbox => {
                    let ids = changes.created.into_iter().chain(changes.updated).collect::<Vec<_>>();
                    UpdatedRows::Mailboxes(self.get_mailboxes(server, &ids)?)
                }
                DataKind::Email => {
                    let mut created = self.get_emails(server, &changes.created)?;
                    new_ids = created.iter().map(|row| row.id.clone()).collect();
                    created.extend(self.get_emails(server, &changes.updated)?);
                    UpdatedRows::Emails(created)
                }
            };
            let after = changes.new_state;
            let observed_at = self.observer.unix_seconds();
            commit_page(self.database, self.gate, account, CommitPage {
                before:state, after:after.clone(), rows, destroyed:changes.destroyed, observed_at,
            })?;
            self.ensure_active()?;
            if !new_ids.is_empty() { self.observer.new_mail_committed(account, &new_ids); }
            // Legacy mailbox sync consumes one changes response. Email
            // accumulates all pages and only emits after each commit.
            if kind != DataKind::Email || !changes.has_more { return Ok(()); }
            state = after;
        }
    }

    fn get_mailboxes(&mut self, server: &str, ids: &[String]) -> Result<Vec<Mailbox>, SyncError> {
        let mut rows = vec![];
        for batch in ids.chunks(self.max_objects) {
            let MailReply::Mailboxes(got) = self.read(MailRead::Mailboxes {account:server,ids:Some(batch)})?
                else { return Err(WireError::Unexpected.into()); };
            verify_rows(server, &got.account, batch, got.rows.iter().map(|r| r.id.as_str()))?;
            rows.extend(got.rows);
        }
        Ok(rows)
    }
    fn get_emails(&mut self, server: &str, ids: &[String]) -> Result<Vec<EmailMetadata>, SyncError> {
        let mut rows = vec![];
        for batch in ids.chunks(self.max_objects) {
            let MailReply::Emails(got) = self.read(MailRead::Emails {account:server,ids:batch})?
                else { return Err(WireError::Unexpected.into()); };
            verify_rows(server, &got.account, batch, got.rows.iter().map(|r| r.id.as_str()))?;
            rows.extend(got.rows);
        }
        Ok(rows)
    }
}

fn verify_rows<'a>(
    expected_account: &str, actual_account: &str, requested: &[String], rows: impl Iterator<Item=&'a str>,
) -> Result<(), SyncError> {
    if expected_account != actual_account { return Err(SyncError::WrongAccount); }
    let allowed = requested.iter().map(String::as_str).collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    for id in rows {
        if !jmap_id(id) || !allowed.contains(id) || !seen.insert(id) { return Err(SyncError::InvalidRow); }
    }
    // A response may omit vanished IDs; legacy fetch receives only found rows.
    Ok(())
}
