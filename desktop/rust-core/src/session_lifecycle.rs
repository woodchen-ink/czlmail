//! Go-compatible session state and route planning. Mutating methods change
//! only owned Rust memory and do not perform native or network operations.
use crate::{split_id, legacy_config::{ConfigError, ConfigFile, ConnectionConfig, CredentialKey, Reservation, simple_fold_equal}};
use serde::Serialize;

const RESTORE_MIN_MS: u64 = 5_000;
const RESTORE_MAX_MS: u64 = 300_000;
const ROUTE_WAIT_MS: u64 = 20_000;
const ROUTE_POLL_MS: u64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeEvidence {
    /// Only the trusted credential probe of the JMAP Session endpoint counts.
    /// An arbitrary JMAP method failure must not be classified as this probe.
    SessionStatus(u16),
    GatewayHasNoMailbox,
    OAuthRefreshRejected,
    MissingStoredCredential,
    TransportUnavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejection(&'static str);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeClass { Accepted, Reauthentication(Rejection), Retryable }

pub fn classify_probe(method: &str, evidence: ProbeEvidence) -> ProbeClass {
    match evidence {
        ProbeEvidence::SessionStatus(200) => ProbeClass::Accepted,
        ProbeEvidence::SessionStatus(401) => ProbeClass::Reauthentication(Rejection(if method == "oauth" {
            "2064 the mail server rejected the OAuth token (HTTP 401); sign in with an app password instead"
        } else {
            "2060 authentication failed: check the email address and app password (an SSO password will not work here)"
        })),
        ProbeEvidence::OAuthRefreshRejected => ProbeClass::Reauthentication(Rejection(
            "2065 sign-in expired: the stored token can no longer be renewed",
        )),
        ProbeEvidence::MissingStoredCredential => ProbeClass::Reauthentication(Rejection("2020 no stored credential")),
        _ => ProbeClass::Retryable,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    InvalidConfig(ConfigError), UnknownSignIn, NotConfigured, SignedOut,
    RestoreInProgress, IdentityAlreadyUsed, DifferentAccount,
    UnexpectedPrincipal, EpochExhausted, Stale,
}
impl SessionError {
    pub fn wire_code(self) -> Option<&'static str> {
        match self {
            Self::UnknownSignIn => Some("2021"),
            Self::IdentityAlreadyUsed => Some("2023"),
            Self::DifferentAccount => Some("2024"),
            Self::NotConfigured | Self::SignedOut | Self::Stale => Some("2002"),
            _ => None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatus {
    pub configured: bool,
    pub connected: bool,
    pub username: String,
    pub server: String,
    pub auth_method: String,
    pub sign_in_required: bool,
    pub sign_in_reason: &'static str,
    pub signed_out: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInInfo {
    pub id: String,
    pub primary: bool,
    pub server: String,
    pub username: String,
    pub auth_method: String,
    pub connected: bool,
    pub restoring: bool,
    pub signed_out: bool,
    pub sign_in_required: bool,
    pub sign_in_reason: &'static str,
    pub accounts: Vec<String>,
}

/// These tickets are native-only, not wire inputs. The state owner invalidates
/// them when a slot is removed, newly authorized, or signed out.
pub struct RestoreTicket { id: String, generation: u64 }
impl RestoreTicket { pub fn generation(&self)->u64 { self.generation } }
pub struct RestoreRequest { pub ticket: RestoreTicket, pub credential: CredentialKey }
pub struct InteractiveTicket { id: String, generation: u64 }
impl InteractiveTicket {
    pub fn sign_in(&self)->&str { &self.id }
    pub fn generation(&self)->u64 { self.generation }
}

impl InteractiveTicket { pub fn id(&self) -> &str { &self.id } }
pub enum RestoreOutcome {
    Established { server_username: String, sync_ready: bool },
    Retryable,
    Reauth(Rejection),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition { Stale, Connected, RetryAfterMs(u64), PauseForSignIn }
pub enum RoutePlan<'a> {
    Ready { sign_in: &'a str, server_account: &'a str, generation: u64 },
    AwaitRestore { remaining_ms: u64, poll_ms: u64 },
    NotSignedIn,
}
pub struct SignOutPlan {
    pub sign_in: String,
    pub clear_primary: bool,
    pub remove_credential: Option<CredentialKey>,
}
pub struct RemovePlan {
    pub sign_in: String,
    pub remove_credential: Option<CredentialKey>,
    pub primary_cleared: bool,
    /// The native adapter, not this core, decides and confirms cache cleanup.
    pub cache_namespace: String,
}

struct Slot {
    id: String,
    connected: bool,
    sync_ready: bool,
    restoring: Option<u64>,
    live_generation: Option<u64>,
    reason: Option<Rejection>,
    username: Option<String>,
    next_delay: u64,
}
impl Slot {
    fn new(id: String) -> Self {
        Self { id, connected: false, sync_ready: false, restoring: None, live_generation: None,
            reason: None, username: None, next_delay: RESTORE_MIN_MS }
    }
    fn reason(&self) -> &'static str { self.reason.map_or("", |reason| reason.0) }
    fn stop(&mut self) {
        self.connected = false;
        self.sync_ready = false;
        self.restoring = None;
        self.live_generation = None;
        self.username = None;
    }
    fn establish(&mut self, username: String, sync_ready: bool, generation: u64) {
        self.live_generation = Some(generation);
        self.connected = true;
        self.sync_ready = sync_ready;
        self.username = (!username.is_empty()).then_some(username);
        self.restoring = None;
        self.reason = None;
        self.next_delay = RESTORE_MIN_MS;
    }
}
struct Pending { id: String, generation: u64, reservation: Option<Reservation> }

pub struct SessionSet {
    saved: ConfigFile,
    slots: Vec<Slot>,
    pending: Vec<Pending>,
    serial: u64,
}
impl SessionSet {
    pub fn from_config(mut saved: ConfigFile) -> Result<Self, SessionError> {
        saved.routes_valid().map_err(SessionError::InvalidConfig)?;
        saved.settle_signed_out_primary();
        let slots = std::iter::once(Slot::new(String::new()))
            .chain(saved.sign_ins.iter().map(|s| Slot::new(s.id.clone()))).collect();
        Ok(Self { saved, slots, pending: vec![], serial: 0 })
    }
    pub fn config_for_persistence(&self) -> &ConfigFile { &self.saved }
    fn position(&self, id: &str) -> Result<usize, SessionError> {
        self.slots.iter().position(|s| s.id == id).ok_or(SessionError::UnknownSignIn)
    }
    fn next_serial(&mut self) -> Result<u64, SessionError> {
        self.serial = self.serial.checked_add(1).ok_or(SessionError::EpochExhausted)?;
        Ok(self.serial)
    }
    pub fn initial_restore_ids(&self) -> Vec<&str> {
        self.slots.iter().filter_map(|slot| {
            let cfg = self.saved.get(&slot.id)?;
            (!cfg.signed_out && cfg.configured()).then_some(slot.id.as_str())
        }).collect()
    }
    pub fn get_session_status(&self) -> SessionStatus {
        let slot = &self.slots[0];
        let cfg = &self.saved.primary;
        SessionStatus {
            configured: cfg.configured(), connected: slot.connected,
            username: slot.username.as_ref().unwrap_or(&cfg.username).clone(),
            server: cfg.server_host.clone(), auth_method: cfg.auth_method.clone(),
            sign_in_required: slot.reason.is_some(), sign_in_reason: slot.reason(),
            signed_out: cfg.signed_out,
        }
    }
    pub fn list_sign_ins(&self, cached_accounts: &[String]) -> Vec<SignInInfo> {
        self.slots.iter().filter_map(|slot| {
            let cfg = self.saved.get(&slot.id)?;
            if !cfg.configured() && !slot.connected { return None; }
            Some(SignInInfo {
                id: slot.id.clone(), primary: slot.id.is_empty(),
                server: cfg.server_host.clone(), auth_method: cfg.auth_method.clone(),
                username: slot.username.as_ref().unwrap_or(&cfg.username).clone(),
                connected: slot.connected, restoring: slot.restoring.is_some(), signed_out: cfg.signed_out,
                sign_in_required: slot.reason.is_some(), sign_in_reason: slot.reason(),
                accounts: cached_accounts.iter()
                    .filter(|id| split_id(id).0 == slot.id.as_str()).cloned().collect(),
            })
        }).collect()
    }
    pub fn begin_restore(&mut self, id: &str) -> Result<RestoreRequest, SessionError> {
        let index = self.position(id)?;
        let cfg = self.saved.get(id).ok_or(SessionError::UnknownSignIn)?;
        if cfg.signed_out { return Err(SessionError::SignedOut); }
        if self.slots[index].restoring.is_some() ||
            self.pending.iter().any(|p| p.id == id) {
            return Err(SessionError::RestoreInProgress);
        }
        let credential = cfg.credential_key(id).ok_or(SessionError::NotConfigured)?;
        let generation = self.next_serial()?;
        self.slots[index].restoring = Some(generation);
        Ok(RestoreRequest { ticket: RestoreTicket { id: id.to_owned(), generation }, credential })
    }
    pub fn complete_restore(&mut self, ticket: RestoreTicket, outcome: RestoreOutcome) -> Transition {
        let Ok(index) = self.position(&ticket.id) else { return Transition::Stale; };
        let slot = &mut self.slots[index];
        if slot.restoring != Some(ticket.generation) { return Transition::Stale; }
        slot.restoring = None;
        match outcome {
            RestoreOutcome::Established { server_username, sync_ready } => {
                slot.establish(server_username, sync_ready, ticket.generation);
                Transition::Connected
            }
            RestoreOutcome::Retryable => {
                if slot.connected { return Transition::Connected; }
                if slot.reason.is_some() { return Transition::PauseForSignIn; }
                let next = slot.next_delay;
                slot.next_delay = next.saturating_mul(2).min(RESTORE_MAX_MS);
                Transition::RetryAfterMs(next)
            }
            RestoreOutcome::Reauth(reason) => {
                slot.stop();
                slot.reason = Some(reason);
                Transition::PauseForSignIn
            }
        }
    }
    /// Only the selected native startup owner may publish a connected route
    /// after its account/cache-owner transaction succeeded.
    pub fn finish_native_start(&mut self,id:&str,generation:u64,ready:bool)->bool {
        let Ok(index)=self.position(id) else { return false; };
        let slot=&mut self.slots[index];
        if !slot.connected || slot.live_generation!=Some(generation) { return false; }
        if ready { slot.sync_ready=true; } else { slot.stop(); }
        true
    }

    pub fn route<'a>(&'a self, local_id: &'a str, elapsed_ms: u64) -> RoutePlan<'a> {
        let (sign_in, server_account) = split_id(local_id);
        if server_account.is_empty() { return RoutePlan::NotSignedIn; }
        let Ok(index) = self.position(sign_in) else { return RoutePlan::NotSignedIn; };
        let slot = &self.slots[index];
        if let Some(generation) = slot.live_generation.filter(|_| slot.connected && slot.sync_ready) {
            RoutePlan::Ready { sign_in, server_account, generation }
        } else if slot.restoring.is_some() && elapsed_ms < ROUTE_WAIT_MS {
            let remaining_ms = ROUTE_WAIT_MS - elapsed_ms;
            RoutePlan::AwaitRestore { remaining_ms, poll_ms: remaining_ms.min(ROUTE_POLL_MS) }
        } else {
            RoutePlan::NotSignedIn
        }
    }

    pub fn check_identity(
        &self, id: &str, new: bool, endpoint: &str, server_username: &str, typed_username: Option<&str>,
    ) -> Result<(), SessionError> {
        if server_username.is_empty() || endpoint.is_empty() {
            return Err(SessionError::UnexpectedPrincipal);
        }
        let matches = |cfg: &ConnectionConfig| {
            cfg.configured() && cfg.session_endpoint == endpoint &&
                (simple_fold_equal(&cfg.username, server_username) ||
                 typed_username.is_some_and(|value| !value.is_empty() && simple_fold_equal(&cfg.username, value)))
        };
        for slot in &self.slots {
            if slot.id != id && self.saved.get(&slot.id).is_some_and(&matches) {
                return Err(SessionError::IdentityAlreadyUsed);
            }
        }
        if !new && !id.is_empty() {
            let cfg = self.saved.get(id).ok_or(SessionError::UnknownSignIn)?;
            if cfg.configured() && !matches(cfg) { return Err(SessionError::DifferentAccount); }
        }
        Ok(())
    }

    /// None starts a new extra login (and reserves its ID); Some("") is
    /// primary reauthorization. A trusted owner must durably save cursor
    /// updates before starting any external login. This initiates no flow.
    pub fn begin_interactive(&mut self, id: Option<&str>) -> Result<InteractiveTicket, SessionError> {
        if let Some(id) = id { self.position(id)?; }
        let generation = self.next_serial()?;
        let (id, reservation) = match id {
            Some(id) => (id.to_owned(), None),
            None => {
                let reserved = self.saved.reserve_sign_in().map_err(SessionError::InvalidConfig)?;
                (reserved.id().to_owned(), Some(reserved))
            }
        };
        self.pending.retain(|p| p.id != id);
        if let Ok(index) = self.position(&id) { self.slots[index].restoring = None; }
        self.pending.push(Pending { id: id.clone(), generation, reservation });
        Ok(InteractiveTicket { id, generation })
    }

    pub fn cancel_interactive(&mut self, ticket: InteractiveTicket) {
        self.pending.retain(|p| p.id != ticket.id || p.generation != ticket.generation);
    }

    /// Build the exact old config record without publishing the route;
    /// the native owner can durably stage it and roll back on a vault error.
    pub fn plan_interactive_config(
        &self,ticket:&InteractiveTicket,mut config:ConnectionConfig,server_username:&str,
        typed_username:Option<&str>,
    )->Result<ConfigFile,SessionError> {
        let pending=self.pending.iter().find(|p| p.id==ticket.id && p.generation==ticket.generation)
            .ok_or(SessionError::Stale)?;
        if !config.configured() { return Err(SessionError::NotConfigured); }
        self.check_identity(&ticket.id,pending.reservation.is_some(),&config.session_endpoint,
            server_username,typed_username)?;
        config.signed_out=false;
        let mut planned=self.saved.clone();
        if let Some(reservation)=&pending.reservation {
            planned.add_reserved(reservation.clone(),config).map_err(SessionError::InvalidConfig)?;
        } else {
            planned.set_existing(&ticket.id,config).map_err(SessionError::InvalidConfig)?;
        }
        Ok(planned)
    }

    /// Trusted native adapter only; call after successful independent provider
    /// authentication and credential handling. This publishes only in-memory
    /// state. Persistence failures, rollback and side effects are the adapter's
    /// responsibilities and must be surfaced to the user, never faked.
    pub fn accept_interactive(
        &mut self, ticket: InteractiveTicket, mut config: ConnectionConfig, server_username: String,
        typed_username: Option<&str>, sync_ready: bool,
    ) -> Result<(), SessionError> {
        let index = self.pending.iter()
            .position(|p| p.id == ticket.id && p.generation == ticket.generation).ok_or(SessionError::Stale)?;
        let pending = self.pending.remove(index);
        if !config.configured() { return Err(SessionError::NotConfigured); }
        self.check_identity(
            &ticket.id, pending.reservation.is_some(), &config.session_endpoint, &server_username, typed_username,
        )?;
        config.signed_out = false;
        match pending.reservation {
            Some(reserved) => {
                self.saved.add_reserved(reserved, config).map_err(SessionError::InvalidConfig)?;
                let mut slot = Slot::new(ticket.id);
                slot.establish(server_username, sync_ready, ticket.generation);
                self.slots.push(slot);
            }
            None => {
                let index = self.position(&ticket.id)?;
                self.saved.set_existing(&ticket.id, config).map_err(SessionError::InvalidConfig)?;
                self.slots[index].establish(server_username, sync_ready, ticket.generation);
            }
        }
        Ok(())
    }

    /// Revoke local routing and describe which credential key the trusted
    /// adapter must remove. Never erase the cache during sign-out.
    pub fn plan_sign_out(&mut self, id: &str) -> Result<SignOutPlan, SessionError> {
        let index = self.position(id)?;
        let mut next = self.saved.get(id).cloned().ok_or(SessionError::UnknownSignIn)?;
        let credential = next.credential_key(id);
        let clear_primary = id.is_empty() && self.saved.sign_ins.is_empty();
        if clear_primary { next = ConnectionConfig::default(); }
        else { next.signed_out = true; }
        self.saved.set_existing(id, next).map_err(SessionError::InvalidConfig)?;
        self.slots[index] = Slot::new(id.to_owned());
        self.pending.retain(|p| p.id != id);
        Ok(SignOutPlan { sign_in: id.to_owned(), clear_primary, remove_credential: credential })
    }

    /// Additional sign-ins only. An actual removal needs separate consent and
    /// verified cache ownership; this method never removes on-disk records.
    pub fn plan_remove_extra(&mut self, id: &str) -> Result<RemovePlan, SessionError> {
        if id.is_empty() { return Err(SessionError::UnknownSignIn); }
        let index = self.position(id)?;
        let old = self.saved.remove_extra(id).ok_or(SessionError::UnknownSignIn)?;
        self.slots.remove(index);
        self.pending.retain(|p| p.id != id);
        let primary_cleared = self.saved.settle_signed_out_primary();
        if primary_cleared {
            self.slots[0] = Slot::new(String::new());
            self.pending.retain(|p| !p.id.is_empty());
        }
        Ok(RemovePlan {
            sign_in: id.to_owned(), remove_credential: old.credential_key(id),
            primary_cleared, cache_namespace: format!("{id}~"),
        })
    }
}
