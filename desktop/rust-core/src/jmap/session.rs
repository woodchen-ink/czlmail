//! 会话资源 (RFC 8620 §2)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;

use crate::jmap::capability;
use crate::jmap::error::{JmapError, JmapResult};
use crate::jmap::serde_util::null_default;

/// 会话。能力表 (会话级与账号级) 保留服务器给的原始 JSON, 不认识的能力不丢:
/// go-jmap 只留它认识的会话级能力, 网关的上游状态因此只能放在账号级能力里。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(default, deserialize_with = "null_default")]
    pub capabilities: BTreeMap<String, Box<RawValue>>,
    #[serde(default, deserialize_with = "null_default")]
    pub accounts: BTreeMap<String, Account>,
    /// 能力 URI → 该能力的主账号 id。
    #[serde(default, deserialize_with = "null_default")]
    pub primary_accounts: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub username: String,
    #[serde(default, deserialize_with = "null_default")]
    pub api_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub download_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub upload_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub event_source_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub state: String,
    /// 解析好的核心能力, 没公布时各项为 0。
    #[serde(skip)]
    core: CoreCapability,
}

/// 账号 (RFC 8620 §1.6.2)。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub is_personal: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub is_read_only: bool,
    /// 账号支持的能力 → 原始 JSON。缓存库的 `accounts.account_capabilities` 原样存它。
    #[serde(default, deserialize_with = "null_default")]
    pub account_capabilities: BTreeMap<String, Box<RawValue>>,
}

/// 核心能力 (`urn:ietf:params:jmap:core`) 里客户端要遵守的限制。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreCapability {
    #[serde(default, deserialize_with = "null_default")]
    pub max_size_upload: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_concurrent_upload: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_size_request: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_concurrent_requests: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_calls_in_request: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_objects_in_get: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub max_objects_in_set: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub collation_algorithms: Vec<String>,
}

impl Session {
    /// 解析会话资源。核心能力读不出时整体失败 (与 go-jmap 一致), 其它能力原样保留。
    pub fn parse(data: &[u8]) -> JmapResult<Self> {
        let mut session: Session = serde_json::from_slice(data).map_err(JmapError::Decode)?;
        if let Some(raw) = session.capabilities.get(capability::CORE) {
            session.core = serde_json::from_str(raw.get()).map_err(JmapError::Decode)?;
        }
        Ok(session)
    }

    pub fn core(&self) -> &CoreCapability {
        &self.core
    }

    pub fn has_capability(&self, uri: &str) -> bool {
        self.capabilities.contains_key(uri)
    }

    /// 按类型读出一项会话级能力; 没有该能力时为 None。
    pub fn capability<T: DeserializeOwned>(&self, uri: &str) -> Option<JmapResult<T>> {
        self.capabilities
            .get(uri)
            .map(|raw| serde_json::from_str(raw.get()).map_err(JmapError::Decode))
    }

    pub fn account(&self, account_id: &str) -> Option<&Account> {
        self.accounts.get(account_id)
    }

    #[cfg(test)]
    pub(crate) fn set_max_size_upload_for_test(&mut self, max: u64) {
        self.core.max_size_upload = max;
    }

    /// 某能力的主账号 id。
    pub fn primary_account(&self, uri: &str) -> Option<&str> {
        self.primary_accounts.get(uri).map(String::as_str)
    }
}

impl Account {
    pub fn has_capability(&self, uri: &str) -> bool {
        self.account_capabilities.contains_key(uri)
    }

    /// 按类型读出一项账号级能力; 账号没有该能力时为 None。
    pub fn capability<T: DeserializeOwned>(&self, uri: &str) -> Option<JmapResult<T>> {
        self.account_capabilities
            .get(uri)
            .map(|raw| serde_json::from_str(raw.get()).map_err(JmapError::Decode))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::test_support::{TestAuth, serve};
    use crate::jmap::{Client, JmapError};
    use axum::{Router, http::StatusCode, routing::get};
    use std::sync::Arc;

    const SESSION_JSON: &str = r#"{
        "capabilities": {
            "urn:ietf:params:jmap:core": {
                "maxSizeUpload": 52428800, "maxConcurrentUpload": 4, "maxSizeRequest": 10000000,
                "maxConcurrentRequests": 8, "maxCallsInRequest": 16, "maxObjectsInGet": 500,
                "maxObjectsInSet": 500, "collationAlgorithms": ["i;ascii-casemap"]
            },
            "urn:ietf:params:jmap:mail": {},
            "https://example.com/jmap/vendor": {"nested": {"a": [1, 2]}}
        },
        "accounts": {
            "a": {
                "name": "user@example.com", "isPersonal": true, "isReadOnly": false,
                "accountCapabilities": {
                    "urn:ietf:params:jmap:mail": {"maxMailboxDepth": null},
                    "https://czl.net/jmap/upstream": {"kind": "imap", "status": "ok"}
                }
            },
            "b": {"name": "shared", "isPersonal": false, "isReadOnly": true, "accountCapabilities": null}
        },
        "primaryAccounts": {"urn:ietf:params:jmap:mail": "a"},
        "username": "user@example.com",
        "apiUrl": "https://mail.example.com/jmap/",
        "downloadUrl": "https://mail.example.com/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
        "uploadUrl": "https://mail.example.com/jmap/upload/{accountId}/",
        "eventSourceUrl": "https://mail.example.com/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
        "state": "s1"
    }"#;

    // 未知的会话级与账号级能力都原样保留, 核心能力解析成限制值。
    #[test]
    fn test_parse_session_keeps_unknown_capabilities() {
        let s = Session::parse(SESSION_JSON.as_bytes()).unwrap();
        assert_eq!(s.username, "user@example.com");
        assert_eq!(s.api_url, "https://mail.example.com/jmap/");
        assert_eq!(s.state, "s1");
        assert_eq!(s.core().max_concurrent_requests, 8);
        assert_eq!(s.core().max_objects_in_get, 500);
        assert_eq!(s.core().max_size_upload, 52428800);
        assert_eq!(s.core().collation_algorithms, vec!["i;ascii-casemap"]);
        assert_eq!(
            s.capabilities["https://example.com/jmap/vendor"].get(),
            r#"{"nested": {"a": [1, 2]}}"#
        );
        assert_eq!(s.primary_account(capability::MAIL), Some("a"));

        let a = s.account("a").unwrap();
        assert!(a.is_personal && !a.is_read_only);
        assert_eq!(
            a.account_capabilities["https://czl.net/jmap/upstream"].get(),
            r#"{"kind": "imap", "status": "ok"}"#
        );
        let vendor: serde_json::Value = a
            .capability("https://czl.net/jmap/upstream")
            .unwrap()
            .unwrap();
        assert_eq!(vendor["status"], "ok");
        let b = s.account("b").unwrap();
        assert!(b.account_capabilities.is_empty() && b.is_read_only);
    }

    // 没公布核心能力时各项限制为 0, 由调用方取默认值。
    #[test]
    fn test_parse_session_without_core() {
        let s = Session::parse(br#"{"apiUrl":"https://h/api","accounts":{}}"#).unwrap();
        assert_eq!(*s.core(), CoreCapability::default());
        assert!(!s.has_capability(capability::CORE));
    }

    #[test]
    fn test_parse_session_rejects_bad_core() {
        let err = Session::parse(
            br#"{"capabilities":{"urn:ietf:params:jmap:core":{"maxObjectsInGet":"x"}}}"#,
        )
        .unwrap_err();
        assert!(matches!(err, JmapError::Decode(_)));
    }

    // 会话地址回非 200 时保留状态码与问题详情, 401 通知认证方。
    #[tokio::test]
    async fn test_fetch_session_status() {
        let app = Router::new()
            .route("/ok", get(|| async { SESSION_JSON }))
            .route("/denied", get(|| async { StatusCode::UNAUTHORIZED }))
            .route(
                "/forbidden",
                get(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        [("content-type", "application/problem+json")],
                        r#"{"type":"about:blank","status":403,"detail":"no upstream"}"#,
                    )
                }),
            )
            .route(
                "/missing",
                get(|| async { (StatusCode::NOT_FOUND, "nope") }),
            );
        let base = serve(app).await;

        let auth = Arc::new(TestAuth::default());
        let client = Client::connect(&format!("{base}/ok"), auth.clone())
            .await
            .unwrap();
        assert_eq!(client.session().username, "user@example.com");
        assert_eq!(auth.header_requests(), 1);

        let err = Client::connect(&format!("{base}/denied"), auth.clone())
            .await
            .unwrap_err();
        assert_eq!(err.status(), Some(401));
        assert_eq!(auth.unauthorized(), 1);

        let err = Client::connect(&format!("{base}/forbidden"), auth.clone())
            .await
            .unwrap_err();
        match err {
            JmapError::Http {
                status: 403,
                problem: Some(p),
            } => assert_eq!(p.detail(), Some("no upstream")),
            other => panic!("forbidden: {other:?}"),
        }
        let err = Client::connect(&format!("{base}/missing"), auth.clone())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            JmapError::Http {
                status: 404,
                problem: None
            }
        ));
        assert_eq!(auth.unauthorized(), 1);

        // 取新会话不替换在用的会话, 由调用方校验后再换上。
        let fresh = client.fetch_session().await.unwrap();
        assert_eq!(fresh.state, "s1");
    }
}
