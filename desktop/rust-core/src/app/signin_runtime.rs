//! 会话侧的进程内状态与对外的接线点: 系统通知、浏览器授权、打开请求队列、
//! 「自己的地址」缓存、正在进行的浏览器授权流程。会话生命周期上别的领域要做的事见 `wiring`。
//!
//! 这些都不在 [`super::State`] 里: 它们各有自己的锁, 不与登录状态一起被持有。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use tokio::sync::watch;

use super::{App, open_requests::OpenRequest, own_addresses};
use crate::{
    auth,
    notify::{self, Notification},
    shell::DesktopHost,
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
    browser: RwLock<Option<Arc<dyn auth::Browser>>>,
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

    /// 打开授权页用的浏览器: 宿主登记过就用它, 否则交给桌面壳的「用系统浏览器打开」。
    pub(super) fn browser(
        &self,
        desktop: Option<Arc<dyn DesktopHost>>,
    ) -> Option<Arc<dyn auth::Browser>> {
        if let Some(b) = read(&self.browser) {
            return Some(b);
        }
        Some(Arc::new(HostBrowser(desktop?)))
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

    /// 浏览器授权用的浏览器 (iOS 换成应用内的认证会话); 不设时用桌面壳的系统浏览器。
    pub fn set_browser(&self, browser: Arc<dyn auth::Browser>) {
        write(&self.sessions.browser, browser);
    }

    /// 唤出主窗口 (窗口可能正缩在托盘里)。
    pub(super) fn show_window(&self) {
        if let Some(host) = self.desktop_host() {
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
