//! Trusted owner plumbing for legacy profile and credential lifetime.
//! OS/path/credential/HTTP adapters are requirements, not a fallback. This
//! module cannot be constructed by the ordinary untrusted renderer.
use crate::{
    legacy_config::{ConfigFile, ConnectionConfig, CredentialKey, simple_fold_equal},
    native_oauth::ApprovedOrigins,
    session_lifecycle::{ProbeClass, ProbeEvidence, RestoreOutcome, SessionError, SessionSet, Transition, classify_probe},
};

pub const CONFIG_FILENAME: &str = "config.json";
pub const DATABASE_FILENAME: &str = "cache.db";

pub struct ProfileNamespace {
    application_id:String,
    directory_name:String,
}
impl ProfileNamespace {
    /// Only the trusted native startup owner supplies the existing test
    /// instance setting. Reject path separators and ambiguous Windows names.
    pub fn new(instance: Option<&str>) -> Result<Self,ProfileError> {
        let instance = instance.filter(|value| !value.is_empty());
        if let Some(name) = instance {
            if name.len()>48 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'-'|b'_')) {
                return Err(ProfileError::Namespace);
            }
            Ok(Self {application_id:format!("net.czl.mail.{name}"),directory_name:format!("czlmail-{name}")})
        } else {
            Ok(Self {application_id:"net.czl.mail".to_owned(),directory_name:"czlmail".to_owned()})
        }
    }
    pub fn single_instance_id(&self) -> &str { &self.application_id }
    pub fn directory_name(&self) -> &str { &self.directory_name }
    pub fn keyring_service(&self) -> &str { &self.directory_name }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ProfileError { Namespace, Ownership, Lock, Read, Decode, Write, Credential, Authorization }

/// Implement using the same verified profile directory handle and exclusive
/// profile lock for both files. No symlink/reparse or arbitrary frontend path
/// selection. No read/write of another runtime's profile during migration.
pub trait OwnedProfileFiles {
    fn read_owned_config(&mut self, profile: &ProfileNamespace) -> Result<Option<Vec<u8>>,ProfileError>;
    /// Durably replace the verified profile's config with owner-only
    /// permissions, without plaintext credential bytes or clobbering a
    /// concurrent owner. None means missing file, not a failed read.
    fn put_owned_config(&mut self, profile: &ProfileNamespace, bytes: &[u8]) -> Result<(),ProfileError>;
}

/// The implementation uses only the native system keyring. Opaque secrets
/// must not implement Debug/Serialize and are never returned to the renderer.
pub trait SystemKeyring {
    type Secret;
    fn get(&mut self, service: &str, key: &CredentialKey) -> Result<Option<Self::Secret>,ProfileError>;
    fn put(&mut self, service: &str, key: &CredentialKey, item: &Self::Secret) -> Result<(),ProfileError>;
    fn remove_if_present(&mut self, service: &str, key: &CredentialKey) -> Result<(),ProfileError>;
}

pub struct AuthorizedSession<C> {
    pub server_username:String,
    pub ready_for_sync:bool,
    pub approved_session_endpoint:String,
    pub client:C,
}

pub enum LoginFailure {
    Unavailable,
    /// Produced only by a trusted probe of the current session endpoint or
    /// by a confirmed OAuth token refresh rejection.
    Confirmed(ProbeEvidence),
}

pub trait LoginPort<Secret> {
    type Client;
    /// Authenticate to the already approved profile's explicit JMAP session
    /// endpoint only. The password/OAuth selection follows the saved config;
    /// no credential fallback or redirect to another origin is permitted.
    fn restore(
        &mut self, sign_in: &str, generation:u64, config: &ConnectionConfig, allowed: &ApprovedOrigins, secret: Secret,
    ) -> Result<AuthorizedSession<Self::Client>,LoginFailure>;
    /// Stop networking and wait for in-flight cache writers before cleanup.
    fn retire(&mut self, sign_in: &str);
}

pub struct Restored<C> { pub transition: Transition, pub generation:u64, pub client:Option<C> }

pub fn load_sessions(
    profile: &ProfileNamespace, files: &mut impl OwnedProfileFiles,
) -> Result<SessionSet,ProfileError> {
    let bytes = files.read_owned_config(profile)?;
    let config = ConfigFile::from_legacy_json(bytes.as_deref()).map_err(|_| ProfileError::Decode)?;
    SessionSet::from_config(config).map_err(|_| ProfileError::Decode)
}

pub fn save_sessions(
    sessions: &SessionSet, profile: &ProfileNamespace, files: &mut impl OwnedProfileFiles,
) -> Result<(),ProfileError> {
    let bytes = sessions.config_for_persistence().legacy_json().map_err(|_| ProfileError::Write)?;
    files.put_owned_config(profile,&bytes)
}

pub fn restore_one<K: SystemKeyring, P: LoginPort<K::Secret>>(
    sessions: &mut SessionSet, profile: &ProfileNamespace, allowed: &ApprovedOrigins,
    sign_in: &str, keyring: &mut K, port: &mut P,
) -> Result<Restored<P::Client>,SessionError> {
    let config = sessions.config_for_persistence().get(sign_in).cloned().ok_or(SessionError::UnknownSignIn)?;
    let attempt = sessions.begin_restore(sign_in)?;
    let generation=attempt.ticket.generation();
    let result = if allowed.endpoint(&config.session_endpoint).is_ok() {
        match keyring.get(profile.keyring_service(),&attempt.credential) {
            Ok(Some(secret)) => port.restore(sign_in,generation,&config,allowed,secret),
            Ok(None) => Err(LoginFailure::Confirmed(ProbeEvidence::MissingStoredCredential)),
            Err(_) => Err(LoginFailure::Unavailable),
        }
    } else {
        // Don't read any credential for an unapproved or malformed origin.
        Err(LoginFailure::Unavailable)
    };
    match result {
        Ok(session) => {
            if session.approved_session_endpoint != config.session_endpoint ||
                (config.auth_method!="password" && !config.username.is_empty() && !simple_fold_equal(&config.username,&session.server_username)) ||
                sessions.check_identity(sign_in,false,&session.approved_session_endpoint,
                    &session.server_username,(config.auth_method=="password").then_some(config.username.as_str())).is_err() {
                let transition = sessions.complete_restore(attempt.ticket,RestoreOutcome::Retryable);
                return Ok(Restored {transition,generation,client:None});
            }
            let transition = sessions.complete_restore(attempt.ticket,RestoreOutcome::Established {
                server_username:session.server_username,sync_ready:session.ready_for_sync,
            });
            let client = (transition==Transition::Connected).then_some(session.client);
            Ok(Restored {transition,generation,client})
        }
        Err(failure) => {
            let outcome = match failure {
                LoginFailure::Confirmed(evidence) => match classify_probe(if config.auth_method=="password" {"password"} else {"oauth"},evidence) {
                    ProbeClass::Reauthentication(reason) => RestoreOutcome::Reauth(reason),
                    _ => RestoreOutcome::Retryable,
                },
                LoginFailure::Unavailable => RestoreOutcome::Retryable,
            };
            let transition = sessions.complete_restore(attempt.ticket,outcome);
            Ok(Restored {transition,generation,client:None})
        }
    }
}

pub struct SignOutResult {
    pub file: Result<(),ProfileError>,
    pub keyring: Result<(),ProfileError>,
    pub primary_cleared: bool,
}
pub fn perform_sign_out<K: SystemKeyring, P: LoginPort<K::Secret>>(
    sessions: &mut SessionSet, profile: &ProfileNamespace, sign_in: &str,
    files:&mut impl OwnedProfileFiles, keyring:&mut K, port:&mut P,
) -> Result<SignOutResult,SessionError> {
    // Pure state revocation cancels stale tickets. A future native owner
    // must stop the connector before touching credentials or cache.
    let plan = sessions.plan_sign_out(sign_in)?;
    port.retire(sign_in);
    let file = save_sessions(sessions,profile,files);
    let keyring = plan.remove_credential.as_ref().map_or(Ok(()),|key|
        keyring.remove_if_present(profile.keyring_service(),key));
    // Go attempts config and keyring cleanup independently. Keep the failures
    // distinct and never report complete logout after either side failed.
    Ok(SignOutResult {file,keyring,primary_cleared:plan.clear_primary})
}
