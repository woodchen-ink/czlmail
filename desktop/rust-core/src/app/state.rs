//! 应用状态: 缓存库、登录与会话, 以及启动就绪。
//!
//! 登录 (sign-in) 是一组服务器地址 + 凭据, 对应一个 JMAP 会话; 一个会话里可以有多个账号 (个人 + 共享)。
//! 会话的状态 (同步器、凭据失效、授权流程) 都挂在 [`SignIn`] 上, 不直接挂在 App 上。
//! 访问服务器的调用一律经 [`App::route`] 按账号 id 找到所属登录与服务器上的账号 id,
//! 不自己拼或拆账号 id 的前缀 (格式见 [`crate::accountid`])。

use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use jiff::Timestamp;

use super::App;
use crate::{
    AppError, AppResult, accountid,
    config::{Config, ConfigError},
    store::Store,
};

/// 尚未建立会话 (或账号 id 不属于任何登录)。
pub(crate) fn not_signed_in() -> AppError {
    AppError::new(2002, "not signed in")
}

/// 界面传来的登录前缀不存在 (可能刚被移除)。
pub(crate) fn unknown_sign_in(key: &str) -> AppError {
    tracing::debug!(key, "unknown sign-in");
    AppError::new(2021, "unknown sign-in")
}

/// 一个登录的会话, 由同步器实现 (Go 的 `*jmap.Client` + `*syncer.Syncer`)。
///
/// 方法收**本机账号 id** (缓存库里的行都按它存); 直接拼 JMAP 请求的实现用 [`Route::server_id`]。
/// 需要访问服务器的方法后续按需加在这里 (Go 里经 `route` / `syncerFor` 调的 syncer 方法)。
#[async_trait]
pub(crate) trait Session: Send + Sync {
    /// 停掉这个会话的同步循环并停用同步器 (Go 的 `cancelSync` + `Syncer.Stop`), 不等在途的请求。
    /// 在持锁时调用, 不能阻塞。
    fn stop(&self);

    /// 这个会话的同步器。各领域的方法经 [`Route::syncer`] 拿它直接调同步器的方法;
    /// 测试里的假会话没有同步器, 返回 `None`。
    fn syncer(&self) -> Option<Arc<crate::syncer::Syncer>> {
        None
    }

    /// 退出、移除登录时在删密钥库里的凭据之前调用: 让会话的 OAuth 令牌源停止落盘,
    /// 并等在途的落盘做完, 否则一次并发的续期会把刚删掉的令牌写回来。
    async fn retire_credentials(&self) {}

    /// 本地缓存不完整时让服务端补齐文件夹的这一页 (Go 的 `Syncer.FillMailboxPage`)。
    async fn fill_mailbox_page(
        &self,
        account_id: &str,
        mailbox_id: &str,
        offset: usize,
        limit: usize,
    ) -> AppResult<()>;

    /// 让服务端补齐这些文件夹里「未读」的 [offset, offset+limit) (Go 的 `Syncer.FillUnreadPage`)。
    async fn fill_unread_page(
        &self,
        account_id: &str,
        mailbox_ids: &[String],
        offset: usize,
        limit: usize,
    ) -> AppResult<()>;

    /// 本机缓存没有某封邮件时按 id 取它的元数据, 返回取到没有 (Go 的 `Syncer.EnsureEmail`)。
    async fn ensure_email(&self, account_id: &str, email_id: &str) -> AppResult<bool>;

    /// 服务端检索 (Go 的 `Syncer.SearchServer`): 满足任一组条件、在这些文件夹里 (空为整个账号) 的邮件 id,
    /// 本机缺的元数据补进缓存。
    async fn search_server(
        &self,
        account_id: &str,
        queries: &[ServerQuery],
        mailbox_ids: &[String],
        limit: usize,
    ) -> AppResult<Vec<String>>;
}

/// 服务端检索的一组条件, 字段同 Go 的 `syncer.EmailFilter`; 零值不筛选。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ServerQuery {
    pub(crate) text: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) cc: String,
    pub(crate) subject: String,
    pub(crate) body: String,
    pub(crate) after: Option<Timestamp>,
    pub(crate) before: Option<Timestamp>,
    pub(crate) unread: bool,
    pub(crate) read: bool,
    pub(crate) flagged: bool,
    pub(crate) has_attachment: bool,
    pub(crate) min_size: i64,
    pub(crate) max_size: i64,
    pub(crate) not_keywords: Vec<String>,
    /// 不只在这些文件夹里 (「除垃圾邮件与已删除外」)。
    pub(crate) not_only_in: Vec<String>,
}

/// 一个登录的运行时状态, 由 App 的状态锁保护。
pub(crate) struct SignIn {
    /// 该登录在本机账号 id 里的前缀, 主登录为空。
    pub(crate) id: String,
    pub(crate) cfg: Config,
    /// 已建立的会话; `None` 是没连上 (离线退避、退出、失效)。
    pub(crate) session: Option<Arc<dyn Session>>,
    /// 非空表示服务器已明确拒绝保存的凭据, 同步已停, 等用户重新登录。
    /// 内容是带错误码的原因, 会话重新建立时清空。
    pub(crate) reason: String,
    /// 用户退出了这个登录 (Config::signed_out), 会话不连, 缓存保留, 等重新登录。
    pub(crate) signed_out: bool,
    /// 启动时恢复会话的那次连接进行中为真, 期间需要会话的调用等它连上 (见 [`App::route`])。
    /// 不经状态锁读写, 所以是共享的原子量。
    pub(crate) restoring: Arc<AtomicBool>,
    /// 同一时刻只有一次"凭据是否真的失效"的核实在跑 (Go 的 `verifying`)。
    pub(crate) verifying: Arc<AtomicBool>,
    /// 标识这个登录当前的浏览器授权流程, 收尾时据此分辨取消句柄的归属 (Go 的 `flowGen`)。
    pub(crate) flow_gen: u64,
}

impl SignIn {
    pub(crate) fn new(id: &str, cfg: Config) -> Self {
        Self {
            id: id.to_owned(),
            signed_out: cfg.signed_out,
            cfg,
            session: None,
            reason: String::new(),
            restoring: Arc::default(),
            verifying: Arc::default(),
            flow_gen: 0,
        }
    }

    /// 停掉这个登录的同步并丢下会话; 配置、凭据与失效原因不动。返回停掉的会话。
    pub(crate) fn stop(&mut self) -> Option<Arc<dyn Session>> {
        let old = self.session.take();
        if let Some(s) = &old {
            s.stop();
        }
        old
    }
}

impl Default for SignIn {
    fn default() -> Self {
        Self::new(accountid::PRIMARY, Config::default())
    }
}

/// App 的可变状态 (Go 里由 `App.mu` 保护的字段)。
#[derive(Default)]
pub(crate) struct State {
    pub(crate) store: Option<Arc<Store>>,
    /// 主登录。
    pub(crate) primary: SignIn,
    /// 其余登录, 按添加顺序。移除的登录从这里删掉, 前缀不再分配, 所以按前缀找不到就是已移除。
    pub(crate) extra: Vec<SignIn>,
    /// 界面当前语言 (SetUILocale), 还没告知时为空。
    pub(crate) ui_locale: String,
}

impl State {
    /// 按前缀找登录。
    pub(crate) fn sign_in(&self, id: &str) -> Option<&SignIn> {
        if id == accountid::PRIMARY {
            return Some(&self.primary);
        }
        self.extra.iter().find(|s| s.id == id)
    }

    pub(crate) fn sign_in_mut(&mut self, id: &str) -> Option<&mut SignIn> {
        if id == accountid::PRIMARY {
            return Some(&mut self.primary);
        }
        self.extra.iter_mut().find(|s| s.id == id)
    }

    /// 全部登录, 主登录在前。
    pub(crate) fn sign_ins(&self) -> impl Iterator<Item = &SignIn> {
        std::iter::once(&self.primary).chain(self.extra.iter())
    }

    /// 界面当前语言, 还没告知时为源语言。
    pub(crate) fn locale(&self) -> &str {
        if self.ui_locale.is_empty() {
            super::SOURCE_LOCALE
        } else {
            &self.ui_locale
        }
    }
}

/// 某个本机账号 id 落到哪个会话上。
#[derive(Clone)]
pub(crate) struct Route {
    /// 所属登录的前缀。
    pub(crate) sign_in: String,
    pub(crate) session: Arc<dyn Session>,
    /// 服务器认识的账号 id, 直接拼 JMAP 请求时用它; 会话的方法照旧收本机账号 id。
    pub(crate) server_id: String,
}

impl Route {
    /// 这个会话的同步器 (Go 的 `syncerFor`); 会话没有同步器时按未登录报 2002。
    /// 同步器的方法收本机账号 id, 直接拼 JMAP 请求时用 [`Route::server_id`]。
    pub(crate) fn syncer(&self) -> AppResult<Arc<crate::syncer::Syncer>> {
        self.session.syncer().ok_or_else(not_signed_in)
    }
}

/// 会话正在恢复时 route 等它连上的上限。
pub(crate) const ROUTE_WAIT: Duration = Duration::from_secs(20);
const ROUTE_POLL: Duration = Duration::from_millis(200);

/// 启动就绪的信号 (Go 的 `ready` 通道): 读完配置、开好缓存库 (或开库失败) 后置位。
#[derive(Default)]
pub(crate) struct Ready {
    done: Mutex<bool>,
    cv: Condvar,
}

impl Ready {
    pub(crate) fn mark(&self) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.cv.notify_all();
    }

    /// 等就绪, 最多 `timeout`。在阻塞线程上调用。
    pub(crate) fn wait(&self, timeout: Duration) {
        let guard = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self
            .cv
            .wait_timeout_while(guard, timeout, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl App {
    /// 启动: 先读配置建出各登录的状态, 再开缓存库, 然后就绪 (Go `startup` 里只碰本地的部分)。
    ///
    /// 这里不连服务器: 缓存里已有上次同步的邮件, 界面应当立刻可用。返回要在后台恢复会话的登录前缀
    /// (配置过、没有退出的), 由接会话的一方逐个恢复。在阻塞线程上调用。
    pub fn startup(&self) -> Vec<String> {
        // 配置先读: 缓存库打不开时也要知道用户已经登录过, 不能把人赶回登录页。
        let restore = self.load_sign_ins();
        let path = self.data_dir.join("cache.db");
        match Store::open(&path) {
            Ok(store) => {
                self.write_state().store = Some(Arc::new(store));
                tracing::info!(path = %path.display(), "store ready");
            }
            Err(err) => tracing::error!(error = %err, "open store"),
        }
        // 同步写进来的联系人显示名按设置的姓名先后, 要在同步开始前设定。
        self.apply_contact_name_style();
        self.ready.mark();
        // 界面加载完之前的通知与托盘文字也用上次的界面语言。
        if self.restore_ui_locale() {
            let locale = self.current_locale();
            self.ui_locale_told(&locale, true);
        }
        restore
    }

    /// 读 config.json, 建出全部登录的运行时状态 (主登录在前); 返回要恢复会话的登录。
    fn load_sign_ins(&self) -> Vec<String> {
        let file = self.config.load_file().unwrap_or_else(|err| {
            tracing::error!(error = %err, "load config");
            Default::default()
        });
        {
            let mut st = self.write_state();
            st.primary = SignIn::new(accountid::PRIMARY, file.config.clone());
            st.extra = file
                .sign_ins
                .iter()
                .map(|s| SignIn::new(&s.id, s.config.clone()))
                .collect();
        }
        if let Err(err) = self.settle_signed_out_primary() {
            tracing::error!(error = %err, "clear signed-out primary sign-in");
        }
        let st = self.read_state();
        st.sign_ins()
            .filter(|s| !s.cfg.signed_out && s.cfg.configured())
            .map(|s| s.id.clone())
            .collect()
    }

    /// 只剩一个已退出的主登录 (附加登录都移除了) 时, 清掉它的配置, 界面回到登录页。
    pub(crate) fn settle_signed_out_primary(&self) -> Result<bool, ConfigError> {
        {
            let mut st = self.write_state();
            if !st.extra.is_empty() || !st.primary.cfg.signed_out {
                return Ok(false);
            }
            st.primary.cfg = Config::default();
            st.primary.signed_out = false;
        }
        tracing::info!("only a signed-out primary sign-in is left, clearing its config");
        self.config.update_file(|f| {
            if f.sign_ins.is_empty() && f.config.signed_out {
                f.config = Config::default();
            }
            Ok::<(), ConfigError>(())
        })?;
        Ok(true)
    }

    /// 等启动读完配置与缓存库, 最多 `timeout`。在阻塞线程上调用。
    pub(crate) fn wait_ready(&self, timeout: Duration) {
        self.ready.wait(timeout);
    }

    /// 给登录挂上刚建立的会话 (重新登录、重试时先停掉旧的), 清掉失效原因与退出标记。
    /// 找不到这个登录 (认证期间被移除) 时返回 2002, 调用方放弃这次连接。
    pub(crate) fn attach_session(&self, sign_in: &str, session: Arc<dyn Session>) -> AppResult<()> {
        let mut st = self.write_state();
        let si = st.sign_in_mut(sign_in).ok_or_else(not_signed_in)?;
        si.stop();
        si.session = Some(session);
        si.reason.clear();
        si.signed_out = false;
        si.cfg.signed_out = false;
        Ok(())
    }

    /// 停掉一个登录的会话 (退出、失效); 返回停掉的会话, 要删缓存的调用方先等它的在途写入做完。
    pub(crate) fn detach_session(&self, sign_in: &str) -> Option<Arc<dyn Session>> {
        self.write_state().sign_in_mut(sign_in)?.stop()
    }

    /// 把本机账号 id 解析成所属登录的会话与服务器上的账号 id。所有访问服务器的调用都从这里拿会话。
    ///
    /// 启动时会话在后台恢复 (要打网络, 几秒), 这期间界面已经能操作: 点通知冷启动后立刻打开邮件、
    /// 刚启动就点同步, 都会先于会话到达。恢复正在进行时等它连上 (最多 20 秒), 而不是直接报未登录;
    /// 离线退避的间隙里不等, 免得每个操作都卡住。不属于任何登录的账号 id 按未登录处理。
    pub(crate) async fn route(&self, account_id: &str) -> AppResult<Route> {
        self.route_within(account_id, ROUTE_WAIT).await
    }

    /// 同 [`App::route`], 会话正在恢复时最多等 `wait`; 传 0 不等。
    pub(crate) async fn route_within(&self, account_id: &str, wait: Duration) -> AppResult<Route> {
        let deadline = Instant::now() + wait;
        loop {
            match self.route_now(account_id) {
                Ok(route) => return Ok(route),
                Err(Some(restoring)) => {
                    if !restoring.load(Ordering::Acquire) || Instant::now() >= deadline {
                        return Err(not_signed_in());
                    }
                }
                Err(None) => return Err(not_signed_in()),
            }
            tokio::time::sleep(ROUTE_POLL).await;
        }
    }

    /// 不等的路由。没有会话时给出这个登录的"正在恢复"标记, 登录不存在时为 `None`。
    fn route_now(&self, account_id: &str) -> Result<Route, Option<Arc<AtomicBool>>> {
        let (prefix, server_id) = accountid::split(account_id);
        let st = self.read_state();
        let si = st.sign_in(prefix).ok_or(None)?;
        match &si.session {
            Some(session) => Ok(Route {
                sign_in: si.id.clone(),
                session: Arc::clone(session),
                server_id: server_id.to_owned(),
            }),
            None => Err(Some(Arc::clone(&si.restoring))),
        }
    }

    /// 某账号所属登录的用户名 (登录时服务器给出的写法), 不属于任何登录时为空。
    pub(crate) fn username_for(&self, account_id: &str) -> String {
        let (prefix, _) = accountid::split(account_id);
        self.read_state()
            .sign_in(prefix)
            .map(|s| s.cfg.username.clone())
            .unwrap_or_default()
    }

    /// 主登录的用户名。只用于跟主登录走的功能 (笔记、模板); 某个账号的登录名用 [`App::username_for`]。
    pub(crate) fn username(&self) -> String {
        self.read_state().primary.cfg.username.clone()
    }

    /// 主登录的个人账号: 网盘里的模板、AI 设置、受信发件人通讯录都跟它走。
    /// 主登录下可以有多个个人账号 (czlmail 网关每个上游邮箱一个), 取会话 primaryAccounts 指向的那个;
    /// 旧缓存还没记下它时 (升级后第一次连上之前) 退回第一个个人账号。
    pub(crate) fn personal_account_id(&self, store: &Store) -> String {
        let Ok(accounts) = store.accounts() else {
            return String::new();
        };
        let mut first = String::new();
        for acc in accounts.iter().map(|a| &a.account) {
            let (prefix, _) = accountid::split(&acc.id);
            if !acc.is_personal || prefix != accountid::PRIMARY {
                continue;
            }
            if acc.primary {
                return acc.id.clone();
            }
            if first.is_empty() {
                first = acc.id.clone();
            }
        }
        first
    }

    /// 界面当前语言, 还没告知时为源语言。
    pub(crate) fn current_locale(&self) -> String {
        self.read_state().locale().to_owned()
    }

    /// 按界面当前语言翻译后端文案, 规则同界面的 `t()`。
    pub(crate) fn t(&self, source: &str, values: &[&str]) -> String {
        let locale = self.current_locale();
        self.locales.translate(&locale, source, values)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::app::testing::TestApp;

    /// 只记 stop 次数的会话; 别的方法这里用不到。
    #[derive(Default)]
    struct Stub {
        stopped: AtomicUsize,
    }

    #[async_trait]
    impl Session for Stub {
        fn stop(&self) {
            self.stopped.fetch_add(1, Ordering::SeqCst);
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
            _: &[ServerQuery],
            _: &[String],
            _: usize,
        ) -> AppResult<Vec<String>> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn route_finds_the_sign_in_by_prefix() {
        let t = TestApp::with_sign_ins(&[("s2", "https://gw.example/jmap", "gw")]);
        assert_eq!(
            t.app
                .route_within("s2~a", Duration::ZERO)
                .await
                .err()
                .map(|e| e.code),
            Some(2002)
        );

        let stub = Arc::new(Stub::default());
        t.app.attach_session("s2", stub.clone()).unwrap();
        let route = t.app.route("s2~a").await.unwrap();
        assert_eq!(
            (route.sign_in.as_str(), route.server_id.as_str()),
            ("s2", "a")
        );
        // 主登录没有会话, 不属于任何登录的前缀也按未登录处理。
        assert!(t.app.route_within("c", Duration::ZERO).await.is_err());
        assert!(t.app.route_within("s9~a", Duration::ZERO).await.is_err());

        // 换上新会话时旧的停掉; 摘下时再停一次新的。
        t.app
            .attach_session("s2", Arc::new(Stub::default()))
            .unwrap();
        assert_eq!(stub.stopped.load(Ordering::SeqCst), 1);
        assert!(t.app.detach_session("s2").is_some());
        assert!(t.app.attach_session("s9", stub).is_err());
    }

    #[tokio::test]
    async fn route_waits_for_a_restoring_session() {
        let t = TestApp::new();
        let restoring = Arc::clone(&t.app.read_state().primary.restoring);
        restoring.store(true, Ordering::Release);
        let app = Arc::clone(&t.app);
        let attach = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            app.attach_session("", Arc::new(Stub::default())).unwrap();
        });
        assert!(t.app.route("acc").await.is_ok());
        attach.await.unwrap();
    }

    #[test]
    fn personal_account_prefers_the_primary_mail_account() {
        let t = TestApp::new();
        t.accounts(&[
            ("s2~a", true, true),
            ("b", true, false),
            ("c", true, true),
            ("shared", false, false),
        ]);
        assert_eq!(t.app.personal_account_id(&t.store()), "c");
        t.accounts(&[("c", true, false)]);
        assert_eq!(t.app.personal_account_id(&t.store()), "b");
    }
}
