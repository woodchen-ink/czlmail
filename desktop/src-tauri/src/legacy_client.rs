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

    /// Preserve legacy mailbox priority and pinned/received-at rank. Ties
    /// intentionally remain approximate; the unchanged UI finds the true ID.
    pub fn locate_cached(&self,db:&Connection,account:&str,email:&str,preferred:&str)
        ->Result<Option<Value>,Error>
    {
        let header=db.query_row(
            "SELECT e.received_at,EXISTS(SELECT 1 FROM email_keywords k
             WHERE k.account_id=e.account_id AND k.email_id=e.id AND k.keyword='$pinned')
             FROM emails e WHERE e.account_id=?1 AND e.id=?2",params![account,email],
             |r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional()?;
        let Some((received,pinned))=header else{return Ok(None);};
        let mut memberships=db.prepare_cached(
            "SELECT mailbox_id FROM email_mailboxes WHERE account_id=?1 AND email_id=?2")?;
        let memberships=memberships.query_map(params![account,email],|r|r.get::<_,String>(0))?
            .collect::<Result<Vec<_>,_>>()?;
        if memberships.is_empty(){return Ok(None);}
        let boxes=Cache::new(db)?.mailboxes(account)?;
        let kind=|id:&str|boxes.iter().find(|b|b.id==id).map(|b|b.kind.as_str());
        let selected=memberships.iter().find(|id|id.as_str()==preferred)
            .or_else(||memberships.iter().find(|id|kind(id)==Some("inbox")))
            .or_else(||memberships.iter().find(|id|!matches!(kind(id),Some("junk"|"trash"))))
            .unwrap_or(&memberships[0]);
        let rank:i64=db.query_row(
            "SELECT COUNT(*) FROM emails e JOIN email_mailboxes m ON m.account_id=e.account_id AND m.email_id=e.id
             WHERE e.account_id=?1 AND m.mailbox_id=?2 AND
             CASE ?4 WHEN 1 THEN e.received_at>?3 AND EXISTS
               (SELECT 1 FROM email_keywords k WHERE k.account_id=e.account_id AND k.email_id=e.id AND k.keyword='$pinned')
             ELSE e.received_at>?3 OR EXISTS
               (SELECT 1 FROM email_keywords k WHERE k.account_id=e.account_id AND k.email_id=e.id AND k.keyword='$pinned')
             END",params![account,selected,received,pinned],|r|r.get(0))?;
        Ok(Some(serde_json::json!({"mailboxId":selected,"index":rank})))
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

/// Native production candidate only. This Rust path has no renderer invoke
/// capability yet and returns no untrusted message bytes to its caller.
pub enum BodyFetchError {
    Route, Provider(WireError), Store(czlmail_core::mail_store::StoreError), Missing,
}

impl<H,R,F> AuthenticatedMailTransport for czlmail_core::native_jmap::NativeMailAdapter<'_,H,R,F>
where H:czlmail_core::native_jmap::BoundHttp,
    R:czlmail_core::native_jmap::ReconcileStore,
    F:Fn(&str)->Option<i64>,
{
    fn submit_email_set(
        &mut self, sign_in:&str, generation:u64, account:&str, wire:Value,
    ) -> Result<Vec<u8>,WireError> {
        self.email_set_ack(sign_in,generation,account,&wire)
    }
}

impl LegacyClient {
    /// Lazy original GetEmail body-fill counterpart; call only from a trusted
    /// native session, pass an audited inert HTML-to-text converter. The caller
    /// can subsequently reuse existing typed detail projection; no HTML is
    /// surfaced through this method and detached mode never uses it.
    pub fn populate_email_body<H,R,F>(
        &self,db:&mut Connection,gate:&SessionWriteGate,account:&str,email:&str,
        adapter:&mut czlmail_core::native_jmap::NativeMailAdapter<'_,H,R,F>,
        converter:&impl czlmail_core::mail_body::InertHtmlText,fetched_at:i64,
    ) -> Result<(),BodyFetchError>
    where H:czlmail_core::native_jmap::BoundHttp, R:czlmail_core::native_jmap::ReconcileStore,
        F:Fn(&str)->Option<i64>,
    {
        use czlmail_core::{split_id,mail_body::BodyRequest,mail_store::commit_body_batch};
        let RoutePlan::Ready {sign_in,generation,..}=self.sessions.route(account,0)
            else { return Err(BodyFetchError::Route); };
        if !gate.matches_route(account,generation) { return Err(BodyFetchError::Route); }
        // Check the same owned account and metadata first; no delegate can
        // initiate an unscoped request just by supplying an Email/get ID.
        Cache::new(db).map_err(|_| BodyFetchError::Store(czlmail_core::mail_store::StoreError::Schema))?;
        { let mut fill=NativeReadFill {adapter,writer:db,gate};
          fill.ensure_email_metadata(sign_in,generation,account,email).map_err(|_| BodyFetchError::Missing)?;
        }
        let fetched:Option<Option<i64>>=db.query_row(
            "SELECT body_fetched_at FROM emails WHERE account_id=?1 AND id=?2",
            params![account,email], |r| r.get(0),
        ).optional().map_err(|_| BodyFetchError::Store(czlmail_core::mail_store::StoreError::Sql))?;
        match fetched {
            None=>return Err(BodyFetchError::Missing),
            Some(_)=>{}
        }
        let ids=[email.to_owned()];
        let request=BodyRequest::new(split_id(account).1,&ids).map_err(BodyFetchError::Provider)?;
        let bodies=adapter.fetch_body(account,generation,&request,converter).map_err(BodyFetchError::Provider)?;
        if bodies.is_empty() { return Err(BodyFetchError::Missing); }
        commit_body_batch(db,gate,account,generation,bodies,fetched_at).map_err(BodyFetchError::Store)?;
        Ok(())
    }
}


/// Concrete owner-side counterpart to the original sparse history/GetEmail
/// fallback. The write connection points at the same owned cache as the
/// projection connection; the Rust app never discovers a path here.
pub struct NativeReadFill<'a,'n,H,R,F> {
    pub adapter:&'a mut czlmail_core::native_jmap::NativeMailAdapter<'n,H,R,F>,
    pub writer:&'a mut Connection,
    pub gate:&'a SessionWriteGate,
}

impl<H:czlmail_core::native_jmap::BoundHttp,R:czlmail_core::native_jmap::ReconcileStore,
    F:Fn(&str)->Option<i64>> NativeReadFill<'_,'_,H,R,F>
{
    fn budget(start:std::time::Instant,max:u64)->Result<u64,FillError> {
        let used=u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        max.checked_sub(used).filter(|remain| *remain>0).ok_or(FillError::Expired)
    }
    fn require_route(&self,sign_in:&str,generation:u64,account:&str)->Result<(),FillError> {
        if czlmail_core::split_id(account).0!=sign_in || !self.gate.matches_route(account,generation) {
            return Err(FillError::Refused);
        }
        Ok(())
    }
    fn fill_ids(
        &mut self, account:&str,generation:u64,ids:&[String],started:std::time::Instant,max:u64,
    )->Result<usize,FillError> {
        use czlmail_core::mail_store::{insert_missing_metadata,missing_metadata};
        let missing=missing_metadata(self.writer,self.gate,account,generation,ids)
            .map_err(|_| FillError::Refused)?;
        let mut rows=Vec::new();
        for batch in missing.chunks(self.adapter.metadata_batch()) {
            let got=self.adapter.get_uncached_metadata(account,generation,batch,Self::budget(started,max)?)
                .map_err(|e| if e==WireError::Stopped {FillError::Refused} else {FillError::Unavailable})?;
            rows.extend(got);
        }
        Self::budget(started,max)?;
        insert_missing_metadata(self.writer,self.gate,account,generation,rows).map_err(|_| FillError::Unavailable)
    }

    pub fn fill_history_page(&mut self,sign_in:&str,generation:u64,account:&str,
        mailbox:&str,offset:i64,limit:usize)->Result<(usize,usize,u64),FillError>{
        self.require_route(sign_in,generation,account)?;
        let started=std::time::Instant::now();
        let max=czlmail_core::native_jmap::REQUEST_TIMEOUT_MS;
        let (ids,total)=self.adapter.query_mail_history(account,generation,mailbox,offset,limit,Self::budget(started,max)?)
            .map_err(|e|if e==WireError::Stopped{FillError::Refused}else{FillError::Unavailable})?;
        let fetched=self.fill_ids(account,generation,&ids,started,max)?;
        Ok((ids.len(),fetched,total))
    }
    pub fn fill_scope(
        &mut self,sign_in:&str,generation:u64,account:&str,scope:czlmail_core::mail_fill::PageScope<'_>,
        offset:i64,limit:i64,max_ms:u64,
    )->Result<(),FillError> {
        self.require_route(sign_in,generation,account)?;
        let started=std::time::Instant::now();
        let max=max_ms.min(czlmail_core::native_jmap::REQUEST_TIMEOUT_MS);
        let limit=usize::try_from(limit).map_err(|_| FillError::Refused)?;
        let ids=self.adapter.query_mail_page(account,generation,scope,offset,limit,Self::budget(started,max)?)
            .map_err(|e| if e==WireError::Stopped {FillError::Refused} else {FillError::Unavailable})?;
        self.fill_ids(account,generation,&ids,started,max)?;
        Ok(())
    }
}

impl<H:czlmail_core::native_jmap::BoundHttp,R:czlmail_core::native_jmap::ReconcileStore,
    F:Fn(&str)->Option<i64>> LegacyReadFill for NativeReadFill<'_,'_,H,R,F>
{
    fn fill_mailbox_page(
        &mut self,sign_in:&str,generation:u64,account:&str,mailbox:&str,offset:i64,limit:i64,deadline_ms:u64,
    )->Result<(),FillError> {
        self.fill_scope(sign_in,generation,account,czlmail_core::mail_fill::PageScope::Mailbox(mailbox),
            offset,limit,deadline_ms)
    }
    fn ensure_email_metadata(
        &mut self,sign_in:&str,generation:u64,account:&str,email:&str,
    )->Result<(),FillError> {
        self.require_route(sign_in,generation,account)?;
        let max=czlmail_core::native_jmap::REQUEST_TIMEOUT_MS;
        self.fill_ids(account,generation,&[email.to_owned()],std::time::Instant::now(),max)?;
        // A well-formed Email/get can still say notFound. Only tell the
        // caller the row is ready if an existing scoped metadata row exists.
        let pending=czlmail_core::mail_store::missing_metadata(self.writer,self.gate,account,generation,
            &[email.to_owned()]).map_err(|_| FillError::Unavailable)?;
        if pending.is_empty() { Ok(()) } else { Err(FillError::Refused) }
    }
}


pub enum NativeStartupError {
    Session(SessionError), Store(czlmail_core::mail_store::StoreError), NoClient,
}
pub enum NativeRestoreState<P> {
    Pending(czlmail_core::session_lifecycle::Transition),
    Ready(NativeActiveSession<P>),
}
pub struct NativeActiveSession<P> {
    pub transport:czlmail_core::native_auth_client::AuthenticatedNative<P>,
    pub catalog:czlmail_core::session_catalog::SessionCatalog,
    pub write_gate:SessionWriteGate,
    pub push:czlmail_core::mail_push::PushLoop,
}
impl<P:czlmail_core::native_auth_client::NativeSecurePort> NativeActiveSession<P> {
    /// Returns account diff only after the original cache projection is
    /// written. Prune candidates remain advisory, not removals.
    pub fn update_resource(
        &mut self,db:&mut Connection,cached_accounts:&[String],now_ms:u64,unix:i64,
    )->Result<Option<czlmail_core::session_catalog::AccountDiff>,NativeStartupError> {
        use czlmail_core::mail_store::persist_session_accounts;
        let generation=self.catalog.generation();
        let Some(work)=self.catalog.begin_refresh(generation,now_ms).map_err(|_| NativeStartupError::NoClient)?
            else { return Ok(None); };
        let resource=match self.transport.probe_session() {
            Ok(resource)=>resource,
            Err(_)=>{
                let _=self.catalog.failed_refresh(work.ticket);
                return Err(NativeStartupError::NoClient);
            }
        };
        let endpoint=self.transport.session_endpoint();
        let gate=&self.write_gate;
        let diff=self.catalog.finish_refresh_with(work.ticket,resource,cached_accounts,|catalog,new_resource|
            persist_session_accounts(db,gate,catalog,endpoint,new_resource,unix))
            .map_err(|problem| match problem {
                czlmail_core::session_catalog::RefreshFailure::Store(error)=>NativeStartupError::Store(error),
                _=>NativeStartupError::NoClient,
            })?;
        Ok(Some(diff))
    }
}

impl LegacyClient {
    /// Startup binding for an explicitly owned future Rust app. Not called by
    /// the preview, bundled release, or old Go launcher. Never activates a
    /// principal-mismatched legacy cache or resets it silently.
    pub fn restore_native<K,F>(
        &mut self,db:&mut Connection,scope:&czlmail_core::profile_session::ProfileNamespace,
        allowed:&czlmail_core::native_oauth::ApprovedOrigins,sign_in:&str,
        keyring:&mut K,login:&mut czlmail_core::native_auth_client::NativeLogin<F>,
        now_ms:u64,unix:i64,owner:Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    )->Result<NativeRestoreState<F::Port>,NativeStartupError>
    where F:czlmail_core::native_auth_client::SecurePortFactory,
        K:czlmail_core::profile_session::SystemKeyring<Secret=czlmail_core::native_auth_client::SavedCredential>,
    {
        use czlmail_core::{mail_store::{cached_account_ids,persist_session_accounts},
            profile_session::restore_one,session_catalog::SessionCatalog};
        login.keyring_service=scope.keyring_service().to_owned();
        let restored=restore_one(&mut self.sessions,scope,allowed,sign_in,keyring,login)
            .map_err(NativeStartupError::Session)?;
        let Some(native)=restored.client else { return Ok(NativeRestoreState::Pending(restored.transition)); };
        let generation=restored.generation;
        let mut gate=SessionWriteGate::new(sign_in.to_owned(),generation);
        if let Some(owner)=owner { gate.attach_owner(owner); }
        let initialized=(|| {
            let ids=cached_account_ids(db).map_err(NativeStartupError::Store)?;
            let catalog=SessionCatalog::bootstrap(sign_in.to_owned(),generation,native.initial_resource,now_ms,&ids);
            persist_session_accounts(db,&gate,&catalog,native.transport.session_endpoint(),catalog.current(),unix)
                .map_err(NativeStartupError::Store)?;
            Ok::<_,NativeStartupError>(catalog)
        })();
        let catalog=match initialized {
            Ok(catalog)=>catalog,
            Err(error)=>{
                let _=self.sessions.finish_native_start(sign_in,generation,false);
                gate.stop();
                return Err(error);
            }
        };
        if !self.sessions.finish_native_start(sign_in,generation,true) {
            gate.stop();
            return Err(NativeStartupError::NoClient);
        }
        Ok(NativeRestoreState::Ready(NativeActiveSession {transport:native.transport,catalog,write_gate:gate,
            push:czlmail_core::mail_push::PushLoop::new(generation)}))
    }
}


impl<P:czlmail_core::native_auth_client::NativeSecurePort> NativeActiveSession<P> {
    pub fn catch_up_mail(
        &mut self,db:&mut Connection,reconcile:&mut impl czlmail_core::native_jmap::ReconcileStore,
        observer:&mut impl SyncObserver,decode_clock:impl Fn(&str)->Option<i64>,
    )->Vec<(String,SyncError)> {
        let mut ids=self.catalog.current().accounts.iter().filter(|(_,account)|
            account.account_capabilities.contains_key("urn:ietf:params:jmap:mail"))
            .map(|(server,account)|(!account.is_personal,czlmail_core::local_id(self.catalog.prefix(),server)))
            .collect::<Vec<_>>();
        ids.sort();
        let max=Some(self.catalog.current().max_objects_in_get().clamp(1,500));
        let mut adapter=czlmail_core::native_jmap::NativeMailAdapter::new(
            &mut self.catalog,&mut self.transport,reconcile,decode_clock);
        let mut outcome=Vec::new();
        for (_,account) in ids {
            if self.write_gate.is_stopped() { break; }
            let mut sync=MailCoordinator::new(db,&self.write_gate,&mut adapter,observer,max);
            if let Err(error)=sync.sync_mail(&account) { outcome.push((account,error)); }
        }
        outcome
    }

    pub fn accept_push_frame(
        &mut self,db:&mut Connection,reconcile:&mut impl czlmail_core::native_jmap::ReconcileStore,
        observer:&mut impl SyncObserver,serial:u64,frame:&[u8],decode_clock:impl Fn(&str)->Option<i64>,
    )->Result<Vec<(String,SyncError)>,czlmail_core::mail_push::PushError> {
        use czlmail_core::{mail_push::{PushError,notices},native_jmap::NativeMailAdapter};
        let generation=self.catalog.generation();
        self.push.allow_event(generation,serial)?;
        if self.write_gate.is_stopped() { return Err(PushError::Stale); }
        let work=notices(&mut self.catalog,generation,frame)?;
        let max=Some(self.catalog.current().max_objects_in_get().clamp(1,500));
        let mut adapter=NativeMailAdapter::new(&mut self.catalog,&mut self.transport,reconcile,decode_clock);
        let mut outcome=vec![];
        for notice in work {
            let mut sync=MailCoordinator::new(db,&self.write_gate,&mut adapter,observer,max);
            if let Err(error)=sync.sync_notice(&notice.account,notice.kind,&notice.state) {
                outcome.push((notice.account,error));
            }
        }
        Ok(outcome)
    }

    /// Retire cache/push authority before any teardown. The native owner
    /// separately cancels the actual secure socket and joins task ownership.
    pub fn retire_state(&mut self) -> Result<(),czlmail_core::mail_store::StoreError> {
        self.push.retire();
        self.write_gate.close_and_wait()
    }
}
