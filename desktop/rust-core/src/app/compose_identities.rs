//! 发件身份与签名 (Go `api_mail.go` 的 `ListIdentities` / `UpdateSignature*` 与 `compose_accounts.go` 的身份部分)。
//!
//! 写信跨登录 (#15): 发件人可以选任一登录的身份。草稿、发送、定时发送与附件都落在所选身份的账号里。

use std::{collections::HashMap, sync::Arc};

use serde::Serialize;
use serde_json::Value;

use super::{App, Args, args::reply, session};
use crate::{AppError, AppResult, accountid, syncer::SyncError};

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "ListIdentities",
    "ListComposeIdentities",
    "ListSignatures",
    "UpdateSignature",
    "UpdateSignatureHTML",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "ListIdentities" => {
            async { reply(app.list_identities(&args.get::<String>(0)?).await?) }.await
        }
        "ListComposeIdentities" => {
            async { reply(app.list_compose_identities(&args.get::<String>(0)?).await?) }.await
        }
        "ListSignatures" => async { reply(app.list_signatures().await?) }.await,
        "UpdateSignature" => {
            async {
                let (account, identity, text): (String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?);
                // 只改纯文本时保留 HTML 签名会出现两份不一致的签名; 由调用方决定两者。
                app.update_signature(&account, &identity, &text, "").await?;
                Ok(Value::Null)
            }
            .await
        }
        "UpdateSignatureHTML" => {
            async {
                let (account, identity, html, text): (String, String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?, args.get(3)?);
                app.update_signature(&account, &identity, &text, &html)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return None,
    })
}

/// 一个发件身份, 字段同 Go 的 `Identity`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Identity {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) email: String,
    pub(super) text_signature: String,
    pub(super) html_signature: String,
}

/// 写信面板发件人下拉里的一组身份, 一个账号一组。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComposeIdentityGroup {
    account_id: String,
    account_name: String,
    /// 所属登录的前缀 (主登录为空), `username` / `server` 用来在下拉里标出是哪个登录。
    sign_in: String,
    username: String,
    server: String,
    primary: bool,
    /// 这个账号的发件身份; 取不到 (登录离线、身份读取失败) 的账号不列。
    identities: Vec<Identity>,
}

/// 写信时可以借用的签名: 某个发件身份上已经设好的签名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SignatureOption {
    account_id: String,
    account_name: String,
    identity_id: String,
    name: String,
    email: String,
    text_signature: String,
    html_signature: String,
}

/// 选出发件人下拉里列哪些账号: 写信账号, 加上所有登录里能发信的个人账号。
/// `accounts` 已按登录排好 (ListAccounts)。写信账号不在缓存里时照样排第一, 由调用方去取它的身份。
fn compose_identity_accounts(
    accounts: &[session::Account],
    compose_account: &str,
) -> Vec<session::Account> {
    let (prefix, _) = accountid::split(compose_account);
    let first = accounts
        .iter()
        .find(|a| a.id == compose_account)
        .cloned()
        .unwrap_or_else(|| session::Account {
            id: compose_account.to_owned(),
            sign_in: prefix.to_owned(),
            ..session::Account::default()
        });
    std::iter::once(first)
        .chain(
            accounts
                .iter()
                .filter(|a| a.is_personal && a.features.submission && a.id != compose_account)
                .cloned(),
        )
        .collect()
}

impl App {
    /// 该账号可用的发件身份。
    pub(super) async fn list_identities(
        self: &Arc<Self>,
        account_id: &str,
    ) -> AppResult<Vec<Identity>> {
        let s = self.route(account_id).await?.syncer()?;
        Ok(s.identities(account_id)
            .await?
            .into_iter()
            .map(|id| Identity {
                id: id.id,
                name: id.name,
                email: id.email,
                text_signature: id.text_signature,
                html_signature: id.html_signature,
            })
            .collect())
    }

    async fn accounts_sorted(self: &Arc<Self>) -> AppResult<Vec<session::Account>> {
        self.blocking(session::list_accounts).await
    }

    /// 写信时可选的发件身份: 先是写信账号自己的身份 (回复 / 续编草稿沿用的账号),
    /// 再是各登录里能发信的个人账号的身份, 按登录顺序 (同一登录里默认邮箱在前)。
    /// 一个登录可以有多个个人账号 (czlmail 网关每个上游邮箱一个), 它们都列; 共享邮箱不列, 其身份在该邮箱里写信时才出现。
    async fn list_compose_identities(
        self: &Arc<Self>,
        account_id: &str,
    ) -> AppResult<Vec<ComposeIdentityGroup>> {
        let accounts = self.accounts_sorted().await?;
        let targets = compose_identity_accounts(&accounts, account_id);
        let infos: HashMap<String, (String, String)> = self
            .read_state()
            .sign_ins()
            .map(|si| {
                (
                    si.id.clone(),
                    (si.cfg.username.clone(), si.cfg.server_host.clone()),
                )
            })
            .collect();
        let mut out = Vec::with_capacity(targets.len());
        for (i, acc) in targets.into_iter().enumerate() {
            let ids = match self.list_identities(&acc.id).await {
                Ok(ids) if !ids.is_empty() => ids,
                // 写信账号自己的身份取不到: 报错, 面板显示「没有可用的发件身份」。
                Err(err) if i == 0 => return Err(err),
                _ => continue,
            };
            let (username, server) = infos.get(&acc.sign_in).cloned().unwrap_or_default();
            out.push(ComposeIdentityGroup {
                primary: acc.sign_in == accountid::PRIMARY,
                account_id: acc.id,
                account_name: acc.name,
                sign_in: acc.sign_in,
                username,
                server,
                identities: ids,
            });
        }
        Ok(out)
    }

    /// 所有登录、所有能发信的账号 (含共享邮箱) 里已设签名的发件身份, 按账号顺序。
    /// 写信时用别的身份的签名 (比如用共享邮箱回信时带上自己的签名); 取不到身份的账号跳过。
    async fn list_signatures(self: &Arc<Self>) -> AppResult<Vec<SignatureOption>> {
        let accounts = self.accounts_sorted().await?;
        // 每个账号一次 Identity/get, 并行取。
        let mut tasks = tokio::task::JoinSet::new();
        for (i, acc) in accounts.into_iter().enumerate() {
            if !acc.features.submission {
                continue;
            }
            let app = Arc::clone(self);
            tasks.spawn(async move {
                let found: Vec<SignatureOption> = match app.list_identities(&acc.id).await {
                    Ok(ids) => ids
                        .into_iter()
                        .filter(|id| {
                            !id.html_signature.trim().is_empty()
                                || !id.text_signature.trim().is_empty()
                        })
                        .map(|id| SignatureOption {
                            account_id: acc.id.clone(),
                            account_name: acc.name.clone(),
                            identity_id: id.id,
                            name: id.name,
                            email: id.email,
                            text_signature: id.text_signature,
                            html_signature: id.html_signature,
                        })
                        .collect(),
                    Err(_) => Vec::new(),
                };
                (i, found)
            });
        }
        let mut found: Vec<(usize, Vec<SignatureOption>)> = tasks.join_all().await;
        found.sort_by_key(|(i, _)| *i);
        Ok(found.into_iter().flat_map(|(_, list)| list).collect())
    }

    /// 修改发件身份的签名。服务器不让改这个身份时报 2442, 写信面板据此改为只用在这一封。
    async fn update_signature(
        self: &Arc<Self>,
        account_id: &str,
        identity_id: &str,
        text: &str,
        html: &str,
    ) -> AppResult<()> {
        let s = self.route(account_id).await?.syncer()?;
        match s
            .update_signature(account_id, identity_id, text, html)
            .await
        {
            Ok(()) => Ok(()),
            Err(SyncError::IdentityReadOnly) => Err(AppError::new(
                2442,
                "the server does not allow changing this identity's signature",
            )),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::compose_testing::{Servers, sign_in_both};
    use super::*;
    use crate::{app::testing::TestApp, capability::Features};

    fn account(id: &str, personal: bool, submission: bool) -> session::Account {
        session::Account {
            id: id.to_owned(),
            name: id.to_owned(),
            is_personal: personal,
            sign_in: accountid::split(id).0.to_owned(),
            features: Features {
                submission,
                ..Features::default()
            },
            ..session::Account::default()
        }
    }

    fn ids(list: &[session::Account]) -> Vec<&str> {
        list.iter().map(|a| a.id.as_str()).collect()
    }

    /// 发件人下拉: 写信账号在前, 再是各登录能发信的个人账号; 共享邮箱不列 (Go 的 TestComposeIdentityAccounts)。
    #[test]
    fn test_compose_identity_accounts() {
        let accounts = vec![
            account("c", true, true),
            account("d", false, true),
            account("s2~c", true, true),
            account("s2~e", false, true),
            account("s3~x", true, true),
        ];
        for (compose, want) in [
            ("c", vec!["c", "s2~c", "s3~x"]),
            // 在共享邮箱里写信 (回复): 共享邮箱自己的身份在前, 再是各登录的个人账号 (含同一登录的, #46)。
            ("d", vec!["d", "c", "s2~c", "s3~x"]),
            ("s2~e", vec!["s2~e", "c", "s2~c", "s3~x"]),
            ("s2~c", vec!["s2~c", "c", "s3~x"]),
        ] {
            assert_eq!(
                ids(&compose_identity_accounts(&accounts, compose)),
                want,
                "compose {compose}"
            );
        }
        // 只有一个登录: 只有写信账号这一组。
        let single = vec![account("c", true, true), account("d", false, true)];
        assert_eq!(ids(&compose_identity_accounts(&single, "c")), vec!["c"]);
        // 写信账号不在缓存里也排第一, 带上它的登录前缀。
        let got = compose_identity_accounts(&single, "s9~z");
        assert_eq!(
            (got[0].id.as_str(), got[0].sign_in.as_str()),
            ("s9~z", "s9")
        );
    }

    /// 同一登录里所有能发信的个人账号都列, 共享账号与不能发信的个人账号不列
    /// (Go 的 TestComposeIdentityAccountsSameSignIn)。
    #[test]
    fn test_compose_identity_accounts_same_sign_in() {
        let accounts = vec![
            account("g", true, true),
            account("m", true, true),
            account("ro", true, false),
            account("team", false, false),
            account("s2~a", true, true),
        ];
        assert_eq!(
            ids(&compose_identity_accounts(&accounts, "team")),
            vec!["team", "g", "m", "s2~a"]
        );
        assert_eq!(
            ids(&compose_identity_accounts(&accounts, "m")),
            vec!["m", "g", "s2~a"]
        );
    }

    /// 写信时借用签名: 列出所有登录里已设签名的发件身份, 没设签名的不列, 本机账号 id 带登录前缀
    /// (Go 的 TestListSignaturesAcrossSignIns)。
    #[tokio::test]
    async fn test_list_signatures_across_sign_ins() {
        let s = Servers::one().await;
        let t = TestApp::new();
        sign_in_both(&t, &s).await;
        let local2 = "s2~a";

        assert_eq!(
            t.app.call("ListSignatures", vec![]).await.unwrap(),
            json!([])
        );
        let groups = t
            .app
            .call("ListComposeIdentities", vec![json!(local2)])
            .await
            .unwrap();
        let carol = groups[0]["identities"][0].clone();
        assert_eq!(groups[0]["accountId"], local2);
        t.app
            .call(
                "UpdateSignatureHTML",
                vec![
                    json!(local2),
                    carol["id"].clone(),
                    json!("<p>Carol</p>"),
                    json!("Carol"),
                ],
            )
            .await
            .unwrap();

        let got = t.app.call("ListSignatures", vec![]).await.unwrap();
        let got = got.as_array().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["accountId"], local2);
        assert_eq!(got[0]["identityId"], carol["id"]);
        assert_eq!(got[0]["htmlSignature"], "<p>Carol</p>");
        assert_eq!(got[0]["email"], carol["email"]);
    }

    /// 发件人下拉列出另一台服务器的身份 (Go 的 TestMultiSignInComposeAcrossServers 的第一段)。
    #[tokio::test]
    async fn compose_identities_list_other_sign_ins() {
        let s = Servers::one().await;
        let t = TestApp::new();
        sign_in_both(&t, &s).await;
        let groups = t
            .app
            .call("ListComposeIdentities", vec![json!("a")])
            .await
            .unwrap();
        let groups = groups.as_array().unwrap();
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0]["accountId"], "a");
        assert_eq!(groups[0]["primary"], true);
        assert_eq!(groups[1]["accountId"], "s2~a");
        assert_eq!(groups[1]["signIn"], "s2");
        assert_eq!(groups[1]["username"], "carol@two.test");
        assert_eq!(groups[1]["identities"][0]["email"], "carol@two.test");
        for key in ["accountName", "server"] {
            assert!(groups[0].get(key).is_some());
        }
        // 写信账号的身份取不到 (没有这个登录): 报错。
        assert_eq!(
            t.app
                .call("ListComposeIdentities", vec![json!("s9~a")])
                .await
                .unwrap_err()
                .code,
            2002
        );
    }
}
