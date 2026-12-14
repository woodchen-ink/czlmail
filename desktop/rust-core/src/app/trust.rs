//! 远程内容的信任管理 (Go `api_trust.go` 的本机部分)。
//!
//! 默认拦截一切远程图片; 只有显式信任的发件人, 或 (开关开启时) 通讯录里的人, 才会在打开邮件时直接加载。
//! 本机名单先生效; 服务端的「Trusted Senders」通讯录 (与 Bulwark 共用) 由会话侧经 [`super::hooks::ServerHooks`] 写入。

use std::collections::BTreeSet;

use serde_json::Value;

use super::{App, LocalMethod, args::reply};
use crate::{
    AppResult,
    store::{trust_sender, untrust_sender},
};

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "IsSenderTrusted" => |a, args| {
            reply(
                a.store()?
                    .is_sender_trusted(&args.get::<String>(0)?, &args.get::<String>(1)?)?,
            )
        },
        "TrustSender" => |a, args| {
            set_trusted(a, &args.get::<String>(0)?, &args.get::<String>(1)?, true)?;
            Ok(Value::Null)
        },
        "UntrustSender" => |a, args| {
            set_trusted(a, &args.get::<String>(0)?, &args.get::<String>(1)?, false)?;
            Ok(Value::Null)
        },
        "ListTrustedSenders" => |a, args| reply(list_trusted_senders(a, &args.get::<String>(0)?)?),
        _ => return None,
    })
}

/// 永久信任或撤销信任该发件人。本地先生效, 服务端信任通讯录在后台写入: 离线时也能立刻看到图片。
fn set_trusted(a: &App, account_id: &str, address: &str, trusted: bool) -> AppResult<()> {
    a.store()?.write(|tx| {
        if trusted {
            trust_sender(tx, account_id, address)
        } else {
            untrust_sender(tx, account_id, address)
        }
    })?;
    match a.hooks.server() {
        Some(h) => h.trust_changed(address, trusted),
        None => tracing::debug!("trusted senders book not updated: no session hooks"),
    }
    Ok(())
}

/// 信任名单 (本机的与服务端通讯录里的合并去重、排序), 供设置页管理与撤销。
fn list_trusted_senders(a: &App, account_id: &str) -> AppResult<Option<Vec<String>>> {
    let store = a.store()?;
    let local = store.trusted_senders(account_id)?;
    let remote = store.trusted_book_entries("")?;
    let out: BTreeSet<String> = local
        .into_iter()
        .chain(remote.into_iter().map(|e| e.address))
        .collect();
    // Go 里没有任何条目时是 nil 切片, 给界面的是 null。
    Ok((!out.is_empty()).then(|| out.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn trust_round_trip() {
        let t = TestApp::new();
        let call = |m: &'static str, args: Vec<serde_json::Value>| {
            let app = t.app.clone();
            async move { app.call(m, args).await.unwrap() }
        };
        assert_eq!(
            call("ListTrustedSenders", vec![json!("c")]).await,
            json!(null)
        );
        call("TrustSender", vec![json!("c"), json!("News@Example.com")]).await;
        call("TrustSender", vec![json!("c"), json!("a@example.com")]).await;
        assert_eq!(
            call(
                "IsSenderTrusted",
                vec![json!("c"), json!("news@example.com")]
            )
            .await,
            json!(true)
        );
        assert_eq!(
            call("ListTrustedSenders", vec![json!("c")]).await,
            json!(["a@example.com", "news@example.com"])
        );
        call("UntrustSender", vec![json!("c"), json!("a@example.com")]).await;
        assert_eq!(
            call("IsSenderTrusted", vec![json!("c"), json!("a@example.com")]).await,
            json!(false)
        );
    }
}
