//! Optional native host boundary. No immutable Next export or native permission
//! is registered by this source; shipped_asset() is deliberately absent.
use crate::{Preview, Request};
use czlmail_core::Error;
use serde::Deserialize;
use serde_json::Value;

pub const WINDOW: &str = "offline-next-fixture";
#[cfg(target_os = "windows")]
const HOME: &str = "http://tauri.localhost/";
#[cfg(not(target_os = "windows"))]
const HOME: &str = "tauri://localhost/";

// Distinct type: never decode arbitrary Request or an untrusted method name.
#[derive(Debug, Deserialize)]
#[serde(tag = "method", content = "args", deny_unknown_fields)]
enum OfflineRequest {
    OfflineFixtureStatus([(); 0]),
    ListAccounts([(); 0]),
    ListMailboxes((String,)),
    ListOfflineSavedFolders([(); 0]),
    ListOfflineSavedMessages((String,)),
    PageOfflineSaved(SavedPage),
    ListUnified(UnifiedView, i64, i64),
    ListEmails(String, String, i64, i64),
    GetOfflineEmail(String, String),
    SearchCurrent(OfflineSearch),
    ThreadEmails(String, String),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum UnifiedView {
    Inbox,
    Unread,
    Drafts,
    Scheduled,
    Sent,
    Archive,
    Junk,
    Trash,
}

impl UnifiedView {
    fn name(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Unread => "unread",
            Self::Drafts => "drafts",
            Self::Scheduled => "scheduled",
            Self::Sent => "sent",
            Self::Archive => "archive",
            Self::Junk => "junk",
            Self::Trash => "trash",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPage {
    id: String,
    query: String,
    offset: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OfflineSearch {
    target: SearchTarget,
    query: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SearchTarget {
    Inbox,
    Unified { view: UnifiedView },
    Saved { id: String },
    Folder {
        #[serde(rename = "accountId")]
        account_id: String,
        #[serde(rename = "mailboxId")]
        mailbox_id: String,
    },
}

impl OfflineSearch {
    fn into_core(self) -> Result<Request, String> {
        let query = self.query.trim();
        if query.is_empty() || query.chars().count() > 128 {
            return Err(DENIED.into());
        }
        // Build, never accept, the general SearchScope. A missing/empty
        // mailbox can otherwise select a broader account or unified scope.
        let scope = match self.target {
            SearchTarget::Inbox => serde_json::json!({"kind": "folder", "view": "inbox"}),
            SearchTarget::Unified { view } => {
                serde_json::json!({"kind": "folder", "view": view.name()})
            }
            SearchTarget::Folder { account_id, mailbox_id }
                if !account_id.trim().is_empty() && !mailbox_id.trim().is_empty() =>
            {
                serde_json::json!({"kind": "folder", "accountId": account_id, "mailboxId": mailbox_id})
            }
            _ => return Err(DENIED.into()),
        };
        let scope = serde_json::from_value(scope).map_err(|_| DENIED)?;
        Ok(Request::SearchEmailsScoped(scope, query.to_owned(), 26))
    }
}

const DENIED: &str = "1001 isolated fixture unavailable";

// This marker must only be created by the same compiled asset owner that
// serves the exact verified immutable bytes. Never manufacture it from IPC,
// a writable filesystem path, ordinary build flags, or a claimed digest.
struct VerifiedEmbed {
    _private: (),
}

fn shipped_asset() -> Option<VerifiedEmbed> {
    // No approved asset export is shipped. Keep activation closed.
    None
}

// A frame origin proven by the native per-request ACL, not a frontend argument
// or a snapshot of the top-level window URL. Construction stays private until
// the dedicated Tauri command and origin-carrying invoke adapter are available.
pub struct VerifiedCommandFrame<'a> {
    label: &'a str,
    url: &'a str,
}

pub struct FixtureRegistration(Option<FixtureHost>);

impl FixtureRegistration {
    pub fn shipped() -> Result<Self, &'static str> {
        shipped_asset().map_or(Ok(Self(None)), |proof| {
            FixtureHost::from_embed(proof).map(|host| Self(Some(host)))
        })
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub fn invalidate(&mut self) {
        if let Some(host) = &mut self.0 {
            host.invalidate();
        }
    }

    pub fn dispatch(&mut self, frame: VerifiedCommandFrame<'_>, body: &str) -> Result<Value, String> {
        let host = self.0.as_mut().ok_or(DENIED)?;
        host.handle(frame.label, frame.url, body)
    }
}

struct FixtureHost {
    preview: Preview,
    ready: bool,
}

impl FixtureHost {
    fn from_embed(_asset: VerifiedEmbed) -> Result<Self, &'static str> {
        Ok(Self {
            preview: Preview::synthetic().map_err(|_| DENIED)?,
            ready: false,
        })
    }

    #[cfg(test)]
    fn for_contract_test(
        expected_pin: Option<[u8; 32]>,
        observed_digest: [u8; 32],
    ) -> Result<Self, &'static str> {
        if expected_pin != Some(observed_digest) {
            return Err(DENIED);
        }
        Self::from_embed(VerifiedEmbed { _private: () })
    }

    // Reset on native document changes and close before allowing a new handshake.
    fn invalidate(&mut self) {
        self.ready = false;
    }

    fn handle(&mut self, native_label: &str, native_url: &str, body: &str) -> Result<Value, String> {
        if native_label != WINDOW || native_url != HOME || body.len() > 8192 {
            return Err(DENIED.into());
        }
        let request: OfflineRequest = serde_json::from_str(body).map_err(|_| DENIED)?;
        let core = match request {
            OfflineRequest::OfflineFixtureStatus([]) => {
                // Not a login, a configured account, or a credential state.
                let result = self.preview.dispatch(Request::OfflineFixtureStatus([]));
                self.ready = result.is_ok();
                return result.map_err(|e| e.to_string());
            }
            _ if !self.ready => return Err(DENIED.into()),
            OfflineRequest::ListAccounts(args) => Request::ListAccounts(args),
            OfflineRequest::ListMailboxes(args) => Request::ListMailboxes(args),
            OfflineRequest::ListOfflineSavedFolders([]) => {
                return crate::scoped::offline_saved_folders(&self.preview.0)
                    .map_err(|e| e.to_string());
            }
            OfflineRequest::ListOfflineSavedMessages((id,)) => {
                return self.saved_messages(&id, "");
            }
            OfflineRequest::PageOfflineSaved(page) => {
                let query = page.query.trim();
                if query.chars().count() > 128 {
                    return Err(DENIED.into());
                }
                let routes = crate::startup::SIGN_INS.map(|s| (s.endpoint, s.prefix));
                return crate::scoped::offline_saved_page(
                    &self.preview.0, &page.id, query, page.offset, &routes,
                ).map_err(|e| e.to_string());
            }
            OfflineRequest::ListUnified(view, limit, offset) if safe_page(limit, offset) => {
                Request::ListUnified(view.name().to_owned(), limit, offset)
            }
            OfflineRequest::ListEmails(account, mailbox, limit, offset)
                if safe_page(limit, offset) =>
            {
                Request::ListEmails(account, mailbox, limit, offset)
            }
            OfflineRequest::GetOfflineEmail(account, id) => Request::GetOfflineEmail(account, id),
            OfflineRequest::SearchCurrent(OfflineSearch { target: SearchTarget::Saved { id }, query }) => {
                if query.trim().is_empty() || query.trim().chars().count() > 128 {
                    return Err(DENIED.into());
                }
                return self.saved_messages(&id, query.trim());
            }
            OfflineRequest::SearchCurrent(search) => search.into_core()?,
            OfflineRequest::ThreadEmails(account, id) => Request::ThreadEmails(account, id),
            _ => return Err(DENIED.into()),
        };
        self.preview.dispatch(core).map_err(|e: Error| e.to_string())
    }

    fn saved_messages(&self, id: &str, query: &str) -> Result<Value, String> {
        let sign_ins = crate::startup::SIGN_INS.map(|s| (s.endpoint, s.prefix));
        crate::scoped::offline_saved_messages(&self.preview.0, id, query, &sign_ins)
            .map_err(|e| e.to_string())
    }
}

fn safe_page(limit: i64, offset: i64) -> bool {
    (1..=26).contains(&limit) && (0..=10_000).contains(&offset)
}

#[test]
fn no_assets_or_wrong_pin_cannot_create_the_fixture_host() {
    let mut disabled = FixtureRegistration::shipped().unwrap();
    assert!(!disabled.enabled());
    assert!(disabled.dispatch(
        VerifiedCommandFrame { label: WINDOW, url: HOME },
        r#"{"method":"OfflineFixtureStatus","args":[]}"#,
    ).is_err());
    assert!(FixtureHost::for_contract_test(None, [1; 32]).is_err());
    assert!(FixtureHost::for_contract_test(Some([2; 32]), [1; 32]).is_err());
}

#[test]
fn exact_native_home_window_and_handshake_are_required_before_each_document() {
    let mut host = FixtureHost::for_contract_test(Some([1; 32]), [1; 32]).unwrap();
    let init = r#"{"method":"OfflineFixtureStatus","args":[]}"#;
    let accounts = r#"{"method":"ListAccounts","args":[]}"#;
    assert!(host.handle(WINDOW, HOME, accounts).is_err());
    assert!(host.handle("main", HOME, init).is_err());
    assert!(host.handle(WINDOW, &format!("{HOME}?fake"), init).is_err());
    assert!(host.handle(WINDOW, HOME, accounts).is_err());
    let status = host.handle(WINDOW, HOME, init).unwrap();
    assert_eq!(status, serde_json::json!({"mode":"synthetic-read-only"}));
    assert!(host.handle(WINDOW, HOME, accounts).unwrap().is_array());
    host.invalidate();
    assert!(host.handle(WINDOW, HOME, accounts).is_err());
}

#[test]
fn allowed_synthetic_reader_does_not_expose_session_network_or_writes() {
    let mut host = FixtureHost::for_contract_test(Some([1; 32]), [1; 32]).unwrap();
    host.handle(WINDOW, HOME, r#"{"method":"OfflineFixtureStatus","args":[]}"#)
        .unwrap();
    let folder = host
        .handle(WINDOW, HOME, r#"{"method":"ListEmails","args":["s2~c","in",26,0]}"#)
        .unwrap();
    assert_eq!(folder.as_array().unwrap().len(), 1);
    assert_eq!(folder[0]["accountId"], "s2~c");
    let detail = host.handle(WINDOW, HOME,
        r#"{"method":"GetOfflineEmail","args":["s2~c","1"]}"#).unwrap();
    assert_eq!(detail["accountId"], "s2~c");
    assert!(detail.get("bodyHtml").is_none());
    for invalid in [
        r#"{"method":"GetEmail","args":["c","1"]}"#,
        r#"{"method":"ListEmails","args":["c","in",27,0]}"#,
        r#"{"method":"ListEmails","args":["c","in",26,-1]}"#,
        r#"{"method":"ListUnified","args":["junk@c",26,0]}"#,
        r#"{"method":"ListUnified","args":["smart:blue",26,0]}"#,
        r#"{"method":"ListUnified","args":["unread",27,0]}"#,
        r#"{"method":"GetSessionStatus","args":[]}"#,
        r#"{"method":"MarkRead","args":["c",["1"],true]}"#,
        r#"{"method":"FetchBody","args":["c","1"]}"#,
        r#"{"method":"IsSenderTrusted","args":["c","someone"]}"#,
        r#"{"method":"SetUILocale","args":["en-US"]}"#,
        r#"{"method":"ListAccounts","args":[],"path":"not-allowed"}"#,
    ] {
        assert!(host.handle(WINDOW, HOME, invalid).is_err());
    }
}

// Reuse the exact request gate, but *not* asset/frame attestation. Only called
// by the Linux test after verifying its detached Go fixture and read-only DB.
#[cfg(all(test, target_os = "linux"))]
pub(super) fn replay_snapshot(preview: Preview, cases: &[Value]) {
    let mut host = FixtureHost { preview, ready: false };
    let status = r#"{"method":"OfflineFixtureStatus","args":[]}"#;
    let first = cases[0]["request"].to_string();
    assert!(host.handle(WINDOW, HOME, &first).is_err());
    host.handle(WINDOW, HOME, status).unwrap();
    for case in cases {
        let body = case["request"].to_string();
        let actual = host.handle(WINDOW, HOME, &body).unwrap();
        assert_eq!(actual, case["expected"], "{body}");
    }
    assert!(host.handle(WINDOW, HOME,
        r#"{"method":"GetEmail","args":["local","1"]}"#).is_err());
    host.invalidate();
    assert!(host.handle(WINDOW, HOME, &first).is_err());
}

#[test]
fn search_reuses_scoped_dispatch_and_never_accepts_a_broader_scope() {
    let mut host = FixtureHost::for_contract_test(Some([1; 32]), [1; 32]).unwrap();
    let request = r#"{"method":"SearchCurrent","args":{"target":{"kind":"folder","accountId":"s2~c","mailboxId":"in"},"query":"日程"}}"#;
    assert!(host.handle(WINDOW, HOME, request).is_err());
    host.handle(WINDOW, HOME, r#"{"method":"OfflineFixtureStatus","args":[]}"#).unwrap();
    let scoped = host.handle(WINDOW, HOME, request).unwrap();
    let expected = host.preview.dispatch(serde_json::from_str(
        r#"{"method":"SearchEmailsScoped","args":[{"kind":"folder","accountId":"s2~c","mailboxId":"in"},"日程",26]}"#
    ).unwrap()).unwrap();
    assert_eq!(scoped, expected);
    for args in [
        r#"{"target":{"kind":"folder","accountId":"s2~c","mailboxId":" "},"query":"日程"}"#,
        r#"{"target":{"kind":"inbox","accountId":"c"},"query":"日程"}"#,
        r#"{"target":{"kind":"all"},"query":"日程"}"#,
        r#"{"target":{"kind":"inbox"},"query":" ","limit":500}"#,
    ] {
        let body = format!(r#"{{"method":"SearchCurrent","args":{args}}}"#);
        assert!(host.handle(WINDOW, HOME, &body).is_err());
    }
    host.invalidate();
    assert!(host.handle(WINDOW, HOME, request).is_err());
}

#[test]
fn bounded_built_in_views_reuse_the_actual_local_dispatcher() {
    let mut host = FixtureHost::for_contract_test(Some([1; 32]), [1; 32]).unwrap();
    host.handle(WINDOW, HOME, r#"{"method":"OfflineFixtureStatus","args":[]}"#).unwrap();
    for view in ["inbox", "unread", "drafts", "scheduled", "sent", "archive", "junk", "trash"] {
        let list = serde_json::json!({"method":"ListUnified","args":[view,26,0]});
        assert_eq!(
            host.handle(WINDOW, HOME, &list.to_string()).unwrap(),
            host.preview.dispatch(Request::ListUnified(view.to_owned(), 26, 0)).unwrap()
        );
        let search = serde_json::json!({
            "method":"SearchCurrent","args":{"target":{"kind":"unified","view":view},"query":"样例"}
        });
        let expected = serde_json::json!({
            "method":"SearchEmailsScoped","args":[{"kind":"folder","view":view},"样例",26]
        });
        assert_eq!(
            host.handle(WINDOW, HOME, &search.to_string()).unwrap(),
            host.preview.dispatch(serde_json::from_value(expected).unwrap()).unwrap()
        );
    }
    for view in ["inbox@c", "smart:blue", "all", ""] {
        let query = serde_json::json!({
            "method":"SearchCurrent","args":{"target":{"kind":"unified","view":view},"query":"样例"}
        });
        assert!(host.handle(WINDOW, HOME, &query.to_string()).is_err());
    }
}

#[test]
fn saved_offline_views_project_only_descriptors_and_do_not_broaden_accounts() {
    let mut host = FixtureHost::for_contract_test(Some([1; 32]), [1; 32]).unwrap();
    // Only this test's in-memory database is seeded. The host is read-only
    // again before invoking the same gated requests a renderer would use.
    host.preview.0.pragma_update(None, "query_only", false).unwrap();
    for (id, value) in [
        ("0123456789abcdef", r#"{"name":"Later","created":5,"scope":"inbox"}"#),
        ("1111111111111111", r#"{"name":" Today  First ","position":1,"scope":"inbox","accounts":["https://missing.example.invalid/jmap#c"]}"#),
        ("2222222222222222", r#"{"name":"","position":2}"#),
    ] {
        host.preview.0.execute(
            "INSERT INTO app_settings(key,value) VALUES(?1,?2)",
            [format!("smartFolder:{id}"), value.to_owned()],
        ).unwrap();
    }
    host.preview.0.pragma_update(None, "query_only", true).unwrap();
    let list = r#"{"method":"ListOfflineSavedFolders","args":[]}"#;
    let init = r#"{"method":"OfflineFixtureStatus","args":[]}"#;
    assert!(host.handle(WINDOW, HOME, list).is_err());
    host.handle(WINDOW, HOME, init).unwrap();
    assert_eq!(host.handle(WINDOW, HOME, list).unwrap(), serde_json::json!([
        {"id":"1111111111111111","name":"Today First"},
        {"id":"0123456789abcdef","name":"Later"},
    ]));
    let open = r#"{"method":"ListOfflineSavedMessages","args":["0123456789abcdef"]}"#;
    let expected = host.handle(WINDOW, HOME, r#"{"method":"ListUnified","args":["inbox",26,0]}"#).unwrap();
    let opened = host.handle(WINDOW, HOME, open).unwrap();
    let pairs = |value: &Value| -> std::collections::BTreeSet<(String, String)> {
        value.as_array().unwrap().iter().map(|row| {
            (row["accountId"].as_str().unwrap().to_owned(), row["id"].as_str().unwrap().to_owned())
        }).collect()
    };
    assert_eq!(pairs(&opened), pairs(&expected));
    let unavailable = r#"{"method":"ListOfflineSavedMessages","args":["1111111111111111"]}"#;
    assert_eq!(host.handle(WINDOW, HOME, unavailable).unwrap(), Value::Null);
    for denied in [
        r#"{"method":"ListOfflineSavedMessages","args":["0123456789abcdef@c"]}"#,
        r#"{"method":"ListOfflineSavedMessages","args":["2222222222222222"]}"#,
        r#"{"method":"SearchCurrent","args":{"target":{"kind":"saved","id":"0123456789abcdef","view":"inbox"},"query":"a"}}"#,
    ] {
        assert!(host.handle(WINDOW, HOME, denied).is_err());
    }
    host.invalidate();
    assert!(host.handle(WINDOW, HOME, open).is_err());
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn replay_saved_page_snapshot(preview: Preview, cases: &[Value]) {
    let mut host = FixtureHost { preview, ready: false };
    let init = r#"{"method":"OfflineFixtureStatus","args":[]}"#;
    let first = cases[0]["request"].to_string();
    assert!(host.handle(WINDOW, HOME, &first).is_err());
    host.handle(WINDOW, HOME, init).unwrap();
    for case in cases {
        let output = host.handle(WINDOW, HOME, &case["request"].to_string()).unwrap();
        let pairs: Vec<_> = output["rows"].as_array().unwrap().iter()
            .map(|row| serde_json::json!([row["accountId"], row["id"]])).collect();
        assert_eq!(Value::Array(pairs), case["pairs"], "{}", case["request"]);
        assert_eq!(output["more"], case["more"]);
        assert_eq!(output["capped"], case["capped"]);
    }
    for offset in [-1, 2, 200] {
        let request = serde_json::json!({"method":"PageOfflineSaved","args":{
            "id":"0123456789abcdef","query":"","offset":offset,
        }});
        assert!(host.handle(WINDOW, HOME, &request.to_string()).is_err());
    }
    host.invalidate();
    assert!(host.handle(WINDOW, HOME, &first).is_err());
}
