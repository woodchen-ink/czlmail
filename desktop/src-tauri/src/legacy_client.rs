//! Mailbox client application boundary for the full legacy frontend.
//! No invoke registration, DB discovery, login, provider, or OS adapter is
//! installed here. Give a connection only from the future trusted owner.
use crate::{detail, scoped, startup, summary, thread, SearchScope};
use czlmail_core::{Cache, Error, client_settings::{self,CommittedSettings,SettingsError,SettingsUpdate}, legacy_config::ConfigFile, session_lifecycle::{RoutePlan, SessionError, SessionSet}};
use czlmail_core::{
    mail_mutation::{Change, Mutation, MutationError, PlanError},
    mail_store::SessionWriteGate,
    mail_sync::{MailCoordinator, MailTransport, SyncError, SyncObserver, WireError},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(tag="method",content="args",deny_unknown_fields)]
pub enum LegacyRead {
    GetSessionStatus([(); 0]),
    ListSignIns([(); 0]),
    ListAccounts([(); 0]),
    GetSettings([(); 0]),
    ListMailboxes((String,)),
    ListEmails(String,String,i64,i64),
    ListUnified(String,i64,i64),
    GetEmail(String,String),
    SearchEmailsScoped(Box<SearchScope>,String,i64),
    ThreadEmails(String,String),
    LatestInThread(String,String),
}

pub struct LegacyClient { sessions: SessionSet }

/// The owner supplies an authenticated session-bound transport. No HTTP,
/// browser or keyring is installed by this source layer.
pub trait AuthenticatedMailTransport: MailTransport {
    fn submit_email_set(
        &mut self, sign_in: &str, generation: u64, account: &str, wire: Value,
    ) -> Result<Vec<u8>, WireError>;
}
pub enum MutationRun {
    NoChange,
    Reconciled,
    /// The provider accepted the request, so never retry the mutation merely
    /// because the cache has not yet caught up.
    AcknowledgedRefreshPending(SyncError),
}
pub enum MutationRunError {
    Plan(PlanError), SessionRetired, Transport(WireError), Reply(MutationError),
}

/// Trusted adapter controls timeout, owns the per-session transport, updates
/// the same account's cache through the v15 writer, and must cancel retired
/// generations. This port is intentionally not implemented by the preview.
pub trait LegacyReadFill {
    fn fill_mailbox_page(
        &mut self, sign_in: &str, generation: u64, account: &str, mailbox: &str,
        offset: i64, limit: i64, deadline_ms: u64,
    ) -> Result<(), FillError>;
    fn ensure_email_metadata(
        &mut self, sign_in: &str, generation: u64, account: &str, email: &str,
    ) -> Result<(), FillError>;
}
#[derive(Clone, Copy, Debug)]
pub enum FillError { Expired, Unavailable, Refused }

impl LegacyClient {
    pub fn recover_config(data: Option<&[u8]>) -> Result<Self,SessionError> {
        let config = ConfigFile::from_legacy_json(data).map_err(SessionError::InvalidConfig)?;
        Ok(Self {sessions:SessionSet::from_config(config)?})
    }
    pub fn sessions(&self) -> &SessionSet { &self.sessions }
    pub fn sessions_mut(&mut self) -> &mut SessionSet { &mut self.sessions }

    fn signs(&self) -> Vec<startup::SignIn<'_>> {
        let file = self.sessions.config_for_persistence();
        std::iter::once(("",&file.primary))
            .chain(file.sign_ins.iter().map(|s| (s.id.as_str(),&s.config)))
            .map(|(prefix,c)| startup::SignIn {
                prefix,endpoint:&c.session_endpoint,username:&c.username,server:&c.server_host,
            }).collect()
    }

    pub fn dispatch_cached(&self, db: &Connection, request: LegacyRead) -> Result<Value,Error> {
        if matches!(&request,LegacyRead::GetSessionStatus([])) {
            return serde_json::to_value(self.sessions.get_session_status()).map_err(|_| Error::Query);
        }
        let cache = Cache::new(db)?;
        let keys = match request {
            LegacyRead::GetSessionStatus([]) => return Err(Error::Query), // handled before store open
            LegacyRead::ListSignIns([]) => {
                let mut stmt = db.prepare_cached(
                    "SELECT id FROM accounts ORDER BY is_personal DESC,is_primary DESC,name",
                )?;
                let accounts = stmt.query_map([],|r| r.get::<_,String>(0))?
                    .collect::<Result<Vec<_>,_>>()?;
                return serde_json::to_value(self.sessions.list_sign_ins(&accounts)).map_err(|_| Error::Query);
            }
            LegacyRead::ListAccounts([]) => return startup::accounts_for(db,&self.signs()),
            LegacyRead::GetSettings([]) => return client_settings::read_settings(db).map_err(|_| Error::Query),
            LegacyRead::ListMailboxes((account,)) => {
                let list = cache.mailboxes(&account)?;
                if list.is_empty() { return Ok(Value::Null); }
                return serde_json::to_value(list).map_err(|_| Error::Query);
            }
            LegacyRead::ListEmails(account,mailbox,limit,offset) =>
                summary::mailbox_keys(db,&account,&mailbox,page_limit(limit),offset.max(0))?,
            LegacyRead::ListUnified(view,limit,offset) => cache.unified_keys(&view,limit,offset)?,
            LegacyRead::GetEmail(account,id) => return detail::read(db,account,id),
            LegacyRead::SearchEmailsScoped(scope,query,limit) => {
                let signs = self.signs();
                let routes = signs.iter().map(|s| (s.endpoint,s.prefix)).collect::<Vec<_>>();
                return scoped::local(db,&scope,&query,limit,&routes);
            }
            LegacyRead::ThreadEmails(account, id) => return thread::members(db,&account,&id),
            LegacyRead::LatestInThread(account, id) => return thread::latest(db,&account,&id),
        };
        if keys.is_empty() { return Ok(Value::Null); }
        summary::page(db,&keys)
    }

    /// A future trusted application binding may apply these exact allowlisted
    /// preferences and then schedule the returned effects. This is not a
    /// registered preview or native command.
    pub fn save_settings(
        &self, db: &mut Connection, update: SettingsUpdate, now_seconds: i64,
    ) -> Result<CommittedSettings,SettingsError> {
        client_settings::save_settings(db,update,now_seconds)
    }

    pub fn sync_mail_account(
        &self, db: &mut Connection, gate: &SessionWriteGate, account: &str,
        transport: &mut impl MailTransport, observer: &mut impl SyncObserver, max_objects: Option<usize>,
    ) -> Result<(),SyncError> {
        let RoutePlan::Ready {generation,..} = self.sessions.route(account,0) else {
            return Err(SyncError::WrongAccount);
        };
        if !gate.matches_route(account,generation) { return Err(WireError::Stopped.into()); }
        MailCoordinator::new(db,gate,transport,observer,max_objects).sync_mail(account)
    }

    pub fn apply_mail_change(
        &self, db: &mut Connection, gate: &SessionWriteGate, account: &str, change: Change<'_>,
        transport: &mut impl AuthenticatedMailTransport,
        observer: &mut impl SyncObserver, max_objects: Option<usize>,
    ) -> Result<MutationRun,MutationRunError> {
        let RoutePlan::Ready {sign_in,generation,..} = self.sessions.route(account,0) else {
            return Err(MutationRunError::Plan(PlanError::NotSignedIn));
        };
        if !gate.matches_route(account,generation) { return Err(MutationRunError::SessionRetired); }
        let Some(plan) = Mutation::plan(&self.sessions,account,change).map_err(MutationRunError::Plan)?
            else { return Ok(MutationRun::NoChange); };
        let bytes = transport.submit_email_set(sign_in,generation,account,plan.wire())
            .map_err(MutationRunError::Transport)?;
        let receipt = plan.accept(&bytes).map_err(MutationRunError::Reply)?;
        if !receipt.is_current(&self.sessions) || !gate.matches_route(account,generation) {
            return Ok(MutationRun::AcknowledgedRefreshPending(WireError::Stopped.into()));
        }
        match self.sync_mail_account(db,gate,receipt.account(),transport,observer,max_objects) {
            Ok(()) => Ok(MutationRun::Reconciled),
            Err(error) => Ok(MutationRun::AcknowledgedRefreshPending(error)),
        }
    }

    pub fn list_with_fill(
        &self, db: &Connection, fill: &mut impl LegacyReadFill,
        account: &str, mailbox: &str, limit: i64, offset: i64,
    ) -> Result<Value,Error> {
        Cache::new(db)?;
        let limit = page_limit(limit);
        let offset = offset.max(0);
        if matches!(coverage(db,account,mailbox), Ok(Some((local,total))) if local < total) {
            if let RoutePlan::Ready {sign_in,generation,..} = self.sessions.route(account,0) {
                // Go treats fill failure/timeout as advisory; read whatever is cached.
                let _ = fill.fill_mailbox_page(sign_in,generation,account,mailbox,offset,limit,10_000);
            }
        }
        self.dispatch_cached(db,LegacyRead::ListEmails(account.to_owned(),mailbox.to_owned(),limit,offset))
    }

    pub fn get_with_metadata_fallback(
        &self, db: &Connection, fill: &mut impl LegacyReadFill, account: &str, id: &str,
    ) -> Result<Value,Error> {
        Cache::new(db)?;
        let result = detail::read(db,account.to_owned(),id.to_owned());
        if matches!(&result,Err(Error::NotFound)) &&
            let RoutePlan::Ready {sign_in,generation,..} = self.sessions.route(account,0) &&
            fill.ensure_email_metadata(sign_in,generation,account,id).is_ok() {
            return detail::read(db,account.to_owned(),id.to_owned());
        }
        result
    }
}

fn page_limit(limit: i64) -> i64 { if (1..=200).contains(&limit) { limit } else { 50 } }
fn coverage(db: &Connection, account: &str, mailbox: &str) -> Result<Option<(i64,i64)>,Error> {
    Ok(db.query_row(
        "SELECT (SELECT COUNT(*) FROM email_mailboxes m
                 JOIN emails e ON (e.account_id,e.id)=(m.account_id,m.email_id)
                 WHERE m.account_id=b.account_id AND m.mailbox_id=b.id),b.total_emails
         FROM mailboxes b WHERE b.account_id=?1 AND b.id=?2",
        params![account,mailbox],|r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?)
}
