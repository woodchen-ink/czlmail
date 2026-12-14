//! Account-scoped Go-style mail mutation plans. This crate contains no
//! transport, authority grant, UI registration, or implicit cache mutation.
use crate::{mail_store::jmap_id, session_lifecycle::{RoutePlan, SessionSet}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const CORE: &str = "urn:ietf:params:jmap:core";
const MAIL: &str = "urn:ietf:params:jmap:mail";
const MAX_ACK: usize = 2 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError { NotSignedIn, InvalidId, EmptyTarget, InvalidKeyword }

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Placement {
    pub id: String,
    pub mailbox_ids: Vec<String>,
    pub junk: bool,
    pub not_junk: bool,
}
pub enum Change<'a> {
    Read { ids: &'a [String], enabled: bool },
    Flag { ids: &'a [String], enabled: bool },
    Pin { ids: &'a [String], enabled: bool },
    Keywords { ids: &'a [String], changes: &'a BTreeMap<String,bool> },
    Move { ids: &'a [String], mailbox: &'a str },
    Junk { ids: &'a [String], mailbox: &'a str, junk: bool },
    Restore(&'a [Placement]),
}

pub struct Mutation {
    local_account: String,
    server_account: String,
    generation: u64,
    updates: BTreeMap<String, Map<String, Value>>,
}
fn keyword_value(enabled: bool) -> Value { if enabled { Value::Bool(true) } else { Value::Null } }
fn safe_keyword(keyword: &str) -> bool {
    // Original UI labels are nonempty and exclude whitespace/specials. Reject
    // slash/tilde here until legacy JSON Pointer handling is differentially
    // verified, rather than permitting an unintended patch path.
    !keyword.is_empty() && keyword.bytes().all(|c| c.is_ascii_graphic() &&
        !b"()[]{}%*\"\\/~".contains(&c))
}
fn validate_ids(ids: &[String]) -> Result<(),PlanError> {
    if ids.iter().any(|id| !jmap_id(id)) { Err(PlanError::InvalidId) } else { Ok(()) }
}
fn patch_all(ids: &[String], patch: Map<String,Value>) -> Result<BTreeMap<String, Map<String, Value>>, PlanError> {
    validate_ids(ids)?;
    Ok(ids.iter().map(|id| (id.clone(),patch.clone())).collect())
}
fn move_patch(mailbox: &str) -> Result<Map<String,Value>,PlanError> {
    if mailbox.is_empty() { return Err(PlanError::EmptyTarget); }
    if !jmap_id(mailbox) { return Err(PlanError::InvalidId); }
    let mut membership = Map::new();
    membership.insert(mailbox.to_owned(),Value::Bool(true));
    Ok(Map::from_iter([("mailboxIds".to_owned(),Value::Object(membership))]))
}

impl Mutation {
    pub fn plan(
        sessions: &SessionSet, local_account: &str, change: Change<'_>,
    ) -> Result<Option<Self>,PlanError> {
        // The Go API routes before executing even a no-op.
        let RoutePlan::Ready { server_account, generation, .. } = sessions.route(local_account,0) else {
            return Err(PlanError::NotSignedIn);
        };
        if !jmap_id(server_account) { return Err(PlanError::InvalidId); }
        let updates = match change {
            Change::Read { ids,enabled } => patch_all(ids,Map::from_iter([
                ("keywords/$seen".to_owned(),keyword_value(enabled)),
            ]))?,
            Change::Flag { ids,enabled } => patch_all(ids,Map::from_iter([
                ("keywords/$flagged".to_owned(),keyword_value(enabled)),
            ]))?,
            Change::Pin { ids,enabled } => patch_all(ids,Map::from_iter([
                ("keywords/$pinned".to_owned(),keyword_value(enabled)),
            ]))?,
            Change::Keywords { ids,changes } => {
                if ids.is_empty() || changes.is_empty() { return Ok(None); }
                if changes.keys().any(|key| !safe_keyword(key)) { return Err(PlanError::InvalidKeyword); }
                let patch = changes.iter().map(|(key, yes)| (format!("keywords/{key}"),keyword_value(*yes))).collect();
                patch_all(ids,patch)?
            }
            Change::Move { ids,mailbox } => {
                if ids.is_empty() { return Ok(None); }
                patch_all(ids,move_patch(mailbox)?)?
            }
            Change::Junk { ids,mailbox,junk } => {
                if ids.is_empty() { return Ok(None); }
                let mut patch = move_patch(mailbox)?;
                patch.insert("keywords/$junk".to_owned(),keyword_value(junk));
                patch.insert("keywords/$notjunk".to_owned(),keyword_value(!junk));
                patch_all(ids,patch)?
            }
            Change::Restore(placements) => {
                let mut updates = BTreeMap::new();
                for p in placements {
                    if p.id.is_empty() || p.mailbox_ids.is_empty() { continue; }
                    if !jmap_id(&p.id) { return Err(PlanError::InvalidId); }
                    validate_ids(&p.mailbox_ids)?;
                    let membership = Value::Object(p.mailbox_ids.iter().cloned()
                        .map(|id| (id,Value::Bool(true))).collect());
                    updates.insert(p.id.clone(),Map::from_iter([
                        ("mailboxIds".to_owned(),membership),
                        ("keywords/$junk".to_owned(),keyword_value(p.junk)),
                        ("keywords/$notjunk".to_owned(),keyword_value(p.not_junk)),
                    ]));
                }
                updates
            }
        };
        Ok((!updates.is_empty()).then(|| Self {
            local_account:local_account.to_owned(),server_account:server_account.to_owned(),generation,updates,
        }))
    }

    pub fn wire(&self) -> Value {
        json!({"using":[CORE,MAIL],"methodCalls":[
            ["Email/set",{"accountId":self.server_account,"update":self.updates},"mutation"]
        ]})
    }

    /// Does not issue the request. Converts only the matching acknowledged
    /// reply to a one-shot requirement to reconcile the same local account.
    /// A failed refresh is not permission to retry the provider-side write.
    pub fn accept(self, bytes: &[u8]) -> Result<RefreshRequired, MutationError> {
        if bytes.len() > MAX_ACK { return Err(MutationError::Unexpected); }
        let outer: Value = serde_json::from_slice(bytes).map_err(|_| MutationError::Unexpected)?;
        let responses = outer["methodResponses"].as_array().ok_or(MutationError::Unexpected)?;
        let [entry] = responses.as_slice() else { return Err(MutationError::Unexpected); };
        let raw = entry.as_array().ok_or(MutationError::Unexpected)?;
        let [name, body, id] = raw.as_slice() else { return Err(MutationError::Unexpected); };
        if id.as_str() != Some("mutation") { return Err(MutationError::Unexpected); }
        if name.as_str() == Some("error") { return Err(MutationError::Method); }
        if name.as_str() != Some("Email/set") || body["accountId"].as_str() != Some(self.server_account.as_str()) {
            return Err(MutationError::Unexpected);
        }
        for field in ["notUpdated","notDestroyed","notCreated"] {
            match body.get(field) {
                Some(Value::Null) | None => {}
                Some(Value::Object(items)) => {
                    if items.values().any(|value| !value.is_null()) {
                        return Err(MutationError::ItemRejected);
                    }
                }
                _ => return Err(MutationError::Unexpected),
            }
        }
        let accepted = body["updated"].as_object().ok_or(MutationError::Unexpected)?;
        if accepted.len() != self.updates.len() ||
            !self.updates.keys().all(|id| accepted.contains_key(id)) {
            return Err(MutationError::Unexpected);
        }
        Ok(RefreshRequired(self.local_account,self.generation))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationError {
    /// A missing/unparseable acknowledgement may be ambiguous to the caller.
    Unexpected,
    Method,
    ItemRejected,
}

pub struct RefreshRequired(String,u64);
impl RefreshRequired {
    /// The native owner checks that this is still the same session generation
    /// before syncing. No optimistic local writes or replay are performed.
    pub fn account(&self) -> &str { &self.0 }
    pub fn is_current(&self, sessions: &SessionSet) -> bool {
        matches!(sessions.route(&self.0,0),RoutePlan::Ready {generation,..} if generation==self.1)
    }
}
