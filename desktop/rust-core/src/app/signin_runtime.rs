//! 会话侧的进程内状态与对外的接线点: 系统通知、宿主窗口、浏览器授权、打开请求队列、
//! 「自己的地址」缓存、正在进行的浏览器授权流程, 以及别的领域挂在会话生命周期上的钩子 ([`SessionHooks`])。
//!
//! 这些都不在 [`super::State`] 里: 它们各有自己的锁, 不与登录状态一起被持有。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use tokio::sync::watch;

use super::{App, open_requests::OpenRequest, own_addresses};
use crate::{
    auth, avatar,
    config::Config,
    notify::{self, Notification},
    shell::DesktopHost,
    syncer::Syncer,
};

/// 发系统通知的一方。正式运行时是平台通知 ([`notify::Notifier`]); 测试换成记下来的假实现, 不真的弹。
pub(crate) trait NotifySink: Send + Sync {
    /// 发一条通知。失败只记日志 —— 用户可能在系统设置里关掉了通知, 那是他的选择。
    fn notify(&self, n: &Notification);
}

impl NotifySink for notify::Notifier {
    fn notify(&self, n: &Notification) {
        if let Err(err) = notify::Notifier::notify(self, n) {
            tracing::debug!(error = %err, "send notification");
        }
    }
}

/// 别的领域挂在会话生命周期上的事 (Go `connect` / `signOutOf` / `dropSignIn` 等处直接调用的
/// 笔记、推送、提醒、网盘同步、预取正文)。全部在锁外调用, 实现不能阻塞: 要联网的自己起任务。
/// 没挂实现时什么都不做。
pub(crate) trait SessionHooks: Send + Sync {
    /// 一个登录连上了、同步循环即将开始 (Go: 主登录 `runNotes`; 每个登录 `primePush` + `runPush`;
    /// `planRemindersSoon`)。同步器停用 ([`Syncer::stopped`]) 后实现方的后台任务应自行结束。
    fn connected(&self, _sign_in: &str, _syncer: &Arc<Syncer>) {}
    /// 某账号的邮件落库了 (Go: `prefetchRecent`)。
    fn mail_changed(&self, _account_id: &str) {}
    /// 某账号的日历 / 通讯录 / 文件落库了, `type_name` 为空表示全部类型
    /// (Go: `wakeNotes`、`planRemindersSoon`、主登录个人账号网盘变化时 `syncDriveSoon`)。
    fn pim_changed(&self, _account_id: &str, _type_name: &str) {}
    /// 运行中重读会话发现账号增减 (Go: `pushSettingsChanged`)。
    fn accounts_changed(&self, _sign_in: &str) {}
    /// 这个账号的新邮件已由推送通知过, 同步时不再弹 (Go: `pushCovers`)。
    fn push_covers(&self, _account_id: &str) -> bool {
        false
    }
    /// 一个登录即将退出或移除, 会话还在 (Go: `stopPush`)。
    fn signing_out(&self, _sign_in: &str) {}
    /// 一个登录退出了 (Go: 主登录退出时 `planRemindersSoon(true)` 清掉系统里登记的提醒)。
    fn signed_out(&self, _sign_in: &str) {}
    /// 一个登录添加或重新登录成功 (Go: `recordSignIn`, 附加登录跨设备同步)。
    fn sign_in_recorded(&self, _sign_in: &str) {}
    /// 一个附加登录即将被用户移除, `cfg` 是配置文件里它的配置 (Go: `recordSignInRemoved`)。
    fn sign_in_removing(&self, _sign_in: &str, _cfg: &Config) {}
    /// 主登录换了人, 本机缓存已清空 (Go: `ensureCacheOwner` 里的 `forgetPush`)。
    fn identity_reset(&self) {}
}

/// 正在进行的浏览器授权流程 (Go 的 `cancelFlow` + `flowGen`)。
#[derive(Default)]
struct Flows {
    next_gen: u64,
    /// 登录前缀 → (代次, 取消信号)。
    active: HashMap<String, (u64, watch::Sender<bool>)>,
}

#[derive(Default)]
pub(crate) struct Runtime {
    notifier: RwLock<Option<Arc<dyn NotifySink>>>,
    host: RwLock<Option<Arc<dyn DesktopHost>>>,
    browser: RwLock<Option<Arc<dyn auth::Browser>>>,
    hooks: RwLock<Option<Arc<dyn SessionHooks>>>,
    avatars: RwLock<Option<Arc<avatar::Service>>>,
    flows: Mutex<Flows>,
    /// 外部打开请求 (mailto、czlmail:// 链接、.eml / .ics、点了通知), 界面加载完后来取。
    pub(super) opens: Mutex<Vec<OpenRequest>>,
    pub(super) own: own_addresses::Cache,
}

fn read<T: Clone>(slot: &RwLock<Option<T>>) -> Option<T> {
    slot.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn write<T>(slot: &RwLock<Option<T>>, value: T) {
    *slot.write().unwrap_or_else(PoisonError::into_inner) = Some(value);
}

impl Runtime {
    pub(super) fn notifier(&self) -> Option<Arc<dyn NotifySink>> {
        read(&self.notifier)
    }

    pub(super) fn host(&self) -> Option<Arc<dyn DesktopHost>> {
        read(&self.host)
    }

    pub(super) fn hooks(&self) -> Option<Arc<dyn SessionHooks>> {
        read(&self.hooks)
    }

    pub(super) fn avatars(&self) -> Option<Arc<avatar::Service>> {
        read(&self.avatars)
    }

    /// 打开授权页用的浏览器: 宿主登记过就用它, 否则交给桌面壳的「用系统浏览器打开」。
    pub(super) fn browser(&self) -> Option<Arc<dyn auth::Browser>> {
        if let Some(b) = read(&self.browser) {
            return Some(b);
        }
        let host = self.host()?;
        Some(Arc::new(HostBrowser(host)))
    }

    /// 为这个登录登记一次授权流程, 同时中止所有未结束的流程 (回环端口与注册过的回调地址是共用的,
    /// 同一时刻只跑一个)。返回代次与取消信号。
    pub(super) fn begin_flow(&self, sign_in: &str) -> (u64, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        let mut flows = self.flows.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, (_, cancel)) in flows.active.drain() {
            cancel.send_replace(true);
        }
        flows.next_gen += 1;
        let generation = flows.next_gen;
        flows.active.insert(sign_in.to_owned(), (generation, tx));
        (generation, rx)
    }

    /// 只清理仍属于本次流程的句柄: 被中止的旧流程随后也会走到这里, 不比代次会擦掉新流程的句柄。
    pub(super) fn end_flow(&self, sign_in: &str, generation: u64) {
        let mut flows = self.flows.lock().unwrap_or_else(PoisonError::into_inner);
        if flows
            .active
            .get(sign_in)
            .is_some_and(|(g, _)| *g == generation)
        {
            flows.active.remove(sign_in);
        }
    }

    /// 中止某个登录 (`None` 为全部) 正在进行的授权流程。
    pub(super) fn cancel_flows(&self, sign_in: Option<&str>) {
        let mut flows = self.flows.lock().unwrap_or_else(PoisonError::into_inner);
        let ids: Vec<String> = flows
            .active
            .keys()
            .filter(|id| sign_in.is_none_or(|s| s == id.as_str()))
            .cloned()
            .collect();
        for id in ids {
            if let Some((_, cancel)) = flows.active.remove(&id) {
                cancel.send_replace(true);
            }
        }
    }
}

/// 用桌面壳的「用系统浏览器打开」打开授权页。
struct HostBrowser(Arc<dyn DesktopHost>);

impl auth::Browser for HostBrowser {
    fn open(&self, url: &str) -> std::io::Result<()> {
        self.0.open_url(url);
        Ok(())
    }
}

impl App {
    /// 系统通知 (正式运行时由 [`App::init_notifier`] 设置)。
    pub(crate) fn set_notifier(&self, notifier: Arc<dyn NotifySink>) {
        write(&self.sessions.notifier, notifier);
    }

    /// 准备平台通知并把点击接到打开请求队列。失败只记日志 —— 收不到通知远不如收不到邮件严重。
    pub fn init_notifier(self: &Arc<Self>, app: &notify::App) {
        let notifier = match notify::Notifier::new(app) {
            Ok(n) => n,
            Err(err) => {
                tracing::warn!(error = %err, "system notifications unavailable");
                return;
            }
        };
        let weak = Arc::downgrade(self);
        notifier.on_activated(move |action_id| {
            if let Some(app) = weak.upgrade() {
                app.notification_activated(&action_id);
            }
        });
        self.set_notifier(Arc::new(notifier));
    }

    /// 桌面壳的宿主能力 (唤出窗口、用系统浏览器打开授权页)。
    pub(crate) fn set_session_host(&self, host: Arc<dyn DesktopHost>) {
        write(&self.sessions.host, host);
    }

    /// 浏览器授权用的浏览器 (iOS 换成应用内的认证会话); 不设时用桌面壳的系统浏览器。
    pub fn set_browser(&self, browser: Arc<dyn auth::Browser>) {
        write(&self.sessions.browser, browser);
    }

    /// 新邮件到达时预热发件人头像用的头像服务 (与 `/czl-avatar` 同一个)。
    pub fn set_avatar_service(&self, avatars: Arc<avatar::Service>) {
        write(&self.sessions.avatars, avatars);
    }

    /// 别的领域挂在会话生命周期上的钩子。
    pub(crate) fn set_session_hooks(&self, hooks: Arc<dyn SessionHooks>) {
        write(&self.sessions.hooks, hooks);
    }

    /// 唤出主窗口 (窗口可能正缩在托盘里)。
    pub(super) fn show_window(&self) {
        if let Some(host) = self.sessions.host() {
            host.show_window();
        }
    }

    /// 发一条系统通知; 没有通知器 (测试、通知不可用) 时什么都不做。
    pub(super) fn send_notification(&self, n: &Notification) {
        if let Some(notifier) = self.sessions.notifier() {
            notifier.notify(n);
        }
    }
}
