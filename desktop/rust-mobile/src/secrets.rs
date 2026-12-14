//! Android 的凭据: 经宿主请求读写原生壳的加密存储 (Go 版 `host_android.go` 的 `androidSecrets`)。
//!
//! 原生壳用 Android Keystore 里不可导出的 AES 密钥加密, 密文存私有 SharedPreferences; 没有明文回落。
//! 原生壳在回调线程上直接答复这三种请求 (内核恢复会话时就要读凭据, 不能等主线程)。

use serde::Deserialize;
use serde_json::json;

use crate::bridge::{Bridge, HostError};

/// `secretGet` / `secretSet` / `secretDelete` 的答复。
#[derive(Debug, Default, Deserialize)]
struct SecretReply {
    #[serde(default)]
    found: bool,
    #[serde(default)]
    value: String,
}

pub(crate) struct HostSecrets {
    bridge: &'static Bridge,
}

impl HostSecrets {
    pub(crate) fn new(bridge: &'static Bridge) -> Self {
        Self { bridge }
    }

    fn request(&self, kind: &str, body: serde_json::Value) -> Result<SecretReply, HostError> {
        let raw = self.bridge.request_blocking(kind, &body)?;
        serde_json::from_value(raw).map_err(|err| {
            // Go: 2271 decode secret。
            tracing::warn!(%err, kind, "2271 decode secret");
            HostError::Malformed
        })
    }

    pub(crate) fn read(&self, service: &str, user: &str) -> Result<Option<String>, HostError> {
        let r = self.request("secretGet", json!({ "service": service, "user": user }))?;
        Ok(r.found.then_some(r.value))
    }

    pub(crate) fn write(&self, service: &str, user: &str, secret: &str) -> Result<(), HostError> {
        self.bridge
            .request_blocking(
                "secretSet",
                &json!({ "service": service, "user": user, "value": secret }),
            )
            .map(drop)
    }

    pub(crate) fn remove(&self, service: &str, user: &str) -> Result<bool, HostError> {
        let r = self.request("secretDelete", json!({ "service": service, "user": user }))?;
        Ok(r.found)
    }
}

#[cfg(target_os = "android")]
impl czlmail_core::keychain::NativeSecrets for HostSecrets {
    fn get(
        &self,
        service: &str,
        user: &str,
    ) -> Result<Option<String>, czlmail_core::keychain::NativeSecretError> {
        Ok(self.read(service, user)?)
    }

    fn set(
        &self,
        service: &str,
        user: &str,
        secret: &str,
    ) -> Result<(), czlmail_core::keychain::NativeSecretError> {
        Ok(self.write(service, user, secret)?)
    }

    fn delete(
        &self,
        service: &str,
        user: &str,
    ) -> Result<bool, czlmail_core::keychain::NativeSecretError> {
        Ok(self.remove(service, user)?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::bridge::tests::bridge_with;

    #[test]
    fn get_found_and_missing() {
        let (bridge, rec) = bridge_with(&[(
            "secretGet",
            r#"{"result":{"found":true,"value":"密码 🔑"}}"#,
        )]);
        let secrets = HostSecrets::new(bridge);
        assert_eq!(
            secrets
                .read("czlmail", "me@example.com")
                .unwrap()
                .as_deref(),
            Some("密码 🔑")
        );
        let payload: Value = serde_json::from_str(&rec.requests.lock().unwrap()[0].2).unwrap();
        assert_eq!(
            payload,
            json!({"service":"czlmail","user":"me@example.com"})
        );

        let (bridge, _rec) = bridge_with(&[("secretGet", r#"{"result":{"found":false}}"#)]);
        assert_eq!(HostSecrets::new(bridge).read("s", "u").unwrap(), None);
    }

    #[test]
    fn set_and_delete() {
        let (bridge, rec) = bridge_with(&[
            ("secretSet", r#"{"result":{"found":true}}"#),
            ("secretDelete", r#"{"result":{"found":false}}"#),
        ]);
        let secrets = HostSecrets::new(bridge);
        secrets.write("s", "u", "v").unwrap();
        assert!(!secrets.remove("s", "u").unwrap());
        let set: Value = serde_json::from_str(&rec.requests.lock().unwrap()[0].2).unwrap();
        assert_eq!(set, json!({"service":"s","user":"u","value":"v"}));
    }

    #[test]
    fn errors_are_reported() {
        let (bridge, _rec) = bridge_with(&[
            ("secretGet", r#"{"error":"2271 keystore unavailable"}"#),
            ("secretDelete", r#"{"result":"oops"}"#),
        ]);
        let secrets = HostSecrets::new(bridge);
        assert_eq!(secrets.read("s", "u").unwrap_err().code(), 2271);
        assert_eq!(secrets.remove("s", "u").unwrap_err().code(), 2262);
    }
}
