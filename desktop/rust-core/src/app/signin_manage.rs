//! 退出、移除、重试一个登录 (Go `api_signins.go` 的 `signOutOf` / `RemoveSignIn` / `RetrySignIn`、
//! `signins.go` 的 `removeSignIn` / `dropSignIn` / `forgetSignInData`、`session_guard.go` 的 `RetrySession`)。

use std::sync::Arc;

use super::{
    App,
    state::{not_signed_in, unknown_sign_in},
    sync_events::EVENT_ACCOUNTS_CHANGED,
};
use crate::{
    AppError, AppResult, accountid,
    config::{Config, ConfigError},
};

impl App {
    /// 停掉一个登录的同步并删掉它在钥匙串里的凭据, 本地缓存保留。
    ///
    /// 主登录在没有别的登录时照旧清掉配置 (界面回到登录页); 其余情况配置留着并标上 signedOut,
    /// 启动时不连、不提示登录失效, 设置 → 账户里可以重新登录 (同一个用户) 或移除。
    pub(super) async fn sign_out_of(&self, id: &str) -> AppResult<()> {
        // 先撤这个登录的推送: 要用到还在的会话。
        if let Some(app) = self.arc() {
            app.stop_push(id).await;
        }
        let (clear, others, old) = {
            let mut st = self.write_state();
            let others = st.extra.len();
            let si = st.sign_in_mut(id).ok_or_else(|| unknown_sign_in(id))?;
            let old = si.stop();
            si.reason.clear();
            let clear = id == accountid::PRIMARY && others == 0;
            if clear {
                si.cfg = Config::default();
                si.signed_out = false;
            } else {
                si.signed_out = true;
                si.cfg.signed_out = true;
            }
            (clear, others, old)
        };
        // 删凭据之前让令牌源停止落盘: 在途的续期不能把刚删掉的令牌写回来。
        if let Some(old) = old {
            old.retire_credentials().await;
        }

        // 钥匙串条目按配置文件里的用户名存 (登录时输入的写法), 内存里的已换成服务器返回的写法。
        let mut saved = Config::default();
        let written = self.config.update_file(|f| {
            let found = f.sign_in(id).cloned();
            saved = found.clone().unwrap_or_default();
            if clear {
                f.config = Config::default();
                return Ok(());
            }
            // 正在添加、还没落盘, 或刚被移除: 不能把它当成已退出的登录写回配置。
            let Some(mut c) = found else {
                return Ok(());
            };
            c.signed_out = true;
            f.set_sign_in(id, c)
        });
        let deleted = self.delete_credentials(id, saved).await;
        if id == accountid::PRIMARY {
            // 系统里登记的日程提醒 (移动端) 跟着清掉: 退出后不该再替这个账号弹通知。
            self.plan_reminders_soon(true);
        }
        // 退出的登录的日程与联系人从系统日历 / 通讯录里撤掉。
        self.system_sync_soon(None);
        tracing::info!(sign_in = id, others, "signed out");
        if !clear {
            self.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
            self.refresh_unread_soon();
        }
        written.map_err(AppError::from)?;
        deleted
    }

    /// 删掉这个登录保存在密钥库里的凭据; 没存过不算错。
    /// 密钥库调用会阻塞 (Windows 上删后还要读回核对), 放到阻塞线程上做。
    async fn delete_credentials(&self, id: &str, cfg: Config) -> AppResult<()> {
        let (credentials, id) = (self.credentials.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || {
            let mut first = Ok(());
            if !cfg.username.is_empty() && !cfg.session_endpoint.is_empty() {
                first = credentials.delete_password(&cfg.session_endpoint, &cfg.username);
            }
            if !cfg.issuer.is_empty() {
                let res = credentials.delete_token(&id, &cfg.issuer);
                if first.is_ok() {
                    first = res;
                }
            }
            first.map_err(AppError::from)
        })
        .await
        .map_err(|err| {
            tracing::error!(%err, "delete credentials task failed");
            AppError::new(2996, "internal task failed")
        })?
    }

    /// `RemoveSignIn`: 移除一个附加登录及其本机缓存与凭据 (主登录用 SignOut)。
    pub(super) async fn remove_sign_in_by_user(self: &Arc<Self>, id: &str) -> AppResult<()> {
        self.sign_in_by_id(id)?;
        if id != accountid::PRIMARY
            && let Ok(f) = self.config.load_file()
            && let Some(cfg) = f.sign_in(id).cloned()
        {
            // 开启了附加登录同步时别的设备也移除它。
            let res = self
                .blocking(move |a| {
                    a.record_sign_in_removed(&cfg);
                    Ok(())
                })
                .await;
            if let Err(err) = res {
                tracing::warn!(%err, "record removed sign-in");
            }
        }
        let res = self.remove_sign_in(id).await;
        let settled = self.settle_signed_out_primary();
        res?;
        settled?;
        Ok(())
    }

    /// 删掉一个附加登录并通知界面。
    pub(super) async fn remove_sign_in(self: &Arc<Self>, id: &str) -> AppResult<()> {
        let res = self.drop_sign_in(id).await;
        if id != accountid::PRIMARY && res.as_ref().err().is_none_or(|e| e.code != 2002) {
            self.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
            self.refresh_unread_soon();
        }
        res
    }

    /// 删掉一个附加登录: 停掉它的同步, 删掉它的配置、钥匙串里的凭据、账号缓存与按账号记的设置。
    /// 服务器上的数据不受影响。它的前缀不会再分配给以后的登录。
    async fn drop_sign_in(self: &Arc<Self>, id: &str) -> AppResult<()> {
        if id == accountid::PRIMARY {
            return Err(AppError::new(
                2022,
                "the primary sign-in cannot be removed this way",
            ));
        }
        // 先撤推送: 会话还在时连服务器上的订阅一起删。
        self.stop_push(id).await;
        let (old, mut cfg, primary) = {
            let mut st = self.write_state();
            let Some(index) = st.extra.iter().position(|s| s.id == id) else {
                return Err(not_signed_in());
            };
            let mut si = st.extra.remove(index);
            (si.stop(), si.cfg.clone(), st.primary.cfg.clone())
        };
        self.sessions.cancel_flows(Some(id));
        if let Some(old) = old {
            // 删凭据之前让令牌源停止落盘: 在途的续期不能把刚删掉的令牌写回来。
            old.retire_credentials().await;
            // 删缓存之前等在途的写入做完: 之后它们都会被拒, 删完不会再有写回的孤儿行。
            if let Some(syncer) = old.syncer() {
                syncer.close().await;
            }
        }

        // 钥匙串条目按配置文件里的用户名存 (登录时输入的写法), 内存里的已换成服务器返回的写法。
        let mut errors: Vec<AppError> = Vec::new();
        if let Err(err) = self.config.update_file(|f| {
            if let Some(saved) = f.remove_sign_in(id) {
                cfg = saved;
            }
            Ok::<(), ConfigError>(())
        }) {
            errors.push(err.into());
        }
        // 同一个身份不会登录两次; 万一配置被手改成那样, 不能连主登录的密码一起删。
        let shares_primary = cfg.session_endpoint == primary.session_endpoint
            && cfg.username.to_lowercase() == primary.username.to_lowercase();
        if !shares_primary && let Err(err) = self.delete_credentials(id, cfg).await {
            errors.push(err);
        }
        let prefix = id.to_owned();
        if let Err(err) = self.blocking(move |a| a.forget_sign_in_data(&prefix)).await
            && err.code != 2001
        {
            errors.push(err);
        }
        self.forget_own_addresses();
        self.system_sync_soon(None);
        tracing::info!(sign_in = id, "sign-in removed");
        match errors.into_iter().next() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// 删掉某个登录的全部账号缓存, 并把这些账号从按账号 id 记的设置里去掉。
    /// 账号行可能已被清理掉 (撤销共享), 缓存与设置里却还留着: 按前缀而不是按账号表判断。
    pub(super) fn forget_sign_in_data(&self, id: &str) -> AppResult<()> {
        self.store()?.remove_sign_in_data(id)?;
        self.forget_account_settings(&|acc: &str| accountid::split(acc).0 == id)
    }

    /// 用已保存的凭据再连一次某个登录 (主登录即 `RetrySession`: 「登录已失效」提示里的重试,
    /// 服务器迁移、维护期间的拒绝可能是暂时的)。从磁盘读配置: 内存里的用户名已换成服务器返回的写法,
    /// 与密钥库条目名可能不一致。
    pub(super) async fn retry_sign_in(self: &Arc<Self>, id: &str) -> AppResult<()> {
        if id != accountid::PRIMARY {
            self.sign_in_by_id(id)?;
        }
        let f = self.config.load_file()?;
        let cfg = f.sign_in(id).cloned().unwrap_or_default();
        if !cfg.configured() {
            return Err(if id == accountid::PRIMARY {
                not_signed_in()
            } else {
                unknown_sign_in(id)
            });
        }
        Ok(self.restore_session(id, cfg).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::state::SignIn, app::testing::TestApp, config::AUTH_PASSWORD};

    fn host(server: &str) -> Config {
        Config {
            server_host: server.to_owned(),
            session_endpoint: format!("https://{server}/jmap"),
            auth_method: AUTH_PASSWORD.to_owned(),
            ..Config::default()
        }
    }

    /// 退出一个登录: 别的登录照常, 谁的缓存都不删; 配置留着并标上 signedOut。
    /// 主登录在还有别的登录时也这样; 只剩主登录时照旧清掉配置。
    /// 配置里不写用户名与 issuer: 测试不碰系统钥匙串。
    #[tokio::test]
    async fn test_sign_out_of_keeps_other_sign_ins() {
        let t = TestApp::new();
        t.app
            .config
            .update_file(|f| {
                f.config = host("one");
                f.add_sign_in(host("two"));
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        {
            let mut st = t.app.write_state();
            st.primary = SignIn::new("", host("one"));
            st.extra = vec![SignIn::new("s2", host("two"))];
        }
        t.app.sign_out_of("s2").await.unwrap();
        {
            let st = t.app.read_state();
            assert!(st.extra[0].signed_out && !st.primary.signed_out && st.extra.len() == 1);
        }
        let f = t.app.config.load_file().unwrap();
        let c = f.sign_in("s2").unwrap();
        assert!(c.signed_out && c.server_host == "two");
        assert_eq!(t.events.names(), ["session:accounts-changed"]);

        t.app.sign_out_of("").await.unwrap();
        let f = t.app.config.load_file().unwrap();
        assert!(f.config.signed_out && f.config.server_host == "one" && f.sign_ins.len() == 1);

        // 只剩主登录: 配置清空。
        t.app.write_state().extra.clear();
        t.app
            .config
            .update_file(|f| {
                f.sign_ins.clear();
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        t.app.sign_out_of("").await.unwrap();
        let f = t.app.config.load_file().unwrap();
        assert!(!f.config.configured() && f.config.server_host.is_empty());
        assert!(!t.app.read_state().primary.signed_out);
    }

    /// 只记作废次数的会话。
    #[derive(Default)]
    struct Retiring {
        retired: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl crate::app::state::Session for Retiring {
        fn stop(&self) {}
        async fn retire_credentials(&self) {
            self.retired
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        async fn fill_mailbox_page(&self, _: &str, _: &str, _: usize, _: usize) -> AppResult<()> {
            Ok(())
        }
        async fn fill_unread_page(
            &self,
            _: &str,
            _: &[String],
            _: usize,
            _: usize,
        ) -> AppResult<()> {
            Ok(())
        }
        async fn ensure_email(&self, _: &str, _: &str) -> AppResult<bool> {
            Ok(false)
        }
        async fn search_server(
            &self,
            _: &str,
            _: &[crate::app::state::ServerQuery],
            _: &[String],
            _: usize,
        ) -> AppResult<Vec<String>> {
            Ok(Vec::new())
        }
    }

    // 退出与移除登录都先作废会话的凭据 (令牌源停止落盘), 再删密钥库条目。
    #[tokio::test]
    async fn test_sign_out_and_remove_retire_session_credentials() {
        let t = TestApp::new();
        t.app
            .config
            .update_file(|f| {
                f.config = host("one");
                f.add_sign_in(host("two"));
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        {
            let mut st = t.app.write_state();
            st.primary = SignIn::new("", host("one"));
            st.extra = vec![SignIn::new("s2", host("two"))];
        }
        let s2 = Arc::new(Retiring::default());
        t.app.attach_session("s2", s2.clone()).unwrap();
        t.app.sign_out_of("s2").await.unwrap();
        assert_eq!(s2.retired.load(std::sync::atomic::Ordering::SeqCst), 1);

        let s2 = Arc::new(Retiring::default());
        t.app.attach_session("s2", s2.clone()).unwrap();
        t.app.remove_sign_in("s2").await.unwrap();
        assert_eq!(s2.retired.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    // 正在添加、还没写进配置的登录被退出时, 不能把它当成已退出的登录写进配置。
    #[tokio::test]
    async fn test_sign_out_of_unsaved_sign_in_writes_nothing() {
        let t = TestApp::new();
        t.app.config.save(host("one")).unwrap();
        t.app.write_state().extra = vec![SignIn::new("s2", Config::default())];
        t.app.sign_out_of("s2").await.unwrap();
        assert!(t.app.config.load_file().unwrap().sign_ins.is_empty());
    }

    // 主登录已退出、其余登录都移除后回到旧版退出登录的状态: 配置清空, 界面回登录页。
    #[tokio::test]
    async fn test_remove_last_sign_in_clears_signed_out_primary() {
        let t = TestApp::new();
        let primary = Config {
            signed_out: true,
            ..host("one")
        };
        t.app
            .config
            .update_file(|f| {
                f.config = primary.clone();
                f.add_sign_in(host("two"));
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        {
            let mut st = t.app.write_state();
            st.primary = SignIn::new("", primary);
            st.extra = vec![SignIn::new("s2", host("two"))];
        }
        t.accounts(&[("s2~c", true, true), ("c", true, true)]);
        t.app.call("RemoveSignIn", vec!["s2".into()]).await.unwrap();
        let f = t.app.config.load_file().unwrap();
        assert!(!f.config.configured() && f.config.server_host.is_empty() && f.sign_ins.is_empty());
        {
            let st = t.app.read_state();
            assert!(st.primary.cfg.server_host.is_empty() && !st.primary.signed_out);
        }
        // 只删它自己的账号缓存。
        let left: Vec<String> = t
            .store()
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| a.account.id)
            .collect();
        assert_eq!(left, ["c"]);
        // 主登录不能这样移除。
        assert_eq!(t.app.drop_sign_in("").await.unwrap_err().code, 2022);
    }
}
