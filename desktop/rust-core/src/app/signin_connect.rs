//! 建立会话 (Go `app.go` 的 `connect` / `restoreSession` / `persistAccounts`、`session_guard.go` 的 `restoreWithRetry`、
//! `identity.go` 的 `ensureCacheOwner`): 认证、挂上同步器、启动同步循环与启动后的定时任务。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError, atomic::Ordering},
    time::Duration,
};

use async_trait::async_trait;
use jiff::Timestamp;
use serde_json::Value;
use tokio::task::AbortHandle;

use super::{
    App,
    account_looks::{ACCOUNT_LOOK_PREFIX, FAVORITE_FOLDER_PREFIX},
    ai::{AI_KEYRING_KEY, SETTING_AI_KEY_UPDATED_AT},
    drive_sync_ai::AI_SYNCED_SETTINGS,
    message_tags::MESSAGE_TAG_PREFIX,
    session_guard::{ConnectError, Guard, given_up, no_stored_credential, probe_session},
    signature_library::LIBRARY_SIGNATURE_PREFIX,
    state::{ServerQuery, Session},
    sync_events::SessionEvents,
};
use crate::{
    AppError, AppResult, accountid, auth,
    config::{AUTH_PASSWORD, Config},
    jmap::{self, Client},
    store::{self, AccountRow, Capabilities, SETTING_CACHE_OWNER, Store, upsert_accounts},
    syncer::{EmailFilter, Syncer},
};

/// 会话建立后通知界面, 负载为用户名。
const EVENT_CONNECTED: &str = "session:connected";
/// 建立会话的上限: 服务器无响应时报错, 而不是让登录界面一直转圈。
const AUTHENTICATE_TIMEOUT: Duration = Duration::from_secs(45);
/// 启动时恢复会话的重试间隔。
const RESTORE_MIN_DELAY: Duration = Duration::from_secs(5);
const RESTORE_MAX_DELAY: Duration = Duration::from_secs(5 * 60);
/// 正文回填在连上后多久跑: 它会重建对应的 FTS 行, 不该和刚连上时的首轮同步抢写锁。
const BODY_BACKFILL_DELAY: Duration = Duration::from_secs(30);
/// 对账在连上后多久开始。
const RECONCILE_DELAY: Duration = Duration::from_secs(60);
/// 两次邮件对账的最小间隔。增量同步已经处理删除, 对账只是兜底, 一天一次足够。
const RECONCILE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RECONCILED_AT_PREFIX: &str = "reconciledAt:";
/// 等启动读完配置与缓存库的上限。
const READY_WAIT: Duration = Duration::from_secs(30);
/// 恢复会话时密钥库读到「没有」后再读的间隔: 机器很忙时 Windows 凭据管理器会把存在的条目读成不存在 (实测),
/// 直接认作没有凭据会让用户白白重新登录一次。
const CREDENTIAL_REREAD: [Duration; 2] = [Duration::from_millis(100), Duration::from_millis(300)];

/// 读密钥库, 读到「没有」时隔 `pauses` 各再读一次, 仍然没有才算没有。只给恢复会话用:
/// 真没有的条目 (没配 AI 密钥这类) 每次都要多等, 不能放进通用的读取。读出错不重试, 原样返回。
fn read_settled<T, E>(
    pauses: &[Duration],
    mut sleep: impl FnMut(Duration),
    mut read: impl FnMut() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    if let Some(value) = read()? {
        return Ok(Some(value));
    }
    for (i, pause) in pauses.iter().enumerate() {
        sleep(*pause);
        if let Some(value) = read()? {
            tracing::info!(attempt = i + 2, "keychain entry appeared on re-read");
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// 一个登录的会话: 同步器加上跟着它的后台任务 (同步循环、对账、正文回填)。停掉即中止全部任务并停用同步器。
pub(super) struct LiveSession {
    syncer: Arc<Syncer>,
    tasks: Mutex<Tasks>,
    /// 会话用的凭据; 退出、移除登录时经 [`Session::retire_credentials`] 让 OAuth 令牌源停止落盘。
    credentials: Option<auth::Credentials>,
}

#[derive(Default)]
struct Tasks {
    stopped: bool,
    handles: Vec<AbortHandle>,
}

impl LiveSession {
    pub(super) fn new(syncer: Arc<Syncer>) -> Self {
        Self {
            syncer,
            tasks: Mutex::default(),
            credentials: None,
        }
    }

    pub(super) fn with_credentials(mut self, credentials: auth::Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// 登记一个跟着会话走的后台任务; 会话已停时立即中止它。
    pub(super) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.track(tokio::spawn(task).abort_handle());
    }

    /// 登记一个别处启动的、跟着会话走的任务 (笔记调度); 会话已停时立即中止它。
    pub(super) fn track(&self, handle: AbortHandle) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if tasks.stopped {
            handle.abort();
        } else {
            tasks.handles.retain(|h| !h.is_finished());
            tasks.handles.push(handle);
        }
    }
}

#[async_trait]
impl Session for LiveSession {
    fn stop(&self) {
        let handles = {
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            tasks.stopped = true;
            std::mem::take(&mut tasks.handles)
        };
        for h in handles {
            h.abort();
        }
        self.syncer.stop();
    }

    fn syncer(&self) -> Option<Arc<Syncer>> {
        Some(Arc::clone(&self.syncer))
    }

    async fn retire_credentials(&self) {
        if let Some(c) = &self.credentials {
            c.retire().await;
        }
    }

    async fn fill_mailbox_page(
        &self,
        account_id: &str,
        mailbox_id: &str,
        offset: usize,
        limit: usize,
    ) -> AppResult<()> {
        Ok(self
            .syncer
            .fill_mailbox_page(account_id, mailbox_id, to_u64(offset), to_u64(limit))
            .await?)
    }

    async fn fill_unread_page(
        &self,
        account_id: &str,
        mailbox_ids: &[String],
        offset: usize,
        limit: usize,
    ) -> AppResult<()> {
        Ok(self
            .syncer
            .fill_unread_page(account_id, mailbox_ids, to_u64(offset), to_u64(limit))
            .await?)
    }

    async fn ensure_email(&self, account_id: &str, email_id: &str) -> AppResult<bool> {
        Ok(self.syncer.ensure_email(account_id, email_id).await?)
    }

    async fn search_server(
        &self,
        account_id: &str,
        queries: &[ServerQuery],
        mailbox_ids: &[String],
        limit: usize,
    ) -> AppResult<Vec<String>> {
        let filters: Vec<EmailFilter> = queries.iter().map(email_filter).collect();
        Ok(self
            .syncer
            .search_server(account_id, &filters, mailbox_ids, to_u64(limit))
            .await?)
    }
}

fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn email_filter(q: &ServerQuery) -> EmailFilter {
    EmailFilter {
        text: q.text.clone(),
        from: q.from.clone(),
        to: q.to.clone(),
        cc: q.cc.clone(),
        subject: q.subject.clone(),
        body: q.body.clone(),
        after: q.after,
        before: q.before,
        unread: q.unread,
        read: q.read,
        flagged: q.flagged,
        has_attachment: q.has_attachment,
        min_size: q.min_size,
        max_size: q.max_size,
        not_keywords: q.not_keywords.clone(),
        not_only_in: q.not_only_in.clone(),
        ..EmailFilter::default()
    }
}

/// 会话建立后、开始同步前检查登录到的身份 (重复登录同一个人、重新登录时换了人), 见 `signin`。
pub(super) struct Accept {
    pub(super) is_new: bool,
    /// 用户输入的用户名, 浏览器授权时为空。
    pub(super) typed: String,
}

impl App {
    /// 用凭据为这个登录建立 JMAP 会话并启动后台同步。`accept` 非空时在会话建立后、开始同步前检查登录到的身份,
    /// 不通过就放弃这次会话, 缓存里不会留下它的数据; 为空是用已保存的凭据恢复。
    pub(super) async fn connect(
        self: &Arc<Self>,
        sign_in: &str,
        mut cfg: Config,
        credentials: auth::Credentials,
        accept: Option<Accept>,
    ) -> Result<(), ConnectError> {
        let store = self
            .blocking(|a| {
                a.wait_ready(READY_WAIT);
                a.store()
            })
            .await?;

        // 会话建立后的每个请求 (同步、推送、附件) 都经过守卫: 凭据中途失效时没有哪一处会主动报告,
        // 同步循环只会当成断线一直重连。
        let guard = Arc::new(Guard {
            app: Arc::downgrade(self),
            sign_in: sign_in.to_owned(),
            cfg: cfg.clone(),
            credentials: credentials.clone(),
            syncer: OnceLock::new(),
        });
        let watcher = {
            let guard = Arc::clone(&guard);
            auth::Watch::new(credentials.clone(), move || guard.suspect())
        };
        // 同时在途的 API 请求不超过会话公布的上限由客户端自己排队 (`jmap::limit`)。
        let client = match tokio::time::timeout(
            AUTHENTICATE_TIMEOUT,
            Client::connect(&cfg.session_endpoint, Arc::new(watcher)),
        )
        .await
        {
            Ok(Ok(client)) => client,
            Ok(Err(err)) => return Err(classify_auth_failure(&cfg, &credentials, &err).await),
            Err(_) => {
                return Err(ConnectError::Other(AppError::new(
                    2063,
                    "mail server did not respond while opening the session",
                )));
            }
        };
        let session = client.session();
        session.username.clone_into(&mut cfg.username);
        if let Some(accept) = &accept {
            self.accept_identity(sign_in, accept, &cfg)?;
        }

        // 换了人登录就先清掉上一个人的缓存, 再开始同步。只有主登录需要:
        // 附加登录的前缀从不复用, 缓存里不会有上一个人留下的同前缀数据。
        if sign_in == accountid::PRIMARY {
            let (c, sess) = (cfg.clone(), Arc::clone(&session));
            self.blocking(move |a| {
                a.ensure_cache_owner(&c, &|id: &str| sess.accounts.contains_key(id))
                    .map_err(|err| {
                        tracing::error!(error = %err, "reset local cache for new account");
                        AppError::new(2003, "reset local cache for new account")
                    })
            })
            .await?;
        }

        let syncer = Arc::new(
            Syncer::new(client, Arc::clone(&store))
                .with_sign_in(sign_in)
                .with_events(Arc::new(SessionEvents::new(self, sign_in))),
        );
        let _ = guard.syncer.set(Arc::downgrade(&syncer));
        let live = Arc::new(LiveSession::new(Arc::clone(&syncer)).with_credentials(credentials));
        {
            let mut st = self.write_state();
            let Some(si) = st.sign_in_mut(sign_in) else {
                // 认证期间登录被删掉了: 放弃这次连接, 不启动同步、不写账号缓存。
                return Err(given_up());
            };
            // 用已保存凭据的恢复在认证期间被用户退出了 (或只剩主登录时配置已清空) 也一样放弃,
            // 否则凭据已删的登录会带着内存里的旧凭据接着同步; 用户自己重新登录不受影响。
            if accept.is_none() && (si.signed_out || !si.cfg.configured()) {
                return Err(given_up());
            }
            cfg.signed_out = false;
            si.cfg = cfg.clone();
            // 换上新会话 (重新登录、重试连接): 旧会话的同步循环与同步器一并停掉。
            si.stop();
            si.session = Some(live.clone() as Arc<dyn Session>);
            si.reason.clear();
            si.signed_out = false;
        }
        // 这个登录的身份之前可能没取到 (离线、新加的登录), 让「自己的地址」重新取。
        self.forget_own_addresses();

        {
            let (id, sess) = (sign_in.to_owned(), Arc::clone(&session));
            if let Err(err) = self.blocking(move |a| a.persist_accounts(&id, &sess)).await {
                tracing::error!(error = %err, "persist accounts");
            }
        }
        // 程序关着时被撤销的共享: 缓存里有、会话里没有。这里只记下, 之后的重读会话确认了再删。
        syncer.prune_accounts().await;

        live.spawn(run_reconcile(
            Arc::downgrade(self),
            Arc::clone(&syncer),
            sign_in.to_owned(),
        ));
        // 正文回填只跟主登录走: 整库只跑一次。
        if sign_in == accountid::PRIMARY {
            live.spawn(run_body_text_backfill(Arc::clone(&store)));
        }
        self.session_connected(sign_in, &syncer, &live);
        {
            let syncer = Arc::clone(&syncer);
            live.spawn(async move { syncer.run().await });
        }

        tracing::info!(sign_in, username = %cfg.username, accounts = session.accounts.len(), "connected");
        self.emit(EVENT_CONNECTED, vec![Value::from(cfg.username)]);
        Ok(())
    }

    /// 把会话里发现的账号写进缓存 (本机账号 id 带这个登录的前缀), 供界面在离线时也能列出账号。
    /// 能力原样存下 (含定时发送上限这类参数): 离线或会话还没恢复时界面按上次已知的能力显示功能。
    pub(super) fn persist_accounts(&self, sign_in: &str, sess: &jmap::Session) -> AppResult<()> {
        // 一个登录下可以有多个个人账号 (czlmail 网关每个上游邮箱一个), 默认邮箱以 primaryAccounts 为准。
        let primary = sess
            .primary_account(jmap::capability::MAIL)
            .unwrap_or_default();
        let mut rows = Vec::with_capacity(sess.accounts.len());
        let mut caps: HashMap<String, Capabilities> = HashMap::new();
        for (id, acc) in &sess.accounts {
            let local = accountid::join(sign_in, id);
            rows.push(AccountRow {
                id: local.clone(),
                name: acc.name.clone(),
                is_personal: acc.is_personal,
                primary: id == primary,
            });
            let c: Capabilities = acc
                .account_capabilities
                .iter()
                .filter_map(|(uri, raw)| {
                    serde_json::from_str(raw.get())
                        .ok()
                        .map(|v| (uri.clone(), v))
                })
                .collect();
            caps.insert(local, c);
        }
        self.store()?
            .write(|tx| upsert_accounts(tx, &rows, &caps))?;
        Ok(())
    }

    /// 会话建立后、同步开始前确认本机缓存属于这次登录的身份, 不是就清空。`in_session` 回答服务器账号 id
    /// 是否在这次的会话里。
    ///
    /// 退出登录保留缓存, 同一个人重新登录不必重新引导; 但换成另一个人 (或另一台服务器) 时,
    /// 上一个人的邮件会混进新账号的列表, 本机的模板与 AI 设置 (含 API Key) 还会被同步写进新账号的网盘。
    /// 旧版没有记录归属: 缓存里有本次会话看不到的账号时同样视为换人 (宁可多引导一次, 也不混用别人的缓存)。
    pub(super) fn ensure_cache_owner(
        &self,
        cfg: &Config,
        in_session: &dyn Fn(&str) -> bool,
    ) -> AppResult<()> {
        let store = self.store()?;
        let owner = format!("{}\0{}", cfg.session_endpoint, cfg.username.to_lowercase());
        // 没有记录 = 旧缓存或新装, 按空处理。
        let cur = match store.string_setting(SETTING_CACHE_OWNER) {
            Ok(v) => v,
            Err(store::StoreError::NotFound) => String::new(),
            Err(err) => return Err(err.into()),
        };
        if cur == owner {
            return Ok(());
        }
        if cur.is_empty() && !cache_from_other_identity(&store, in_session) {
            store.set_string_setting(SETTING_CACHE_OWNER, &owner)?;
            return Ok(());
        }

        tracing::info!("signed in as a different identity, clearing local cache");
        // 先删掉上一个身份在推送中转的登记 (要读将被清掉的 pushRelay 设置)。在阻塞线程上, 可以等。
        if let (Ok(rt), Some(app)) = (tokio::runtime::Handle::try_current(), self.arc()) {
            rt.block_on(app.forget_push());
        }
        let mut primary_only: Vec<String> =
            AI_SYNCED_SETTINGS.iter().map(|s| (*s).to_owned()).collect();
        primary_only.push(SETTING_AI_KEY_UPDATED_AT.to_owned());
        if !self.read_state().extra.is_empty() {
            // 别的登录的缓存、受信名单、译文不属于主登录的上一个人, 留着; 只清主登录的那份。
            store.reset_primary_identity_data(&primary_only)?;
            self.forget_account_settings(&|acc: &str| {
                accountid::split(acc).0 == accountid::PRIMARY
            })?;
        } else {
            let mut keys = primary_only;
            keys.extend(
                [
                    super::settings::SETTING_MUTED_ACCOUNTS,
                    super::settings::SETTING_UNIFIED_EXCLUDED,
                    "unreadFolders",
                    "defaultIdentities",
                    "defaultComposeAccount",
                    "pushRelay",
                ]
                .map(str::to_owned),
            );
            store.reset_identity_data(&keys)?;
        }
        // 账号名与颜色、先后、收藏的文件夹、附加登录的同步记录、「我的签名」、邮件标签定义同步自主登录的网盘,
        // 换了人改从新网盘取, 上一个人的不留: 留着的墓碑会让新网盘那边的设备移除登录,
        // 留着的签名 (可能含私人电话) 与标签会被同步进新人的网盘。有没有附加登录都清。
        for prefix in [
            ACCOUNT_LOOK_PREFIX,
            "accountOrder:",
            FAVORITE_FOLDER_PREFIX,
            "syncedSignIn:",
            LIBRARY_SIGNATURE_PREFIX,
            MESSAGE_TAG_PREFIX,
        ] {
            store.delete_settings_with_prefix(prefix)?;
        }
        if let Err(err) = self.credentials.keychain().delete_if_exists(AI_KEYRING_KEY) {
            tracing::warn!(error = %err, "clear ai key");
        }
        self.reset_own_addresses();
        store.set_string_setting(SETTING_CACHE_OWNER, &owner)?;
        Ok(())
    }

    /// 用已保存的凭据重建这个登录的会话, 按登录方式分派。
    pub(super) async fn restore_session(
        self: &Arc<Self>,
        sign_in: &str,
        cfg: Config,
    ) -> Result<(), ConnectError> {
        let credentials = if cfg.auth_method == AUTH_PASSWORD {
            let (endpoint, username) = (cfg.session_endpoint.clone(), cfg.username.clone());
            // 密钥库调用会阻塞, 放到阻塞线程上做。
            match self
                .blocking(move |a| {
                    Ok(read_settled(
                        &CREDENTIAL_REREAD,
                        std::thread::sleep,
                        || a.credentials.load_password(&endpoint, &username),
                    )?)
                })
                .await?
            {
                Some(p) if !p.is_empty() => auth::Credentials::Basic {
                    username: cfg.username.clone(),
                    password: p,
                },
                _ => return Err(no_stored_credential()),
            }
        } else {
            self.oauth_credentials_from_store(sign_in, &cfg).await?
        };
        self.connect(sign_in, cfg, credentials, None).await
    }

    async fn oauth_credentials_from_store(
        &self,
        sign_in: &str,
        cfg: &Config,
    ) -> Result<auth::Credentials, ConnectError> {
        let (credentials, id, issuer) = (
            self.credentials.clone(),
            sign_in.to_owned(),
            cfg.issuer.clone(),
        );
        // 密钥库调用会阻塞, 放到阻塞线程上做。
        let loaded = tokio::task::spawn_blocking(move || {
            read_settled(&CREDENTIAL_REREAD, std::thread::sleep, || {
                credentials.load_token(&id, &issuer)
            })
        })
        .await
        .map_err(|err| {
            tracing::error!(%err, "load token task failed");
            AppError::new(2996, "internal task failed")
        })?;
        let Some(token) = loaded.map_err(AppError::from)? else {
            return Err(no_stored_credential());
        };
        // 重新发现一次端点: 服务器升级后地址可能变化。失败时不中断 —— 用缓存的端点通常仍能刷新成功。
        // 按登录时的授权服务器重新发现: 用外部 IdP 登录的会话必须回到 IdP 续期,
        // 不能按邮件服务器公布的授权服务器 (可能是邮件服务器自己) 去找。
        let found = if cfg.issuer.is_empty() {
            auth::discover_for_resource(&cfg.server_host).await
        } else {
            auth::discover(&cfg.issuer).await
        };
        let metadata = found.unwrap_or_else(|err| {
            tracing::warn!(error = %err, "rediscover authorization server, using cached endpoints");
            // 只填 issuer: 端点路径因授权服务器而异, 猜不得; 令牌端点为空时续期失败并明确要求重新登录。
            auth::Metadata {
                issuer: cfg.issuer.clone(),
                ..auth::Metadata::default()
            }
        });
        Ok(self.oauth_credentials(sign_in, cfg, metadata, token.into()))
    }

    /// 自动续期的 OAuth 凭据; 令牌刷新时同步落盘 (服务器可能启用刷新令牌轮换, 不存新值重启后只剩作废的令牌)。
    pub(super) fn oauth_credentials(
        &self,
        sign_in: &str,
        cfg: &Config,
        metadata: auth::Metadata,
        token: auth::Token,
    ) -> auth::Credentials {
        let auth_cfg = auth::Config {
            metadata,
            client_id: cfg.client_id.clone(),
            redirect_uri: cfg.redirect_uri.clone(),
            scopes: cfg.scopes.clone().unwrap_or_default(),
            text: None,
        };
        let store = self.credentials.token_store(sign_in, &cfg.issuer);
        auth::Credentials::OAuth(Arc::new(
            auth_cfg.token_source(Some(token), Some(Arc::new(store))),
        ))
    }

    /// 在启动时恢复一个登录的会话。凭据被拒就提示重新登录; 其它失败 (开机时网络还没好、服务器在维护)
    /// 退避重试, 直到连上 —— 否则离线启动的程序要等到重启才会开始同步。
    pub(super) async fn restore_with_retry(self: Arc<Self>, sign_in: String, cfg: Config) {
        let Some(restoring) = self
            .read_state()
            .sign_in(&sign_in)
            .map(|si| Arc::clone(&si.restoring))
        else {
            return;
        };
        let mut delay = RESTORE_MIN_DELAY;
        loop {
            restoring.store(true, Ordering::Release);
            let res = self.restore_session(&sign_in, cfg.clone()).await;
            restoring.store(false, Ordering::Release);
            let err = match res {
                Ok(()) => return,
                Err(err) => err,
            };
            // 登录在连接途中被删掉了 (connect 放弃时报 2002), 不再重试。
            if err.error().code == 2002 {
                return;
            }
            if err.is_credential() {
                self.require_sign_in(&sign_in, None, err.error().clone());
                return;
            }
            tracing::warn!(sign_in, error = %err.error(), retry_in = ?delay, "restore session failed, will retry");
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(RESTORE_MAX_DELAY);

            // 等待期间用户可能已经自己登录、退出或换了账号, 这时不该再拿旧配置去连。
            let st = self.read_state();
            let superseded = st.sign_in(&sign_in).is_none_or(|si| {
                si.signed_out
                    || si.session.is_some()
                    || !si.reason.is_empty()
                    || si.cfg.session_endpoint != cfg.session_endpoint
                    || si.cfg.auth_method != cfg.auth_method
            });
            if superseded {
                return;
            }
        }
    }

    /// 启动读完配置后, 在后台恢复各个登录的会话 ([`App::startup`] 返回的登录前缀)。
    /// 放后台是因为它要打网络, 挡在启动里会让窗口迟迟不出现。要在 tokio 运行时里调用。
    pub fn restore_sign_ins(self: &Arc<Self>, sign_ins: Vec<String>) {
        for id in sign_ins {
            let cfg = {
                let st = self.read_state();
                match st.sign_in(&id) {
                    Some(si) if !si.signed_out && si.cfg.configured() => {
                        // 在起任务之前标上: 紧接着到达的调用 (点通知冷启动) 也要等它连上。
                        si.restoring.store(true, Ordering::Release);
                        si.cfg.clone()
                    }
                    _ => continue,
                }
            };
            tokio::spawn(Arc::clone(self).restore_with_retry(id, cfg));
        }
    }
}

/// 没有归属记录的旧缓存: 缓存里有本次会话没有的 (主登录的) 账号。
fn cache_from_other_identity(store: &Store, in_session: &dyn Fn(&str) -> bool) -> bool {
    let Ok(cached) = store.accounts() else {
        return false;
    };
    cached.iter().any(|c| {
        let (prefix, id) = accountid::split(&c.account.id);
        // 附加登录的账号 (带前缀) 本来就不在主登录的会话里。
        prefix == accountid::PRIMARY && !in_session(id)
    })
}

/// 会话认证失败时补一次请求拿到真实状态码: 客户端对非 200 只说"失败", 分不出密码错、地址错、服务器不可达,
/// 三种情况用户的补救动作完全不同。
async fn classify_auth_failure(
    cfg: &Config,
    credentials: &auth::Credentials,
    cause: &jmap::JmapError,
) -> ConnectError {
    if let Err(err) = probe_session(cfg, credentials).await {
        return err;
    }
    tracing::warn!(error = %cause, "read mail server session");
    ConnectError::Other(AppError::new(2063, "mail server session could not be read"))
}

/// 把旧缓存里存成 HTML 源码的 body_text 重写成纯文本。整库只跑一次 (标记在库里)。
async fn run_body_text_backfill(store: Arc<Store>) {
    tokio::time::sleep(BODY_BACKFILL_DELAY).await;
    let res =
        tokio::task::spawn_blocking(move || store.backfill_body_text(&crate::htmltext::convert))
            .await;
    match res {
        Ok(Ok(n)) if n > 0 => tracing::info!(emails = n, "rewrote html body text"),
        Ok(Ok(_)) => {}
        Ok(Err(err)) => tracing::warn!(error = %err, "backfill body text"),
        Err(err) => tracing::warn!(%err, "backfill body text task"),
    }
}

/// 连上一分钟后按账号对账, 清掉本地残留的、服务器上早已删除的邮件; 只对账这个登录的账号。
/// 顺带给升级前缓存的邮件补附件名 (补完后这一步只剩一条空查询)。
async fn run_reconcile(app: std::sync::Weak<App>, syncer: Arc<Syncer>, sign_in: String) {
    tokio::time::sleep(RECONCILE_DELAY).await;
    let Some(app) = app.upgrade() else {
        return;
    };
    let Ok(store) = app.store() else {
        return;
    };
    let Ok(accounts) = store.accounts() else {
        return;
    };
    for acc in accounts.into_iter().map(|c| c.account.id) {
        if accountid::split(&acc).0 != sign_in {
            continue;
        }
        match syncer.backfill_attachment_names(&acc).await {
            Ok(n) if n > 0 => {
                tracing::info!(account = %acc, emails = n, "backfilled attachment names");
                app.emit(
                    super::sync_events::EVENT_MAIL_CHANGED,
                    vec![Value::from(acc.clone())],
                );
            }
            Ok(_) => {}
            Err(err) => tracing::warn!(account = %acc, error = %err, "backfill attachment names"),
        }
        let key = format!("{RECONCILED_AT_PREFIX}{acc}");
        let recent = store
            .string_setting(&key)
            .ok()
            .and_then(|v| v.parse::<Timestamp>().ok())
            .and_then(|t| Timestamp::now().duration_since(t).try_into().ok())
            .is_some_and(|d: Duration| d < RECONCILE_INTERVAL);
        if recent {
            continue;
        }
        match syncer.reconcile_emails(&acc).await {
            Ok(n) => {
                let now = Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
                let _ = store.set_string_setting(&key, &now);
                if n > 0 {
                    app.emit(
                        super::sync_events::EVENT_MAIL_CHANGED,
                        vec![Value::from(acc.clone())],
                    );
                    app.refresh_unread_soon();
                }
            }
            Err(err) => tracing::warn!(account = %acc, error = %err, "reconcile emails"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::{
        app::testing::TestApp,
        store::{Email, upsert_emails},
    };

    #[test]
    fn read_settled_rereads_a_missing_entry() {
        // 假的密钥库: 前两次读成不存在, 第三次才有值 (Windows 凭据管理器在机器很忙时的表现)。
        let mut reads = 0;
        let mut slept = Vec::new();
        let got: Result<Option<String>, ()> = read_settled(
            &CREDENTIAL_REREAD,
            |d| slept.push(d),
            || {
                reads += 1;
                Ok((reads >= 3).then(|| "app-password".to_owned()))
            },
        );
        assert_eq!(got, Ok(Some("app-password".to_owned())));
        assert_eq!(reads, 3);
        assert_eq!(slept, CREDENTIAL_REREAD);
    }

    #[test]
    fn read_settled_gives_up_and_does_not_retry_errors() {
        let mut reads = 0;
        let got: Result<Option<String>, ()> = read_settled(
            &CREDENTIAL_REREAD,
            |_| {},
            || {
                reads += 1;
                Ok(None)
            },
        );
        assert_eq!(got, Ok(None));
        assert_eq!(reads, 1 + CREDENTIAL_REREAD.len());

        let mut reads = 0;
        let got: Result<Option<String>, &str> = read_settled(
            &CREDENTIAL_REREAD,
            |_| {},
            || {
                reads += 1;
                Err("keychain locked")
            },
        );
        assert_eq!(got, Err("keychain locked"));
        assert_eq!(reads, 1, "读出错不是「没有」, 不重试");

        let mut reads = 0;
        let got: Result<Option<String>, ()> = read_settled(
            &CREDENTIAL_REREAD,
            |_| panic!("不该等"),
            || {
                reads += 1;
                Ok(Some("x".to_owned()))
            },
        );
        assert_eq!(got, Ok(Some("x".to_owned())));
        assert_eq!(reads, 1);
    }

    fn emails(t: &TestApp) -> usize {
        t.store()
            .read(|db| {
                db.query_row("SELECT COUNT(*) FROM emails", [], |r| r.get::<_, i64>(0))
                    .map_err(store::StoreError::query)
            })
            .unwrap() as usize
    }

    fn put_email(t: &TestApp, account: &str, id: &str, subject: &str) {
        let e = Email {
            id: id.to_owned(),
            subject: subject.to_owned(),
            ..Email::default()
        };
        t.store()
            .write(|tx| upsert_emails(tx, account, &[e]))
            .unwrap();
    }

    fn cfg(endpoint: &str, user: &str) -> Config {
        Config {
            session_endpoint: endpoint.to_owned(),
            username: user.to_owned(),
            ..Config::default()
        }
    }

    fn ids(list: &[&str]) -> impl Fn(&str) -> bool {
        let set: HashSet<String> = list.iter().map(|s| (*s).to_owned()).collect();
        move |id: &str| set.contains(id)
    }

    // 首次登录 (没有归属记录) 不清、同一人重新登录不清、换人登录清空。
    #[test]
    fn test_ensure_cache_owner() {
        let t = TestApp::new();
        t.accounts(&[("c", false, false)]);
        put_email(&t, "c", "m1", "mine");
        let wood = cfg("https://mail.example/jmap/session", "wood@example");
        let other = cfg(&wood.session_endpoint, "appreview@example");

        t.app.ensure_cache_owner(&wood, &ids(&["c"])).unwrap();
        assert_eq!(
            emails(&t),
            1,
            "first sign-in of the cache's own user must keep the cache"
        );
        t.app.ensure_cache_owner(&wood, &ids(&["c"])).unwrap();
        assert_eq!(emails(&t), 1);
        t.app.ensure_cache_owner(&other, &ids(&["u"])).unwrap();
        assert_eq!(
            emails(&t),
            0,
            "a different user must not see the previous user's cache"
        );
    }

    // 换人登录时, 上一个人的「我的签名」与标签定义要清掉; 有附加登录与没有附加登录两条路径都要清。
    #[test]
    fn test_ensure_cache_owner_clears_signatures_and_tags() {
        for with_extra in [false, true] {
            let t = if with_extra {
                TestApp::with_sign_ins(&[("s1", "https://b.example/jmap", "me@b")])
            } else {
                TestApp::new()
            };
            let wood = cfg("https://mail.example/jmap/session", "wood@example");
            let other = cfg(&wood.session_endpoint, "someone@example");
            t.app.ensure_cache_owner(&wood, &ids(&["c"])).unwrap();
            for key in [
                format!("{LIBRARY_SIGNATURE_PREFIX}sig1"),
                format!("{MESSAGE_TAG_PREFIX}$work"),
            ] {
                t.store()
                    .set_string_setting(&key, r#"{"name":"x"}"#)
                    .unwrap();
            }
            t.app.ensure_cache_owner(&other, &ids(&["u"])).unwrap();
            for prefix in [LIBRARY_SIGNATURE_PREFIX, MESSAGE_TAG_PREFIX] {
                let rows = t.store().timed_settings_with_prefix(prefix).unwrap();
                assert!(rows.is_empty(), "withExtra={with_extra}: {prefix} survived");
            }
        }
    }

    // 主登录换了人: 还有别的登录时只清主登录的缓存与设置条目, 别的登录的不动。
    #[test]
    fn test_ensure_cache_owner_keeps_other_sign_ins() {
        let t = TestApp::with_sign_ins(&[("s2", "https://two.example/jmap", "me@two")]);
        t.accounts(&[("c", true, false), ("s2~c", true, false)]);
        put_email(&t, "c", "m1", "old primary");
        put_email(&t, "s2~c", "m1", "second");
        let st = t.store();
        for (k, v) in [
            (SETTING_CACHE_OWNER.to_owned(), "https://one/jmap\0old@one"),
            ("mutedMailAccounts".to_owned(), r#"["c","s2~c"]"#),
            ("reconciledAt:s2~c".to_owned(), "2026-11-24T00:00:00Z"),
            (
                format!("{ACCOUNT_LOOK_PREFIX}https://one/jmap#c"),
                r#"{"name":"Old"}"#,
            ),
        ] {
            st.set_string_setting(&k, v).unwrap();
        }
        t.app
            .ensure_cache_owner(&cfg("https://one/jmap", "new@one"), &ids(&["c"]))
            .unwrap();
        assert!(
            st.email("c", "m1").is_err(),
            "the previous primary user's mail should be gone"
        );
        assert_eq!(st.email("s2~c", "m1").unwrap().summary.subject, "second");
        assert_eq!(
            st.string_setting("mutedMailAccounts").unwrap(),
            r#"["s2~c"]"#
        );
        assert!(!st.string_setting("reconciledAt:s2~c").unwrap().is_empty());
        assert!(
            st.timed_settings_with_prefix(ACCOUNT_LOOK_PREFIX)
                .unwrap()
                .is_empty()
        );
    }
}
