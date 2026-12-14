//! Shared cache queries. This crate never discovers or opens a profile by path.
mod cache;
mod folders;

pub use cache::{Cache, Error, MessageKey};
pub use folders::{Mailbox, UnreadFolders, assign_kinds, infer_kind};

/// Primary sign-ins keep the original unprefixed JMAP account IDs.
pub fn local_id(prefix: &str, server_id: &str) -> String {
    if prefix.is_empty() {
        return server_id.to_owned();
    }
    format!("{prefix}~{server_id}")
}

pub fn split_id(local_id: &str) -> (&str, &str) {
    local_id.split_once('~').unwrap_or(("", local_id))
}

/// Parse the same action ID used by desktop notifications and mobile push.
pub fn mail_action_target(action: &str) -> Option<(&str, &str)> {
    action
        .split_once('/')
        .filter(|(account, id)| !account.is_empty() && !id.is_empty())
}

pub fn notification_body(subject: &str, preview: &str, fallback: &str) -> String {
    let title = match subject.trim() {
        "" => fallback,
        value => value,
    };
    match preview.trim() {
        "" => title.to_owned(),
        text => format!("{title}\n{text}"),
    }
}

pub mod legacy_config;

pub mod session_lifecycle;

pub mod mail_store;

pub mod mail_sync;

pub mod mail_codec;

pub mod mail_mutation;

pub mod compose_plan;
pub mod compose_flow;
pub mod client_settings;

#[cfg(test)]
mod legacy_mail_contract_tests;

pub mod native_oauth;

pub mod profile_session;

pub mod session_catalog;

pub mod native_jmap;

pub mod mail_body;

pub mod mail_fill;

pub mod native_auth_client;

pub mod mail_push;

pub mod native_blob;

pub mod mail_attachment;

pub mod legacy_migration;

pub mod pim_store;

pub mod pim_sync;

pub mod pim_write;

pub mod notes_wire;

pub mod mailbox_actions;
