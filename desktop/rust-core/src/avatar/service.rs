use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use jiff::{SignedDuration, Timestamp};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use super::{
    cache::{AvatarCache, CachedAvatar},
    upstream::{AvatarError, Upstream},
};

/// 界面请求头像的本地路径, 形如 /czl-avatar?email=a@b.com。
pub const PATH: &str = "/czl-avatar";

const POSITIVE_TTL: SignedDuration = SignedDuration::from_hours(14 * 24);
/// 负缓存时间短一些: 发件人随时可能新设 Gravatar。
const NEGATIVE_TTL: SignedDuration = SignedDuration::from_hours(24);

/// 同一个 key 两次后台刷新的最短间隔。
const REFRESH_COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// 一次预热最多处理的地址数: 一轮同步里来了大批邮件时只顾最新的一批。
const WARM_LIMIT: usize = 50;

/// 免费邮箱服务商。这些域名的图标是服务商的 logo 而不是发件人,
/// 给每个 gmail 用户都显示一个 Google 图标毫无信息量, 不如显示首字母。
const PERSONAL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "yahoo.com",
    "yahoo.co.jp",
    "aol.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "mail.com",
    "proton.me",
    "protonmail.com",
    "pm.me",
    "tutanota.com",
    "tuta.com",
    "zoho.com",
    "yandex.com",
    "yandex.ru",
    "gmx.com",
    "gmx.net",
    "fastmail.com",
    "hey.com",
    "posteo.de",
    "mailbox.org",
    "qq.com",
    "foxmail.com",
    "163.com",
    "126.com",
    "yeah.net",
    "sina.com",
    "sina.cn",
    "sohu.com",
    "aliyun.com",
    "139.com",
    "189.cn",
    "wo.cn",
    "tom.com",
    "example.com",
    "example.org",
    "example.net",
];

/// 头像响应的固定响应头 (另加 Content-Type)。
const RESPONSE_HEADERS: [(&str, &str); 3] = [
    ("X-Content-Type-Options", "nosniff"),
    // 头像与应用同源; 站点图标可能是 SVG, 被直接打开时不能执行脚本。
    (
        "Content-Security-Policy",
        "sandbox; default-src 'none'; style-src 'unsafe-inline'",
    ),
    // WebView2 复用缓存的响应时图片可能是坏的, 头像另有库里的缓存, 不让 WebView 再存一份。
    ("Cache-Control", "no-store"),
];

type StoreFn = Box<dyn Fn() -> Option<Arc<dyn AvatarCache>> + Send + Sync>;
type EnabledFn = Box<dyn Fn() -> bool + Send + Sync>;
type FetchFuture = Pin<Box<dyn Future<Output = Option<CachedAvatar>> + Send>>;
type FetchFn = Box<dyn Fn(String) -> FetchFuture + Send + Sync>;
/// 一次拉取的结果: 外层 `None` 表示还没拉完, 内层同 `lookup` 的返回值。
type Flight = watch::Receiver<Option<Option<Arc<CachedAvatar>>>>;

/// 头像服务, 由壳挂到本地 [`PATH`] 上。可廉价克隆, 克隆共享状态。
#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

struct Inner {
    store: StoreFn,
    enabled: EnabledFn,
    /// 拉取一个候选的上游; 测试替换它以免打真实网络。
    fetch_key: FetchFn,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 合并同一 key 的并发请求: 列表一屏里同一发件人往往出现十几次。
    inflight: HashMap<String, Flight>,
    /// 每个 key 最近一次后台刷新的时间: 刷新失败 (断网) 时缓存仍是过期的,
    /// 不冷却的话列表每渲染一次就为每个发件人再打一次上游。
    refreshed: HashMap<String, Instant>,
}

/// 找到的头像图片, 壳按 [`AvatarResponse::headers`] 写响应。没找到时 `serve` 返回 `None`, 回 404。
#[derive(Debug, Clone)]
pub struct AvatarResponse {
    pub content_type: String,
    pub body: Vec<u8>,
}

impl AvatarResponse {
    /// 全部响应头, 含 Content-Type。
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![("Content-Type", self.content_type.clone())];
        out.extend(RESPONSE_HEADERS.iter().map(|(k, v)| (*k, (*v).to_owned())));
        out
    }
}

impl Service {
    /// 构造服务。缓存库以函数形式传入, 因为应用启动时缓存库可能尚未打开。
    /// `enabled` 为假时一律返回 404, 界面回落到首字母, 用于用户关闭头像的隐私选项。
    pub fn new(
        store: impl Fn() -> Option<Arc<dyn AvatarCache>> + Send + Sync + 'static,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, AvatarError> {
        let upstream = Arc::new(Upstream::new()?);
        let fetch_key: FetchFn = Box::new(move |key| {
            let upstream = upstream.clone();
            Box::pin(async move { upstream.fetch(&key).await })
        });
        Ok(Self::with_fetcher(
            Box::new(store),
            Box::new(enabled),
            fetch_key,
        ))
    }

    fn with_fetcher(store: StoreFn, enabled: EnabledFn, fetch_key: FetchFn) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                enabled,
                fetch_key,
                state: Mutex::new(State::default()),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn enabled(&self) -> bool {
        (self.inner.enabled)()
    }

    /// 处理一次本地请求。`path` 是请求路径, `query` 是查询串 (不带 `?`)。
    /// 返回 `None` 时回 404。
    pub async fn serve(&self, path: &str, query: &str) -> Option<AvatarResponse> {
        if path != PATH || !self.enabled() {
            return None;
        }
        let raw = url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "email")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        let email = normalize(&raw)?;

        // 分两轮: 第一轮 Gravatar、BIMI 与聚合图标服务并发查, 按优先级取第一个命中的 ——
        // 串行时一个未命中的 Gravatar 要等上游回 404 才轮到后面, 列表首屏会明显发空。
        // 都没有时第二轮才直连发件方网站的首页, 能不打扰对方就不打扰。
        let (first, rest) = rounds(&email);
        for round in [first, rest] {
            if let Some(img) = self.first_hit(round).await {
                return Some(AvatarResponse {
                    content_type: img.content_type.clone(),
                    body: img.data.clone(),
                });
            }
        }
        None
    }

    /// 在后台为这些地址预先取好头像, 新邮件出现在列表里时头像已在缓存里。
    /// 只查第一轮 (i.czl.net 与聚合图标服务): 用户还没看到这封邮件, 不直连发件方网站,
    /// 否则对方能从访问记录知道邮件已送达一台开着的客户端。逐个串行, 不和界面抢带宽。
    ///
    /// 须在 tokio 运行时里调用; 不在时记一条警告后跳过。
    pub fn warm(&self, emails: &[String]) {
        if !self.enabled() {
            return;
        }
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for raw in emails {
            if let Some(email) = normalize(raw)
                && todo.len() < WARM_LIMIT
                && seen.insert(email.clone())
            {
                todo.push(email);
            }
        }
        if todo.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("warm avatars outside a tokio runtime");
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            for email in todo {
                // 预热途中用户关掉了头像: 停下, 不再替这些发件人去问第三方。
                if !svc.enabled() {
                    return;
                }
                let (first, _) = rounds(&email);
                let _ = tokio::time::timeout(Duration::from_secs(20), svc.first_hit(first)).await;
            }
        });
    }

    /// 并发查一组候选, 按传入顺序返回第一个存在的图片。
    /// 排在前面的都有了结果、且其中有图时立即返回, 不等后面还在拉上游的候选:
    /// Gravatar 命中时, 域名图标再慢也不该拖住这一张头像。
    async fn first_hit(&self, keys: Vec<String>) -> Option<Arc<CachedAvatar>> {
        let n = keys.len();
        let (tx, mut rx) = mpsc::unbounded_channel();
        for (i, key) in keys.into_iter().enumerate() {
            let svc = self.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let _ = tx.send((i, svc.lookup(&key).await));
            });
        }
        drop(tx);

        let mut results: Vec<Option<Arc<CachedAvatar>>> = vec![None; n];
        let mut done = vec![false; n];
        while let Some((i, img)) = rx.recv().await {
            if let (Some(slot), Some(flag)) = (results.get_mut(i), done.get_mut(i)) {
                *slot = img;
                *flag = true;
            }
            for (finished, img) in done.iter().zip(&results) {
                if !finished {
                    break;
                }
                if let Some(img) = img
                    && !img.missing
                {
                    return Some(img.clone());
                }
            }
        }
        None
    }

    /// 先查缓存。没有缓存时拉上游并等结果; 缓存过期时先返回旧的, 后台再拉 ——
    /// 头像隔天才变一次, 不值得让列表每天都对每个发件人等一次网络。
    async fn lookup(&self, key: &str) -> Option<Arc<CachedAvatar>> {
        let st = (self.inner.store)()?;

        let cached = {
            let st = st.clone();
            let key = key.to_owned();
            tokio::task::spawn_blocking(move || st.avatar(&key))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        };
        if let Some(cached) = cached {
            if !fresh(&cached, Timestamp::now()) {
                self.refresh(st, key);
            }
            return Some(Arc::new(cached));
        }

        let mut flight = self.join(st, key);
        // 拉取的任务异常退出时发送端被丢弃, 按没有头像处理。
        let result = flight.wait_for(Option::is_some).await;
        result.ok().and_then(|r| r.clone()).flatten()
    }

    /// 在后台重新拉一个过期的候选; 已经有人在拉或刚拉过时不重复。
    fn refresh(&self, st: Arc<dyn AvatarCache>, key: &str) {
        {
            let mut state = self.lock();
            if state
                .refreshed
                .get(key)
                .is_some_and(|at| at.elapsed() < REFRESH_COOLDOWN)
            {
                return;
            }
            state.refreshed.insert(key.to_owned(), Instant::now());
            if state.refreshed.len() > 4096 {
                state
                    .refreshed
                    .retain(|_, at| at.elapsed() < REFRESH_COOLDOWN);
            }
        }
        drop(self.join(st, key));
    }

    /// 登记对 key 的拉取并返回其结果的接收端。已有人在拉时合并到它上面; 否则起一个独立任务去拉。
    ///
    /// 拉取不随请求方取消: 界面滚走丢弃了请求, 合并在同一 key 上的其它请求还在等结果
    /// (Go 版对直连网站的拉取用 context.WithoutCancel, 其余上游请求本就不看 ctx)。
    fn join(&self, st: Arc<dyn AvatarCache>, key: &str) -> Flight {
        let mut state = self.lock();
        if let Some(flight) = state.inflight.get(key) {
            return flight.clone();
        }
        let (tx, rx) = watch::channel(None);
        state.inflight.insert(key.to_owned(), rx.clone());
        drop(state);

        let svc = self.clone();
        let key = key.to_owned();
        tokio::spawn(async move {
            let guard = Leave {
                svc: svc.clone(),
                key: key.clone(),
            };
            let img = svc.fetch_and_store(st, &key).await;
            drop(guard);
            tx.send_replace(Some(img));
        });
        rx
    }

    async fn fetch_and_store(
        &self,
        st: Arc<dyn AvatarCache>,
        key: &str,
    ) -> Option<Arc<CachedAvatar>> {
        // 网络错误不写负缓存: 断网时写入"没有头像", 会让恢复联网后一整天都显示首字母。
        let img = (self.inner.fetch_key)(key.to_owned()).await?;
        let img = Arc::new(img);
        let (put_img, put_key) = (img.clone(), key.to_owned());
        match tokio::task::spawn_blocking(move || st.put_avatar(&put_key, &put_img)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(key, error = %err, "cache avatar"),
            Err(err) => tracing::warn!(key, error = %err, "cache avatar"),
        }
        Some(img)
    }
}

/// 拉取结束 (含任务异常退出) 时把 key 移出 inflight。
struct Leave {
    svc: Service,
    key: String,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.svc.lock().inflight.remove(&self.key);
    }
}

fn normalize(raw: &str) -> Option<String> {
    let email = crate::gostrings::to_lower(raw.trim());
    let at = email.rfind('@')?;
    (at > 0 && at < email.len() - 1).then_some(email)
}

/// 把候选分成两轮: 直连发件方网站首页的排在第二轮, 其余在第一轮。
pub(super) fn rounds(email: &str) -> (Vec<String>, Vec<String>) {
    candidates(email)
        .into_iter()
        .partition(|key| !key.starts_with("s:"))
}

/// 按优先级给出要尝试的缓存 key: Gravatar、BIMI 徽标、聚合图标服务、
/// 直连发件方网站。后三者只对非免费邮箱的域名给出。
fn candidates(email: &str) -> Vec<String> {
    let sum = Sha256::digest(email.as_bytes());
    let mut hash = String::with_capacity(64);
    for b in sum.iter() {
        let _ = write!(hash, "{b:02x}");
    }
    let mut keys = vec![format!("g:{hash}")];

    let domain = email.rsplit_once('@').map_or(email, |(_, d)| d);
    if let Some(root) = psl::domain_str(domain)
        && !PERSONAL_DOMAINS.contains(&root)
        && valid_domain(root)
        && valid_domain(domain)
    {
        // BIMI 按完整发件域查: 子域可以有自己的徽标, 没有时服务端退到母域。
        // 图标用可注册域: newsletter.example.com 与 example.com 是同一家发件方,
        // 分开查只会多一次请求且子域通常没有自己的图标。
        keys.push(format!("b:{domain}"));
        keys.push(format!("f:{root}"));
        keys.push(format!("s:{root}"));
    }
    keys
}

/// 拒绝畸形或内网主机名, 这些值会被拼进上游 URL。同 Go 的正则
/// `^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$`。
fn valid_domain(domain: &str) -> bool {
    let mut labels = 0;
    for label in domain.split('.') {
        let bytes = label.as_bytes();
        let edge_ok =
            |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if !edge_ok(bytes.first())
            || !edge_ok(bytes.last())
            || !bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return false;
        }
        labels += 1;
    }
    labels >= 2
}

fn fresh(a: &CachedAvatar, now: Timestamp) -> bool {
    let ttl = if a.missing {
        NEGATIVE_TTL
    } else {
        POSITIVE_TTL
    };
    now.duration_since(a.fetched_at) < ttl
}

#[cfg(test)]
mod tests {
    use tokio::sync::Notify;

    use super::*;
    use crate::store::{Store, StoreError};

    #[test]
    fn test_candidates() {
        for (email, want_domain) in [
            ("noreply@newsletter.cloudflare.com", "cloudflare.com"), // 取可注册域
            ("a@shop.example.co.uk", "example.co.uk"),               // 多段公共后缀
            ("someone@gmail.com", ""),                               // 免费邮箱不查图标
            ("someone@qq.com", ""),
        ] {
            let keys = candidates(email);
            assert!(
                keys[0].starts_with("g:"),
                "{email}: Gravatar 应排第一, 实际 {keys:?}"
            );
            let mut got = "";
            if keys.len() > 1 {
                let domain = email.rsplit_once('@').unwrap().1;
                got = keys[2].trim_start_matches("f:");
                assert!(
                    keys.len() == 4
                        && keys[1] == format!("b:{domain}")
                        && keys[3] == format!("s:{got}"),
                    "{email}: 候选顺序应为 Gravatar / BIMI / 图标 / 直连, 实际 {keys:?}"
                );
            }
            assert_eq!(got, want_domain, "{email}: 域名图标 key");
        }
    }

    /// 不在 Go 用例里: 与 Go 正则一致的域名校验, 以及 Gravatar 键是小写地址的 SHA-256。
    #[test]
    fn test_valid_domain_and_hash() {
        for (d, want) in [
            ("example.com", true),
            ("a-b.example.com", true),
            ("localhost", false),
            ("-a.com", false),
            ("a-.com", false),
            ("a..com", false),
            ("Example.com", false),
            ("a_b.com", false),
        ] {
            assert_eq!(valid_domain(d), want, "{d}");
        }
        assert_eq!(
            candidates("a@b.cn")[0],
            "g:3d125644fd5b2667cd625bd799517ff580bebacb5fec04f603d379661cf13463"
        );
        assert_eq!(normalize("  A@B.com "), Some("a@b.com".to_owned()));
        assert_eq!(normalize("@b.com"), None);
        assert_eq!(normalize("a@"), None);
    }

    /// 测试用的缓存库 (同 Go 用例: 临时目录里的真实库)。
    struct TestStore {
        store: Arc<Store>,
        _dir: tempfile::TempDir,
    }

    impl TestStore {
        fn open() -> Self {
            let (store, dir) = crate::store::testing::open();
            Self {
                store: Arc::new(store),
                _dir: dir,
            }
        }

        fn get(&self, key: &str) -> Option<CachedAvatar> {
            self.store.avatar(key).unwrap()
        }
    }

    fn new_test_service<F, Fut>(fetch: F) -> (Service, TestStore)
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<CachedAvatar>> + Send + 'static,
    {
        let st = TestStore::open();
        let store: Arc<dyn AvatarCache> = st.store.clone();
        let svc = Service::with_fetcher(
            Box::new(move || Some(store.clone())),
            Box::new(|| true),
            Box::new(move |key| Box::pin(fetch(key))),
        );
        (svc, st)
    }

    fn png() -> CachedAvatar {
        CachedAvatar::image("image/png", vec![b'x'; 200])
    }

    /// 缓存过期时先返回旧图, 后台再拉; 冷却期内不重复拉。
    #[tokio::test]
    async fn test_stale_avatar_served_while_refreshing() {
        let (fetched_tx, mut fetched) = mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let (svc, st) = new_test_service(move |key| {
            let fetched_tx = fetched_tx.clone();
            let gate = gate.clone();
            async move {
                let _ = fetched_tx.send(key);
                gate.notified().await;
                Some(png())
            }
        });
        st.store.put_avatar("g:old", &png()).unwrap();
        let old = (Timestamp::now() - POSITIVE_TTL - SignedDuration::from_hours(1)).as_second();
        st.store
            .write(|tx| {
                tx.execute(
                    "UPDATE avatar_cache SET fetched_at = ?1 WHERE key = 'g:old'",
                    [old],
                )
                .map_err(StoreError::query)
            })
            .unwrap();

        // 上游一直卡着 (等 release), 查询要是等它就永远回不来。
        let img = tokio::time::timeout(crate::wait::PATIENCE, svc.lookup("g:old"))
            .await
            .expect("lookup waited for the upstream");
        assert!(img.is_some_and(|i| !i.missing), "stale image not served");
        let key = tokio::time::timeout(crate::wait::PATIENCE, fetched.recv())
            .await
            .expect("no background refresh");
        assert_eq!(key.as_deref(), Some("g:old"));
        release.notify_waiters();

        // 冷却期内再看到过期缓存不再拉。
        svc.lock()
            .refreshed
            .insert("g:other".to_owned(), Instant::now());
        svc.refresh(st.store.clone(), "g:other");
        tokio::task::yield_now().await;
        if let Ok(k) = fetched.try_recv() {
            panic!("refreshed {k} during cooldown");
        }
    }

    /// Gravatar 命中时不等域名图标。
    #[tokio::test]
    async fn test_first_hit_does_not_wait_for_lower_priority() {
        let block = Arc::new(Notify::new());
        let gate = block.clone();
        let (svc, _st) = new_test_service(move |key| {
            let gate = gate.clone();
            async move {
                if key.starts_with("f:") {
                    gate.notified().await;
                    return Some(CachedAvatar::missing());
                }
                Some(png())
            }
        });
        // 低优先级的候选一直卡着, 等它就永远回不来。
        let hit = tokio::time::timeout(
            crate::wait::PATIENCE,
            svc.first_hit(vec!["g:a".to_owned(), "f:b".to_owned()]),
        )
        .await
        .expect("waited for the lower-priority candidate");
        assert!(hit.is_some(), "no hit");
    }

    /// 不在 Go 用例里: 拉取失败 (网络错误) 不写负缓存, 确认没有时写。
    #[tokio::test]
    async fn test_network_error_not_cached() {
        let (svc, st) =
            new_test_service(
                |key| async move { key.starts_with("f:").then(CachedAvatar::missing) },
            );
        assert!(svc.lookup("g:a").await.is_none());
        assert!(st.get("g:a").is_none());
        let missing = svc.lookup("f:b").await;
        assert!(missing.is_some_and(|m| m.missing));
        assert!(st.get("f:b").is_some_and(|m| m.missing));
        assert!(svc.lock().inflight.is_empty());
    }

    /// 不在 Go 用例里: 本地路径与开关。
    #[tokio::test]
    async fn test_serve() {
        let (svc, _st) = new_test_service(|key| async move { key.starts_with("g:").then(png) });
        assert!(svc.serve("/other", "email=a@b.cn").await.is_none());
        assert!(svc.serve(PATH, "email=bad").await.is_none());
        let resp = svc.serve(PATH, "email=A%40b.cn").await.unwrap();
        assert_eq!(resp.content_type, "image/png");
        let headers = resp.headers();
        assert!(headers.contains(&("Content-Type", "image/png".to_owned())));
        assert!(headers.contains(&("X-Content-Type-Options", "nosniff".to_owned())));
        assert!(headers.contains(&("Cache-Control", "no-store".to_owned())));

        let off = Service::with_fetcher(
            Box::new(|| None),
            Box::new(|| false),
            Box::new(|_| Box::pin(async { Some(png()) })),
        );
        assert!(off.serve(PATH, "email=a@b.cn").await.is_none());
    }

    /// 打真实上游: 有 Gravatar 的地址、只有域名图标的地址、两者都没有的地址。
    #[tokio::test]
    async fn test_integration_serve() {
        if std::env::var("CZLMAIL_TEST_HOST")
            .unwrap_or_default()
            .is_empty()
        {
            eprintln!("set CZLMAIL_TEST_HOST to run");
            return;
        }
        let st = TestStore::open();
        let store: Arc<dyn AvatarCache> = st.store.clone();
        let svc = Service::new(move || Some(store.clone()), || true).unwrap();
        for (email, want) in [
            ("wood@czl.net", true),
            ("noreply@notify.cloudflare.com", true),
            ("zz-nobody-91823@gmail.com", false),
        ] {
            let resp = svc.serve(PATH, &format!("email={email}")).await;
            eprintln!(
                "{email:<32} -> {:?}",
                resp.as_ref().map(|r| (&r.content_type, r.body.len()))
            );
            assert_eq!(resp.is_some(), want, "{email}");
        }

        // 第二次应命中缓存 (包括负缓存), 不再访问上游: 换一个上游一律失败的服务, 共用同一份缓存。
        let store: Arc<dyn AvatarCache> = st.store.clone();
        let offline = Service::with_fetcher(
            Box::new(move || Some(store.clone())),
            Box::new(|| true),
            Box::new(|_| Box::pin(async { None })),
        );
        assert!(
            offline
                .serve(PATH, "email=noreply@notify.cloudflare.com")
                .await
                .is_some(),
            "缓存未命中, 重新访问了上游"
        );
    }
}
