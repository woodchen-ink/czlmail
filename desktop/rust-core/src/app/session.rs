//! 会话状态的本地部分与账号列表 (Go `api.go` / `api_signins.go` 里只读本地的方法)。

use std::{collections::HashMap, sync::atomic::Ordering, time::Duration};

use serde::Serialize;
use serde_json::Value;

use super::{App, LocalMethod, account_order, args::reply};
use crate::{AppResult, accountid, capability, upstream};

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetSessionStatus" => |a, _| reply(get_session_status(a)),
        "ListSignIns" => |a, _| reply(list_sign_ins(a)?),
        "ListAccounts" => |a, _| reply(list_accounts(a)?),
        "SetAccountOrder" => |a, args| {
            let keys: Option<Vec<String>> = args.get(0)?;
            account_order::set_account_order(a, &keys.unwrap_or_default())?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 界面启动时判断该显示登录页还是邮件页的依据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionStatus {
    /// 配置文件里已有服务器与客户端信息。
    configured: bool,
    /// 会话已建立, 可以收发。
    connected: bool,
    username: String,
    server: String,
    /// 登录方式 (password / oauth), 重新登录时界面据此预选。
    auth_method: String,
    /// 服务器已拒绝保存的凭据, 必须重新登录; 断网不会置位。`sign_in_reason` 是带错误码的原因。
    sign_in_required: bool,
    sign_in_reason: String,
    /// 用户退出了主登录, 但还有别的登录在用: 主登录的缓存还在, 可以重新登录。
    signed_out: bool,
}

/// 等启动就绪的上限 (Go `GetSessionStatus` 的 `waitReady(15s)`)。
const STATUS_READY_WAIT: Duration = Duration::from_secs(15);

fn get_session_status(a: &App) -> SessionStatus {
    a.wait_ready(STATUS_READY_WAIT);
    // 界面第一次问会话状态 = 前端脚本跑起来了; 与 `startup done` / `dom ready` 一起看启动慢在哪一段。
    static FIRST_STATUS: std::sync::Once = std::sync::Once::new();
    FIRST_STATUS.call_once(|| {
        tracing::info!(since_start = ?crate::launch::since_start(), "frontend asked session status");
    });
    let st = a.read_state();
    let si = &st.primary;
    SessionStatus {
        configured: si.cfg.configured(),
        connected: si.session.is_some(),
        username: si.cfg.username.clone(),
        server: si.cfg.server_host.clone(),
        auth_method: si.cfg.auth_method.clone(),
        sign_in_required: !si.reason.is_empty(),
        sign_in_reason: si.reason.clone(),
        signed_out: si.signed_out,
    }
}

/// 设置 → 账户里一个登录的状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SignInInfo {
    /// 登录前缀, 主登录为空。
    id: String,
    primary: bool,
    server: String,
    username: String,
    auth_method: String,
    /// 会话已建立; `restoring` 表示启动时正在连。都为假且 `sign_in_required` 为假时是离线, 在退避重试。
    connected: bool,
    restoring: bool,
    /// 用户退出了这个登录: 不同步, 缓存保留, 可以重新登录或移除。
    signed_out: bool,
    /// 服务器拒绝了保存的凭据, 这个登录的同步已停。
    sign_in_required: bool,
    sign_in_reason: String,
    /// 这个登录下的本机账号 id (个人与共享)。
    accounts: Vec<String>,
}

/// 列出全部登录, 主登录在前。主登录未配置 (还没登录过) 时不列。
fn list_sign_ins(a: &App) -> AppResult<Vec<SignInInfo>> {
    let accounts = a.store()?.accounts()?;
    let st = a.read_state();
    Ok(st
        .sign_ins()
        .filter(|si| si.cfg.configured() || si.session.is_some())
        .map(|si| SignInInfo {
            id: si.id.clone(),
            primary: si.id == accountid::PRIMARY,
            server: si.cfg.server_host.clone(),
            username: si.cfg.username.clone(),
            auth_method: si.cfg.auth_method.clone(),
            connected: si.session.is_some(),
            restoring: si.restoring.load(Ordering::Acquire),
            signed_out: si.signed_out,
            sign_in_required: !si.reason.is_empty(),
            sign_in_reason: si.reason.clone(),
            accounts: accounts
                .iter()
                .map(|c| &c.account.id)
                .filter(|id| accountid::split(id).0 == si.id)
                .cloned()
                .collect(),
        })
        .collect())
}

/// 界面上的账号 (Go 的 `store.Account`)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Account {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) is_personal: bool,
    /// 账号所属登录的前缀 (主登录为空), 按账号 id 填写, 不存库。
    pub(super) sign_in: String,
    /// 所属登录的服务器主机名; 侧栏在一个登录下有多个邮箱或网关邮箱时用它作这一节的标题。
    pub(super) sign_in_host: String,
    /// 会话 primaryAccounts 的邮件账号指向它 (登录的默认邮箱)。
    pub(super) primary: bool,
    /// 账号所在服务器公布的功能, 取自上次连上时存下的能力 (离线时照用); 从没连上过时全部为真。
    pub(super) features: capability::Features,
    /// czlmail 网关账号背后上游邮箱的状态; 不是网关账号时为空。
    pub(super) upstream: Option<upstream::Info>,
}

/// 列出全部账号: 按登录分组 (默认主登录在前, 其余按添加顺序), 组内个人账号在前;
/// 用户在设置里排过先后时按它排 (见 `account_order`)。
pub(super) fn list_accounts(a: &App) -> AppResult<Vec<Account>> {
    let cached = a.store()?.accounts()?;
    let (order, hosts): (HashMap<String, usize>, HashMap<String, String>) = {
        let st = a.read_state();
        let order = st
            .sign_ins()
            .enumerate()
            .map(|(i, si)| (si.id.clone(), i))
            .collect();
        let hosts = st
            .sign_ins()
            .map(|si| (si.id.clone(), si.cfg.server_host.clone()))
            .collect();
        (order, hosts)
    };
    let mut list: Vec<Account> = cached
        .into_iter()
        .map(|c| {
            let sign_in = accountid::split(&c.account.id).0.to_owned();
            Account {
                sign_in_host: hosts.get(&sign_in).cloned().unwrap_or_default(),
                sign_in,
                features: capability::decode(&c.capabilities),
                upstream: upstream::decode(&c.capabilities),
                id: c.account.id,
                name: c.account.name,
                is_personal: c.account.is_personal,
                primary: c.account.primary,
            }
        })
        .collect();
    let sign_ins = a
        .look_sign_ins()
        .into_iter()
        .map(|si| (si.id.clone(), si))
        .collect();
    // 稳定排序保留库里的「个人在前、按名称」。
    account_order::sort_accounts(&mut list, &a.stored_account_order(), &sign_ins, &order);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::{app::testing::TestApp, config::Config};

    #[tokio::test]
    async fn session_status_of_a_fresh_install() {
        let t = TestApp::new();
        let status = t.app.call("GetSessionStatus", vec![]).await.unwrap();
        assert_eq!(
            status,
            json!({
                "configured": false, "connected": false, "username": "", "server": "",
                "authMethod": "", "signInRequired": false, "signInReason": "", "signedOut": false,
            })
        );
        assert_eq!(t.app.call("ListSignIns", vec![]).await.unwrap(), json!([]));
    }

    /// 启动时从 config.json 读出登录; 只剩一个已退出的主登录时清掉它的配置。
    #[test]
    fn startup_reads_sign_ins_from_config() {
        let t = TestApp::new();
        let cfg = Config {
            server_host: "mail.example".into(),
            session_endpoint: "https://mail.example/jmap".into(),
            auth_method: crate::config::AUTH_PASSWORD.into(),
            username: "me@example".into(),
            ..Config::default()
        };
        t.app
            .config
            .update_file(|f| {
                f.config = cfg.clone();
                let id = f.add_sign_in(Config {
                    signed_out: true,
                    ..cfg.clone()
                });
                assert_eq!(id, "s2");
                Ok::<(), crate::config::ConfigError>(())
            })
            .unwrap();
        let restore = t.app.startup();
        assert_eq!(restore, [""]);
        t.accounts(&[("acc", true, true), ("s2~acc", true, true)]);
        let list = list_sign_ins(&t.app).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].primary, list[0].accounts.clone()),
            (true, vec!["acc".to_owned()])
        );
        assert_eq!((list[1].id.as_str(), list[1].signed_out), ("s2", true));
        let status = get_session_status(&t.app);
        assert!(status.configured && !status.connected && status.server == "mail.example");

        // 附加登录移除后只剩已退出的主登录: 配置清空。
        t.app
            .config
            .update_file(|f| {
                f.sign_ins.clear();
                f.config.signed_out = true;
                Ok::<(), crate::config::ConfigError>(())
            })
            .unwrap();
        assert!(t.app.startup().is_empty());
        assert!(!get_session_status(&t.app).configured);
        assert_eq!(t.app.config.load().unwrap(), Config::default());
    }

    #[test]
    fn list_accounts_fills_sign_in_fields() {
        let t = TestApp::with_sign_ins(&[("s2", "https://gw.example/jmap", "gw")]);
        {
            let mut st = t.app.write_state();
            st.primary.cfg.server_host = "mail.example".into();
            st.extra[0].cfg.server_host = "gw.example".into();
        }
        t.accounts(&[
            ("s2~g", true, true),
            ("c", true, true),
            ("shared", false, false),
        ]);
        let list = list_accounts(&t.app).unwrap();
        let got: Vec<(&str, &str, &str)> = list
            .iter()
            .map(|a| (a.id.as_str(), a.sign_in.as_str(), a.sign_in_host.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("c", "", "mail.example"),
                ("shared", "", "mail.example"),
                ("s2~g", "s2", "gw.example")
            ]
        );
        // 从没连上过的账号功能全部当作支持, 不是网关账号时 upstream 为 null。
        let v = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(v["features"]["submission"], json!(true));
        assert_eq!(v["upstream"], json!(null));
        let _ = Arc::clone(&t.app);
    }
}
