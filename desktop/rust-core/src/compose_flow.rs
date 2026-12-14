//! Session-bound draft and send orchestration. Only an explicit trusted
//! owner may supply an authenticated writer; no IPC/HTTP/keyring is installed.
use crate::{
    compose_plan::{AttachmentRef, Delivery, DraftError, OldDraft, SavePlan, SigningPlan, SubmissionPlan, rebind_attachments},
    mail_store::SessionWriteGate, session_lifecycle::{RoutePlan, SessionSet},
};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposeIoError { Retired, Unavailable, Refused, Ambiguous, SigningUnavailable }

/// Existing application adapters must enforce cancellation and native
/// ownership at every call, validate the provider account and signal
/// credentials separately. Never treat transport ambiguity as safe to retry.
pub trait ComposeIo {
    fn invoke(
        &mut self, sign_in: &str, generation: u64, local_account: &str, request: Value,
    ) -> Result<Value,ComposeIoError>;

    fn draft_attachments(
        &mut self, sign_in: &str, generation: u64, local_account: &str, id: &str,
    ) -> Result<Vec<AttachmentRef>,ComposeIoError>;

    /// The implementation must assemble a temporary draft, retrieve and sign
    /// its raw MIME, import the signed bytes and submit that copy. Never send
    /// the unsigned temporary draft when signing is unavailable. Called only
    /// after the higher-level owner independently authorizes the operation.
    fn submit_signed(
        &mut self, sign_in: &str, generation: u64, local_account: &str, plan: SigningPlan,
    ) -> Result<(),ComposeIoError>;

    /// Noop only if the old draft is gone; this is a provider operation.
    fn destroy_replaced_draft(
        &mut self, sign_in: &str, generation: u64, local_account: &str, id: &str,
    ) -> Result<(),ComposeIoError>;

    fn sync_after_commit(
        &mut self, sign_in: &str, generation: u64, local_account: &str,
    ) -> Result<(),ComposeIoError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposeError { SessionRetired, Ack(DraftError), Transport(ComposeIoError) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repair { RebindAttachments, DeletePreviousDraft, Reconcile }
pub struct Saved {
    pub id: String,
    pub attachments: Vec<AttachmentRef>,
    /// Explicitly acknowledged save plus follow-up work; never re-create an
    /// already acknowledged draft merely because its cache repair failed.
    pub pending: Vec<Repair>,
}
pub struct SendResult {
    pub acknowledged: usize,
    pub total: usize,
    pub stopped: Option<ComposeError>,
    pub pending: Vec<Repair>,
}

#[derive(Clone, Copy)]
struct Lease<'a> { sign_in: &'a str, generation: u64 }
fn lease<'a>(sessions: &'a SessionSet, local: &'a str) -> Result<Lease<'a>,ComposeError> {
    let RoutePlan::Ready {sign_in,generation,..} = sessions.route(local,0) else {
        return Err(ComposeError::SessionRetired);
    };
    Ok(Lease {sign_in,generation})
}

fn cleanup_previous(
    sessions: &SessionSet, io: &mut impl ComposeIo, prior: &OldDraft,
) -> Result<(),ComposeError> {
    let route = lease(sessions,&prior.account_id)?;
    io.destroy_replaced_draft(route.sign_in,route.generation,&prior.account_id,&prior.id)
        .map_err(ComposeError::Transport)
}

pub fn save(
    sessions: &SessionSet, gate: &SessionWriteGate, io: &mut impl ComposeIo, plan: SavePlan,
) -> Result<Saved,ComposeError> {
    let route = lease(sessions,&plan.account_id)?;
    if !gate.matches_route(&plan.account_id,route.generation) {
        return Err(ComposeError::SessionRetired);
    }
    let reply = io.invoke(route.sign_in,route.generation,&plan.account_id,plan.request.clone())
        .map_err(ComposeError::Transport)?;
    let created = plan.acknowledge(&reply).map_err(ComposeError::Ack)?;
    let attached = !plan.attachment_refs.is_empty();
    let mut repairs = vec![];
    let attachments = if attached {
        if !gate.matches_route(&plan.account_id,route.generation) {
            repairs.push(Repair::RebindAttachments);
            plan.attachment_refs
        } else {
            match io.draft_attachments(route.sign_in,route.generation,&plan.account_id,&created.id) {
                Ok(new) => rebind_attachments(&plan.attachment_refs,&new),
                Err(_) => {
                    repairs.push(Repair::RebindAttachments);
                    plan.attachment_refs
                }
            }
        }
    } else { plan.attachment_refs };
    if let Some(prior) = plan.prior {
        if prior.account_id != plan.account_id || prior.id != created.id {
            if !gate.matches_route(&plan.account_id,route.generation) ||
                cleanup_previous(sessions,io,&prior).is_err() {
                repairs.push(Repair::DeletePreviousDraft);
            }
        }
    }
    if !gate.matches_route(&plan.account_id,route.generation) ||
        io.sync_after_commit(route.sign_in,route.generation,&plan.account_id).is_err() {
        repairs.push(Repair::Reconcile);
    }
    Ok(Saved {id:created.id,attachments,pending:repairs})
}

pub fn send(
    sessions: &SessionSet, gate: &SessionWriteGate, io: &mut impl ComposeIo, plan: SubmissionPlan,
) -> Result<SendResult,ComposeError> {
    let route = lease(sessions,&plan.account_id)?;
    let total = plan.deliveries.len();
    let mut outcome = SendResult {acknowledged:0,total,stopped:None,pending:vec![]};
    for delivery in plan.deliveries {
        if !gate.matches_route(&plan.account_id,route.generation) {
            outcome.stopped = Some(ComposeError::SessionRetired);
            return Ok(outcome);
        }
        let accepted = match delivery {
            Delivery::Direct(direct) => io.invoke(
                route.sign_in,route.generation,&plan.account_id,direct.request.clone(),
            ).map_err(ComposeError::Transport).and_then(|reply|
                direct.acknowledge(&reply).map(|_| ()).map_err(ComposeError::Ack)
            ),
            Delivery::Signed(signed) => io.submit_signed(route.sign_in,route.generation,&plan.account_id,signed)
                .map_err(ComposeError::Transport),
        };
        if let Err(error) = accepted {
            outcome.stopped = Some(error);
            return Ok(outcome); // never resume/retry blindly; old draft preserved
        }
        outcome.acknowledged += 1;
        // Legacy syncs after each accepted delivery. On the last success,
        // old-draft cleanup comes first, as in the normal single send.
        if outcome.acknowledged == total {
            if let Some(prior) = &plan.prior {
                if !gate.matches_route(&plan.account_id,route.generation) ||
                    cleanup_previous(sessions,io,prior).is_err() {
                    outcome.pending.push(Repair::DeletePreviousDraft);
                }
            }
        }
        if !gate.matches_route(&plan.account_id,route.generation) ||
            io.sync_after_commit(route.sign_in,route.generation,&plan.account_id).is_err() {
            outcome.pending.push(Repair::Reconcile);
            return Ok(outcome); // accepted count is retained; no replay
        }
    }
    Ok(outcome)
}
