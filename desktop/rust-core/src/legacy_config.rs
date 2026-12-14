//! Legacy non-secret config.json codec. It never reads a user file, logs
//! identifiers, invokes a keyring, or embeds authentication credentials.
use serde::{Deserialize, Deserializer, Serialize};

fn null_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
fn is_false(value: &bool) -> bool { !*value }
fn is_zero(value: &i64) -> bool { *value == 0 }

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectionConfig {
    #[serde(deserialize_with = "null_default")]
    pub server_host: String,
    #[serde(deserialize_with = "null_default")]
    pub auth_method: String,
    #[serde(deserialize_with = "null_default")]
    pub issuer: String,
    #[serde(deserialize_with = "null_default")]
    pub session_endpoint: String,
    #[serde(deserialize_with = "null_default")]
    pub client_id: String,
    #[serde(deserialize_with = "null_default")]
    pub redirect_uri: String,
    pub scopes: Option<Vec<String>>,
    #[serde(deserialize_with = "null_default")]
    pub username: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_false")]
    pub signed_out: bool,
}

impl ConnectionConfig {
    pub fn configured(&self) -> bool {
        !self.session_endpoint.is_empty() && if self.auth_method == "password" {
            !self.username.is_empty()
        } else {
            !self.issuer.is_empty() && !self.client_id.is_empty()
        }
    }

    pub fn credential_key(&self, sign_in: &str) -> Option<CredentialKey> {
        if !self.configured() { return None; }
        if self.auth_method == "password" {
            Some(CredentialKey::Password(format!("password:{}|{}", self.session_endpoint, self.username)))
        } else if sign_in.is_empty() {
            Some(CredentialKey::OAuth(format!("oauth:{}", self.issuer)))
        } else {
            Some(CredentialKey::OAuth(format!("oauth:{sign_in}|{}", self.issuer)))
        }
    }
}

/// Selector only. No Debug/Serialize: keys may contain identifiers, but
/// actual credentials belong exclusively to a future native keyring port.
pub enum CredentialKey { Password(String), OAuth(String) }

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SavedSignIn {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(flatten)]
    pub config: ConnectionConfig,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ConfigFile {
    #[serde(flatten)]
    pub primary: ConnectionConfig,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SavedSignIn>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_zero")]
    pub last_sign_in: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError { Parse, Encode, InvalidSignInId, DuplicateSignInId, UnknownSignIn, SequenceExhausted }

/// Opaque reservation made by the allocator. Never reissue a failed ID.
#[derive(Clone)]
pub struct Reservation(String);
impl Reservation { pub fn id(&self) -> &str { &self.0 } }

impl ConfigFile {
    /// None denotes missing data, not an IO or permission failure; preserve
    /// that distinction when the trusted adapter supplies the bytes.
    pub fn from_legacy_json(data: Option<&[u8]>) -> Result<Self, ConfigError> {
        match data {
            None => Ok(Self::default()),
            Some(bytes) => {
                let file: Option<Self> = serde_json::from_slice(bytes).map_err(|_| ConfigError::Parse)?;
                Ok(file.unwrap_or_default())
            }
        }
    }
    pub fn legacy_json(&self) -> Result<Vec<u8>, ConfigError> {
        serde_json::to_vec_pretty(self).map_err(|_| ConfigError::Encode)
    }
    fn number(id: &str) -> Option<i64> { id.strip_prefix('s')?.parse::<i64>().ok() }

    pub(crate) fn routes_valid(&self) -> Result<(), ConfigError> {
        let mut seen = std::collections::HashSet::new();
        for saved in &self.sign_ins {
            let n = Self::number(&saved.id).ok_or(ConfigError::InvalidSignInId)?;
            if n < 2 || saved.id != format!("s{n}") {
                return Err(ConfigError::InvalidSignInId);
            }
            if !seen.insert(saved.id.as_str()) {
                return Err(ConfigError::DuplicateSignInId);
            }
        }
        Ok(())
    }
    pub fn reserve_sign_in(&mut self) -> Result<Reservation, ConfigError> {
        let floor = self.sign_ins.iter().filter_map(|s| Self::number(&s.id)).max().unwrap_or(1);
        let n = self.last_sign_in.max(1).max(floor).checked_add(1).ok_or(ConfigError::SequenceExhausted)?;
        self.last_sign_in = n;
        Ok(Reservation(format!("s{n}")))
    }
    pub fn get(&self, id: &str) -> Option<&ConnectionConfig> {
        if id.is_empty() { Some(&self.primary) }
        else { self.sign_ins.iter().find(|s| s.id == id).map(|s| &s.config) }
    }
    pub fn set_existing(&mut self, id: &str, config: ConnectionConfig) -> Result<(), ConfigError> {
        if id.is_empty() { self.primary = config; return Ok(()); }
        let item = self.sign_ins.iter_mut().find(|s| s.id == id).ok_or(ConfigError::UnknownSignIn)?;
        item.config = config;
        Ok(())
    }
    pub(crate) fn add_reserved(&mut self, reservation: Reservation, config: ConnectionConfig) -> Result<(), ConfigError> {
        let id = reservation.0;
        if Self::number(&id).is_none_or(|n| n > self.last_sign_in) {
            return Err(ConfigError::InvalidSignInId);
        }
        if self.get(&id).is_some() { return Err(ConfigError::DuplicateSignInId); }
        self.sign_ins.push(SavedSignIn { id, config });
        Ok(())
    }
    pub fn remove_extra(&mut self, id: &str) -> Option<ConnectionConfig> {
        let index = self.sign_ins.iter().position(|s| s.id == id)?;
        Some(self.sign_ins.remove(index).config)
    }
    pub fn settle_signed_out_primary(&mut self) -> bool {
        if self.sign_ins.is_empty() && self.primary.signed_out {
            self.primary = ConnectionConfig::default();
            return true;
        }
        false
    }
}

/// Deliberately no multi-rune expansion that would merge identities. Verify
/// unusual Unicode cases against the old Go simple folding before cutover.
pub(crate) fn simple_fold_equal(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            '\u{017f}' => 's',
            '\u{03c2}' => '\u{03c3}',
            _ => {
                let mut lower = c.to_lowercase();
                let first = lower.next().unwrap_or(c);
                if lower.next().is_none() { first } else { c }
            }
        }
    }
    a.chars().map(fold).eq(b.chars().map(fold))
}
