//! 自己的全部地址 (Go `events.go` 的 `ownAddresses` / `OwnAddresses`): 所有登录的登录名 + 所有账号的发件身份
//! (含别名、共享账号的身份)。新邮件通知、推送过滤、回复时排除自己、界面里的「我」都用它。
//!
//! 取身份要打网络, 一律在锁外并行做, 每个请求限时: 某个登录有会话但服务器连不上时,
//! 新邮件通知、写信、阅读栏、MCP 都不能跟着等 HTTP 超时。已经有结果时过期了先返回旧结果, 后台刷新;
//! 取不到的账号沿用上次取到的身份。

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use tokio::sync::Notify;

use super::App;

/// 自己的地址 (小写)。
pub(crate) type Addresses = Arc<BTreeSet<String>>;

const TTL: Duration = Duration::from_secs(10 * 60);
/// 有账号的身份没取到 (登录离线、还在连) 时的缓存时长: 等它连上后尽快补上。
const RETRY_TTL: Duration = Duration::from_secs(60);
/// 取一个账号身份的上限。
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Inner {
    /// 取到的时刻; `None` 表示过期 (登录、账号增减之后)。
    at: Option<Instant>,
    ttl: Duration,
    addrs: Option<Addresses>,
    /// 各账号上次取到的发件身份地址, 取不到时沿用。
    per_account: HashMap<String, Vec<String>>,
    /// 有一次刷新正在进行, 别的调用方不再另起一次; 还没有任何结果的调用方等它。
    refreshing: Option<Arc<Notify>>,
}

enum Step {
    Done(Addresses),
    Wait(Arc<Notify>),
    Refresh(Option<Addresses>),
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<Inner>);

impl Cache {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl App {
    /// 自己的全部地址 (小写)。
    pub(crate) async fn own_addresses(self: &Arc<Self>) -> Addresses {
        loop {
            let step = {
                let mut c = self.sessions.own.lock();
                match (&c.addrs, c.at, &c.refreshing) {
                    (Some(addrs), Some(at), _) if at.elapsed() < c.ttl => {
                        Step::Done(Arc::clone(addrs))
                    }
                    // 过期的旧结果先用着, 刷新完会换上。
                    (Some(addrs), _, Some(_)) => Step::Done(Arc::clone(addrs)),
                    (None, _, Some(done)) => Step::Wait(Arc::clone(done)),
                    (stale, _, None) => {
                        let stale = stale.clone();
                        c.refreshing = Some(Arc::new(Notify::new()));
                        Step::Refresh(stale)
                    }
                }
            };
            let waiter = match step {
                Step::Done(addrs) => return addrs,
                Step::Refresh(Some(stale)) => {
                    let app = Arc::clone(self);
                    tokio::spawn(async move {
                        app.refresh_own_addresses().await;
                    });
                    return stale;
                }
                Step::Refresh(None) => return self.refresh_own_addresses().await,
                Step::Wait(done) => done,
            };
            let notified = waiter.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // 登记好等待后再看一次: 刷新可能正好在登记之前结束。
            if self.sessions.own.lock().refreshing.is_none() {
                continue;
            }
            notified.await;
        }
    }

    /// 重新取一遍并写进缓存。调用方已登记了 `refreshing`。
    async fn refresh_own_addresses(self: &Arc<Self>) -> Addresses {
        let last = self.sessions.own.lock().per_account.clone();
        let mut out: BTreeSet<String> = self
            .read_state()
            .sign_ins()
            .map(|si| si.cfg.username.to_lowercase())
            .filter(|u| !u.is_empty())
            .collect();

        let accounts: Vec<String> = self
            .store()
            .ok()
            .and_then(|s| s.accounts().ok())
            .map(|list| list.into_iter().map(|a| a.account.id).collect())
            .unwrap_or_default();
        let mut fetches = tokio::task::JoinSet::new();
        for acc in accounts {
            let app = Arc::clone(self);
            fetches.spawn(async move {
                let got = tokio::time::timeout(FETCH_TIMEOUT, app.identity_addresses(&acc)).await;
                (acc, got.ok().flatten())
            });
        }
        let mut per = HashMap::new();
        let mut complete = true;
        while let Some(joined) = fetches.join_next().await {
            let Ok((acc, got)) = joined else {
                complete = false;
                continue;
            };
            match got {
                Some(addrs) => {
                    per.insert(acc, addrs);
                }
                None => {
                    complete = false;
                    if let Some(prev) = last.get(&acc) {
                        per.insert(acc, prev.clone());
                    }
                }
            }
        }
        out.extend(per.values().flatten().cloned());
        let addrs = Arc::new(out);

        let mut c = self.sessions.own.lock();
        c.addrs = Some(Arc::clone(&addrs));
        c.per_account = per;
        c.at = Some(Instant::now());
        c.ttl = if complete { TTL } else { RETRY_TTL };
        if let Some(done) = c.refreshing.take() {
            done.notify_waiters();
        }
        addrs
    }

    /// 一个账号的发件身份地址 (小写); 会话正在恢复时不等, 取不到时为 `None`。
    async fn identity_addresses(&self, account_id: &str) -> Option<Vec<String>> {
        let route = self.route_within(account_id, Duration::ZERO).await.ok()?;
        let syncer = route.syncer().ok()?;
        let list = syncer.identities(account_id).await.ok()?;
        Some(list.into_iter().map(|i| i.email.to_lowercase()).collect())
    }

    /// 让下次重新取 (登录增减、账号增减之后); 取到之前先用旧结果, 取不到的账号沿用上次的身份。
    pub(super) fn forget_own_addresses(&self) {
        self.sessions.own.lock().at = None;
    }

    /// 连同上次的结果一起丢掉: 主登录换了人, 上一个人的地址不能再算自己的。
    pub(super) fn reset_own_addresses(&self) {
        let mut c = self.sessions.own.lock();
        c.addrs = None;
        c.per_account.clear();
        c.at = None;
    }

    /// `OwnAddresses`: 已排序的小写地址。
    pub(super) async fn own_addresses_sorted(self: &Arc<Self>) -> Vec<String> {
        self.own_addresses().await.iter().cloned().collect()
    }
}
