//! 推送订阅 (RFC 8620 §7.2) 与新邮件推送扩展 (draft-ietf-jmap-emailpush)。
//! 只有移动端用: 程序被系统挂起后收不到 EventSource, 改由服务端把新邮件推到推送中转, 再转成系统通知。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::{SyncError, SyncResult, Syncer};
use crate::gojson::null_default;
use crate::jmap::{Call, GetResponse, Request, SetResponse, capability};

/// 服务端返回的订阅。keys 与 url 服务端不回显 (keys 恒为 null)。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushSubscription {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub device_client_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub expires: String,
    #[serde(default, deserialize_with = "null_default")]
    pub types: Option<Vec<String>>,
    #[serde(default)]
    pub email_push: Option<Box<RawValue>>,
}

/// 某个账号的推送条件: filter 命中的新邮件推送 properties 列出的属性 (按重要程度排, 放不下时从后往前丢)。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EmailPushConfig {
    pub filter: Value,
    pub properties: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub urgency: String,
}

impl Syncer {
    /// 账号是否公布了新邮件推送扩展。只看账号级能力: 会话级能力里不一定有它
    /// (Go 版的 go-jmap 解析会话时丢掉它不认识的会话级能力)。
    pub fn supports_email_push(&self, account_id: &str) -> bool {
        self.account(account_id)
            .is_some_and(|acc| acc.has_capability(capability::EMAIL_PUSH))
    }

    /// 列出本次认证可见的全部推送订阅 (同一用户的其他设备也在内)。
    pub async fn push_subscriptions(&self) -> SyncResult<Vec<PushSubscription>> {
        let mut args = Map::new();
        args.insert("ids".into(), Value::Null);
        let mut req = Request::new();
        let h = req.invoke(Call::new("PushSubscription/get", args));
        let resp = self.call(&req).await?;
        let get: GetResponse<Box<RawValue>> = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to PushSubscription/get"))?;
        get.list
            .iter()
            .map(|raw| {
                serde_json::from_str(raw.get())
                    .map_err(|_| SyncError::Unhandled("decode push subscription"))
            })
            .collect()
    }

    /// 执行一次 PushSubscription/set, 返回新建订阅的 id (未新建时为空)。
    pub async fn set_push_subscription(
        &self,
        create: Option<Map<String, Value>>,
        update: BTreeMap<String, Map<String, Value>>,
        destroy: Vec<String>,
    ) -> SyncResult<String> {
        let mut args = Map::new();
        if let Some(create) = create {
            let mut c = Map::new();
            c.insert("s".into(), Value::Object(create));
            args.insert("create".into(), Value::Object(c));
        }
        if !update.is_empty() {
            let u: Map<String, Value> = update
                .into_iter()
                .map(|(k, v)| (k, Value::Object(v)))
                .collect();
            args.insert("update".into(), Value::Object(u));
        }
        if !destroy.is_empty() {
            args.insert("destroy".into(), destroy.into());
        }
        let mut req = Request::new();
        let h = req.invoke(Call::new("PushSubscription/set", args));
        let resp = self.call(&req).await?;
        let set: SetResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to PushSubscription/set"))?;
        if let Some((_, err)) = set.first_error() {
            return Err(SyncError::Rejected {
                what: "PushSubscription/set".into(),
                error: err.clone(),
            });
        }
        Ok(set.created_id("s").unwrap_or_default().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{fake_server, session_at, syncer_with_session};
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_push_subscription_calls() {
        let (base, fake) = fake_server(
            |name, _| match name {
                "PushSubscription/get" => (
                    name.into(),
                    json!({"list": [{"id": "p1", "deviceClientId": "d", "types": null, "keys": null, "emailPush": {"a": 1}}]}),
                ),
                _ => (name.into(), json!({"created": {"s": {"id": "P9"}}})),
            },
            axum::Router::new(),
        )
        .await;
        let mut session = session_at(
            &base,
            json!({"a": {"accountCapabilities": {"urn:ietf:params:jmap:emailpush": {}}}}),
        );
        session.capabilities.insert(
            capability::EMAIL_PUSH.into(),
            serde_json::value::to_raw_value(&json!({})).unwrap(),
        );
        let (s, _dir) = syncer_with_session(session, "");
        assert!(s.supports_email_push("a"));
        assert!(!s.supports_email_push("b"));

        let subs = s.push_subscriptions().await.unwrap();
        assert_eq!(subs[0].id, "p1");
        assert_eq!(subs[0].email_push.as_ref().unwrap().get(), r#"{"a":1}"#);

        let mut create = Map::new();
        create.insert("deviceClientId".into(), json!("d"));
        let id = s
            .set_push_subscription(Some(create), BTreeMap::new(), Vec::new())
            .await
            .unwrap();
        assert_eq!(id, "P9");
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls[0].1, json!({"ids": null}));
        assert_eq!(
            calls[1].1,
            json!({"create": {"s": {"deviceClientId": "d"}}})
        );
    }
}
