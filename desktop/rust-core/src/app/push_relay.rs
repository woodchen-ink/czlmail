//! 新邮件推送的平台无关部分 (Go `push_relay.go`): 中转登记、JMAP 推送订阅的建立 / 续期 / 撤销、「推送已覆盖」标记。
//! 只有 iOS 真正运行它 (原生壳接口见 [`PushNative`]); 不带平台条件, 桌面上也能跑单元测试。
//!
//! 每个登录各有一份: 推送订阅属于一个 JMAP 会话, 中转登记也按登录分开。
//! 设备的 P-256 密钥所有登录共用; auth 按登录派生 ([`push_auth_for`]): 中转发到设备的通知里只有密文,
//! 推送内容里只有服务器上的账号 id (两台服务器的账号 id 常常相同), 通知扩展按哪一把 auth 解得开认出是哪个登录,
//! 再拼出带前缀的本机账号 id 作为 actionId。主登录用设备原来的 auth, 与旧版的订阅兼容。

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use base64::{
    Engine,
    alphabet::URL_SAFE,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::App;
use crate::{
    AppError, AppResult, accountid,
    store::{KIND_INBOX, Store},
    syncer::{EmailPushConfig, PushSubscription, Syncer},
};

const PUSH_RELAY_URL: &str = "https://connect.czl.net/api/push";
const PUSH_TOPIC: &str = "net.czl.mail.ios";
const PUSH_TTL_SECS: i64 = 7 * 24 * 60 * 60;
const PUSH_RENEW_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const PUSH_VERIFY_WAIT: Duration = Duration::from_secs(30);
const PUSH_FIRST_DELAY: Duration = Duration::from_secs(5);
const RELAY_TIMEOUT: Duration = Duration::from_secs(15);
/// 退出 / 移除登录时撤推送最多等多久。
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// 各登录的中转登记 ([`PushRelayState`] 的 JSON)。
const SETTING_PUSH_RELAY: &str = "pushRelay";

/// 推送推来的邮件属性, 按重要程度排: 放不下时服务端从后往前丢。
const PUSH_EMAIL_PROPERTIES: &[&str] = &["id", "from", "subject", "preview"];

/// 派生附加登录 auth 的 HMAC 消息前缀, 与原生壳 (CzlPush/PushKeys.swift 的 authFor) 一致, 不能改。
const PUSH_AUTH_LABEL: &str = "czlmail push auth ";

/// 一个登录在中转的登记。key_id 是设备推送公钥, 换了密钥 (重装) 就要重建 JMAP 订阅。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PushRelayReg {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    pub(crate) id: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    pub(crate) secret: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    pub(crate) url: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    pub(crate) key_id: String,
    /// JMAP PushSubscription id。
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    pub(crate) sub_id: String,
    /// 上次对齐成功时推送覆盖的账号 (本机账号 id)。启动时先按它认定推送已生效:
    /// 冷启动后的第一轮同步比对齐早, 不这样会把推送已经通知过的新信再弹一次。
    #[serde(
        default,
        deserialize_with = "crate::gojson::null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(crate) accounts: Vec<String>,
}

/// pushRelay 设置的内容: 登录前缀 → 登记。主登录的键是空串。
/// 旧版只有主登录, 存的是一个 [`PushRelayReg`] 本身, 读的时候认作主登录的登记。
#[derive(Debug, Default, Serialize, Deserialize)]
struct PushRelayState {
    #[serde(rename = "signIns")]
    sign_ins: Option<BTreeMap<String, PushRelayReg>>,
}

/// 原生壳给的设备信息。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct PushInfo {
    #[serde(default)]
    pub(crate) token: String,
    #[serde(default)]
    pub(crate) sandbox: bool,
    #[serde(default)]
    pub(crate) p256dh: String,
    #[serde(default)]
    pub(crate) auth: String,
    #[serde(default, rename = "deviceId")]
    pub(crate) device_id: String,
}

/// 推送用到的原生壳能力 (iOS 的宿主请求 `pushInfo` / `pushDecrypt` / `pushSignIns`)。
/// 待接: 移动端原生壳接入时实现; 桌面上没有, 推送一律不可用。
#[async_trait]
pub(crate) trait PushNative: Send + Sync {
    /// 设备推送令牌与密钥。没有通知权限或拿不到令牌时报错。
    async fn device_info(&self) -> AppResult<PushInfo>;
    /// 用这个登录的 auth ([`push_auth_for`]) 解密中转暂存的消息。
    async fn decrypt(&self, body: &str, sign_in: &str) -> AppResult<String>;
    /// 告诉原生壳哪些附加登录有推送, 通知扩展据此逐个试派生的 auth。旧版原生壳不认这个请求, 错误忽略。
    async fn sign_ins(&self, prefixes: &[String]) -> AppResult<()>;
}

/// 推送中转的错误。
#[derive(Debug, thiserror::Error)]
pub(crate) enum RelayError {
    /// 中转那边没有这个登记了 (两个月没刷新被清理, 或令牌失效被删)。
    #[error("push relay subscription not found")]
    NotFound,
    #[error("2292 push relay unreachable")]
    Unreachable(#[source] reqwest::Error),
    #[error("2293 push relay {0}: {1}")]
    Status(u16, String),
    #[error("2293 push relay: unexpected response")]
    Decode,
}

impl From<RelayError> for AppError {
    fn from(err: RelayError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::warn!(error = %err, %cause, "push relay");
        }
        match err {
            RelayError::Unreachable(_) => AppError::new(2292, "push relay unreachable"),
            RelayError::Status(status, msg) => {
                AppError::new(2293, format!("push relay {status}: {msg}"))
            }
            RelayError::NotFound => AppError::new(2293, "push relay subscription not found"),
            RelayError::Decode => AppError::new(2293, "push relay: unexpected response"),
        }
    }
}

/// 推送中转 (`connect.czl.net/api/push`, 文档 `/docs/push`)。测试里换成假的。
#[async_trait]
pub(crate) trait PushRelay: Send + Sync {
    /// 调中转接口。secret 非空时带 Bearer; 返回解析后的 JSON (没有响应体时为 null)。
    async fn call(
        &self,
        method: Method,
        path: &str,
        secret: &str,
        body: Option<Value>,
    ) -> Result<Value, RelayError>;
}

/// 真正的中转。
struct HttpRelay(std::sync::OnceLock<reqwest::Client>);

#[async_trait]
impl PushRelay for HttpRelay {
    async fn call(
        &self,
        method: Method,
        path: &str,
        secret: &str,
        body: Option<Value>,
    ) -> Result<Value, RelayError> {
        let client = self.0.get_or_init(|| {
            reqwest::Client::builder()
                .timeout(RELAY_TIMEOUT)
                .build()
                .unwrap_or_default()
        });
        let mut req = client.request(method, format!("{PUSH_RELAY_URL}{path}"));
        if let Some(body) = body {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        if !secret.is_empty() {
            req = req.bearer_auth(secret);
        }
        let resp = req.send().await.map_err(RelayError::Unreachable)?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(RelayError::NotFound);
        }
        let data = resp.bytes().await.map_err(RelayError::Unreachable)?;
        if status.as_u16() >= 300 {
            let msg = String::from_utf8_lossy(data.get(..512).unwrap_or(&data));
            return Err(RelayError::Status(status.as_u16(), msg.trim().to_owned()));
        }
        if data.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&data).map_err(|_| RelayError::Decode)
    }
}

/// 推送用到的同步器方法 (Go 的 `pushSession`, 由 [`Syncer`] 实现)。
#[async_trait]
pub(crate) trait PushSession: Send + Sync {
    fn server_id(&self, local: &str) -> String;
    fn owns(&self, local: &str) -> bool;
    fn supports_email_push(&self, local: &str) -> bool;
    async fn push_subscriptions(&self) -> AppResult<Vec<PushSubscription>>;
    /// 执行一次 PushSubscription/set, 返回新建订阅的 id (未新建时为空)。
    async fn set_push_subscription(
        &self,
        create: Option<Map<String, Value>>,
        update: BTreeMap<String, Map<String, Value>>,
        destroy: Vec<String>,
    ) -> AppResult<String>;
}

#[async_trait]
impl PushSession for Syncer {
    fn server_id(&self, local: &str) -> String {
        Syncer::server_id(self, local)
    }
    fn owns(&self, local: &str) -> bool {
        Syncer::owns(self, local)
    }
    fn supports_email_push(&self, local: &str) -> bool {
        Syncer::supports_email_push(self, local)
    }
    async fn push_subscriptions(&self) -> AppResult<Vec<PushSubscription>> {
        Ok(Syncer::push_subscriptions(self).await?)
    }
    async fn set_push_subscription(
        &self,
        create: Option<Map<String, Value>>,
        update: BTreeMap<String, Map<String, Value>>,
        destroy: Vec<String>,
    ) -> AppResult<String> {
        Ok(Syncer::set_push_subscription(self, create, update, destroy).await?)
    }
}

/// 推送的外部依赖: 原生壳与中转, 以及等 PushVerification 的节奏。
#[derive(Clone)]
pub(crate) struct PushDeps {
    pub(crate) native: Option<Arc<dyn PushNative>>,
    pub(crate) relay: Arc<dyn PushRelay>,
    /// 等 PushVerification 时两次查询的间隔。
    pub(crate) verify_poll: Duration,
    /// 最多等多久。
    pub(crate) verify_wait: Duration,
}

impl Default for PushDeps {
    fn default() -> Self {
        Self {
            native: None,
            relay: Arc::new(HttpRelay(std::sync::OnceLock::new())),
            verify_poll: Duration::from_secs(1),
            verify_wait: PUSH_VERIFY_WAIT,
        }
    }
}

/// 推送的进程内状态。
pub(crate) struct PushState {
    /// 只有 iOS 上为真 (Go `pushEnabled`)。
    enabled: AtomicBool,
    /// 各登录推送已覆盖的账号 (本机账号 id), 这些账号的新邮件不再由同步弹通知。
    covered: Mutex<HashMap<String, Vec<String>>>,
    /// 让各登录的推送循环马上重新对齐一次: 每次唤醒加一, 每个循环都看得到。
    wake: watch::Sender<u64>,
    /// 串行化 pushRelay 设置的读改写: 各登录的推送循环并行运行。
    store: Mutex<()>,
    deps: RwLock<PushDeps>,
}

impl Default for PushState {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(cfg!(target_os = "ios")),
            covered: Mutex::default(),
            wake: watch::Sender::new(0),
            store: Mutex::default(),
            deps: RwLock::default(),
        }
    }
}

/// 这个登录的订阅用的 auth (base64url 无填充): 主登录用设备的 auth;
/// 附加登录用 HMAC-SHA256(设备 auth, PUSH_AUTH_LABEL + 前缀) 的前 16 字节。
/// 设备 auth 不出本机, 派生值服务器与中转都推不出别的登录的。
pub(crate) fn push_auth_for(device_auth: &str, sign_in: &str) -> AppResult<String> {
    if sign_in == accountid::PRIMARY {
        return Ok(device_auth.to_owned());
    }
    // 同 Go 的 RawURLEncoding: 不要求填充, 末尾多余的位不报错。
    let engine = GeneralPurpose::new(
        &URL_SAFE,
        GeneralPurposeConfig::new()
            .with_encode_padding(false)
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    let key = engine
        .decode(device_auth.trim_end_matches('='))
        .ok()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| AppError::new(2290, "push unavailable: bad device auth"))?;
    let mac = hmac_sha256(&key, format!("{PUSH_AUTH_LABEL}{sign_in}").as_bytes());
    Ok(engine.encode(mac.get(..16).unwrap_or_default()))
}

/// HMAC-SHA256 (RFC 2104)。
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..digest.len()].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| k.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

fn load_push_regs(store: &Store) -> BTreeMap<String, PushRelayReg> {
    let raw = match store.string_setting(SETTING_PUSH_RELAY) {
        Ok(raw) if !raw.is_empty() => raw,
        _ => return BTreeMap::new(),
    };
    if let Ok(PushRelayState {
        sign_ins: Some(regs),
    }) = serde_json::from_str(&raw)
    {
        return regs;
    }
    // 旧版的单份登记: 属于主登录。
    match serde_json::from_str::<PushRelayReg>(&raw) {
        Ok(old) if !old.id.is_empty() => BTreeMap::from([(accountid::PRIMARY.to_owned(), old)]),
        _ => BTreeMap::new(),
    }
}

impl App {
    fn push_enabled(&self) -> bool {
        self.push.enabled.load(Ordering::Acquire)
    }

    fn push_deps(&self) -> PushDeps {
        self.push
            .deps
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 挂上原生壳与中转 (iOS 原生壳接入时; 测试换成假的)。
    pub(crate) fn set_push_deps(&self, deps: PushDeps) {
        *self
            .push
            .deps
            .write()
            .unwrap_or_else(PoisonError::into_inner) = deps;
    }

    /// 某账号的新邮件是否已由推送通知 (同步时据此不再弹通知)。
    pub(crate) fn push_covers(&self, account_id: &str) -> bool {
        let (prefix, _) = accountid::split(account_id);
        self.push
            .covered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(prefix)
            .is_some_and(|ids| ids.iter().any(|id| id == account_id))
    }

    /// 记下某个登录推送覆盖的账号; ids 为空表示这个登录没有推送。
    fn set_push_covered(&self, sign_in: &str, ids: &[String]) {
        let mut covered = self
            .push
            .covered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if ids.is_empty() {
            covered.remove(sign_in);
        } else {
            covered.insert(sign_in.to_owned(), ids.to_vec());
        }
    }

    /// 让各登录的推送循环马上重新对齐一次 (设置变了、回到前台、令牌变了)。
    pub(crate) fn wake_push(&self) {
        self.push.wake.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// 应用设置保存了: 推送订阅重新对齐。
    pub(crate) fn push_settings_changed(&self) {
        self.wake_push();
    }

    fn load_push_reg(&self, store: &Store, sign_in: &str) -> PushRelayReg {
        let _guard = self
            .push
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        load_push_regs(store).remove(sign_in).unwrap_or_default()
    }

    /// 写回一个登录的登记; reg.id 为空表示删掉这个登录的登记。返回有推送的附加登录 (告诉原生壳)。
    fn store_push_reg(&self, store: &Store, sign_in: &str, reg: PushRelayReg) -> Vec<String> {
        let _guard = self
            .push
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut regs = load_push_regs(store);
        if reg.id.is_empty() {
            regs.remove(sign_in);
        } else {
            regs.insert(sign_in.to_owned(), reg);
        }
        let raw = if regs.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&PushRelayState {
                sign_ins: Some(regs.clone()),
            })
            .unwrap_or_default()
        };
        if let Err(err) = store.set_string_setting(SETTING_PUSH_RELAY, &raw) {
            tracing::warn!(%err, "save push registration");
        }
        regs.into_keys()
            .filter(|id| id != accountid::PRIMARY)
            .collect()
    }

    /// 写回登记并告诉原生壳有推送的附加登录。
    async fn save_push_reg(self: &Arc<Self>, sign_in: &str, reg: PushRelayReg) -> AppResult<()> {
        let sign_in_owned = sign_in.to_owned();
        let prefixes = self
            .blocking(move |a| Ok(a.store_push_reg(&*a.store()?, &sign_in_owned, reg)))
            .await?;
        if let Some(native) = self.push_deps().native
            && let Err(err) = native.sign_ins(&prefixes).await
        {
            tracing::debug!(%err, "tell native shell about push sign-ins");
        }
        Ok(())
    }

    async fn read_push_reg(self: &Arc<Self>, sign_in: &str) -> AppResult<PushRelayReg> {
        let sign_in = sign_in.to_owned();
        self.blocking(move |a| Ok(a.load_push_reg(&*a.store()?, &sign_in)))
            .await
    }

    /// 在同步开始前恢复这个登录「推送已生效」的标记 (见 [`PushRelayReg::accounts`])。
    /// 待接: 会话领域在 iOS 上连上一个登录、开始同步前调用。
    pub(crate) fn prime_push(&self, sign_in: &str) {
        if !self.push_enabled() {
            return;
        }
        let Ok(store) = self.store() else {
            return;
        };
        let reg = self.load_push_reg(&store, sign_in);
        if !reg.sub_id.is_empty() {
            self.set_push_covered(sign_in, &reg.accounts);
        }
    }

    /// 跟随一个登录的会话运行: 启动时、每 12 小时、被唤醒时对齐推送订阅。会话结束时由调用方中止这个任务。
    /// 待接: 会话领域在 iOS 上连上一个登录后 `tokio::spawn` 它, 断开时 abort。
    pub(crate) async fn push_loop(self: Arc<Self>, sign_in: String, s: Arc<dyn PushSession>) {
        /// 任务结束 (含被中止) 时清掉这个登录的覆盖标记。
        struct Uncover(Arc<App>, String);
        impl Drop for Uncover {
            fn drop(&mut self) {
                self.0.set_push_covered(&self.1, &[]);
            }
        }
        let _uncover = Uncover(Arc::clone(&self), sign_in.clone());
        // 让首次同步先跑, 推送晚几秒没关系。
        tokio::time::sleep(PUSH_FIRST_DELAY).await;
        loop {
            let mut wake = self.push.wake.subscribe();
            if let Err(err) = self.sync_push(&sign_in, s.as_ref()).await {
                tracing::warn!(signin = %sign_in, %err, "push subscription");
            }
            tokio::select! {
                () = tokio::time::sleep(PUSH_RENEW_EVERY) => {}
                _ = wake.changed() => {}
            }
        }
    }

    /// 让这个登录在服务端的推送订阅与当前设置一致。
    pub(crate) async fn sync_push(
        self: &Arc<Self>,
        sign_in: &str,
        s: &dyn PushSession,
    ) -> AppResult<()> {
        let mut reg = self.read_push_reg(sign_in).await?;
        let (accounts, filters) = self.push_targets(s).await;
        if accounts.is_empty() {
            tracing::info!(
                signin = sign_in,
                "push off: no account to push (notifications off, all muted, or server lacks emailpush)"
            );
            self.set_push_covered(sign_in, &[]);
            return self.drop_push(sign_in, Some(s), reg).await;
        }

        let deps = self.push_deps();
        let unavailable = |why: &str| {
            self.set_push_covered(sign_in, &[]);
            AppError::new(2290, format!("push unavailable: {why}"))
        };
        let Some(native) = deps.native.clone() else {
            return Err(unavailable("no native push support"));
        };
        // 没有通知权限或拿不到设备令牌: 退回同步时弹通知。
        let info = match native.device_info().await {
            Ok(info) => info,
            Err(err) => {
                tracing::info!(%err, "push device info");
                return Err(unavailable("device info"));
            }
        };
        if info.token.is_empty() || info.p256dh.is_empty() {
            return Err(unavailable("bad device info"));
        }

        reg = match self.ensure_relay(sign_in, reg, &info, &deps).await {
            Ok(reg) => reg,
            Err(err) => {
                self.set_push_covered(sign_in, &[]);
                return Err(err);
            }
        };

        let mut email_push = Map::new();
        for id in &accounts {
            let cfg = EmailPushConfig {
                filter: filters.get(id).cloned().unwrap_or(Value::Null),
                properties: PUSH_EMAIL_PROPERTIES
                    .iter()
                    .map(|p| (*p).to_owned())
                    .collect(),
                urgency: "high".to_owned(),
            };
            email_push.insert(
                s.server_id(id),
                serde_json::to_value(cfg).unwrap_or(Value::Null),
            );
        }
        let expires =
            jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + PUSH_TTL_SECS)
                .map(|t| t.to_string())
                .unwrap_or_default();

        let auth = match push_auth_for(&info.auth, sign_in) {
            Ok(auth) => auth,
            Err(err) => {
                self.set_push_covered(sign_in, &[]);
                return Err(err);
            }
        };

        let subs = s.push_subscriptions().await?;
        let current = subs.iter().any(|p| p.id == reg.sub_id);
        // 只有验证并启用过的订阅 (accounts 只在启用后写入) 才续期; 建了但没验证成功的 (验证消息没到、
        // 旧版原生壳解不开附加登录的验证消息) 服务器不会往上推, 当成已生效会压掉同步时的通知, 删掉重建。
        if current && reg.key_id == info.p256dh && !reg.accounts.is_empty() {
            // 续期: 订阅还在, 设备密钥没换, 更新覆盖的账号与过期时间。
            let mut patch = Map::new();
            patch.insert("emailPush".into(), Value::Object(email_push));
            patch.insert("expires".into(), expires.into());
            s.set_push_subscription(
                None,
                BTreeMap::from([(reg.sub_id.clone(), patch)]),
                Vec::new(),
            )
            .await?;
            reg.accounts = accounts.clone();
            self.save_push_reg(sign_in, reg).await?;
            self.set_push_covered(sign_in, &accounts);
            return Ok(());
        }

        // 新建: 先清掉本设备在这个会话里留下的旧订阅 (重装、换密钥、中转登记丢失), 免得同一封信推两次。
        let stale: Vec<String> = subs
            .iter()
            .filter(|p| p.device_client_id == info.device_id)
            .map(|p| p.id.clone())
            .collect();
        if !stale.is_empty()
            && let Err(err) = s.set_push_subscription(None, BTreeMap::new(), stale).await
        {
            tracing::warn!(signin = sign_in, %err, "drop stale push subscriptions");
        }
        let create = json!({
            "deviceClientId": info.device_id,
            "url": reg.url,
            "keys": {"p256dh": info.p256dh, "auth": auth},
            "types": [],
            "expires": expires,
            "emailPush": email_push,
        });
        let Value::Object(create) = create else {
            return Err(AppError::new(2997, "serialize reply"));
        };
        let sub_id = s
            .set_push_subscription(Some(create), BTreeMap::new(), Vec::new())
            .await?;
        reg.sub_id = sub_id.clone();
        reg.key_id = info.p256dh.clone();
        reg.accounts = Vec::new();
        self.save_push_reg(sign_in, reg.clone()).await?;

        let code = self
            .await_verification(sign_in, &reg, &sub_id, &deps)
            .await?;
        let mut patch = Map::new();
        patch.insert("verificationCode".into(), code.into());
        s.set_push_subscription(None, BTreeMap::from([(sub_id, patch)]), Vec::new())
            .await?;
        deps.relay
            .call(
                Method::POST,
                &format!("/v1/subscriptions/{}/activate", reg.id),
                &reg.secret,
                None,
            )
            .await?;
        tracing::info!(
            signin = sign_in,
            accounts = accounts.len(),
            "push subscription active"
        );
        reg.accounts = accounts.clone();
        self.save_push_reg(sign_in, reg).await?;
        self.set_push_covered(sign_in, &accounts);
        Ok(())
    }

    /// 这个会话要推送的账号与各自的过滤条件: 开了新邮件通知、没静音、服务端支持的账号的收件箱,
    /// 排除自己任一地址 (所有登录的) 发出的信, 与同步时的通知规则一致。
    async fn push_targets(
        self: &Arc<Self>,
        s: &dyn PushSession,
    ) -> (Vec<String>, HashMap<String, Value>) {
        let candidates = self
            .blocking(|a| {
                if !a.setting_on("notifyMail", true) {
                    return Ok(Vec::new());
                }
                let store = a.store()?;
                let mut out = Vec::new();
                for acc in store.accounts()?.iter().map(|c| &c.account) {
                    if a.mail_muted(&acc.id) {
                        continue;
                    }
                    let inbox = store
                        .mailboxes(&acc.id)
                        .ok()
                        .and_then(|boxes| boxes.into_iter().find(|b| b.kind == KIND_INBOX))
                        .map(|b| b.id)
                        .unwrap_or_default();
                    if !inbox.is_empty() {
                        out.push((acc.id.clone(), inbox));
                    }
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        let own = self.push_own_addresses();
        let mut ids = Vec::new();
        let mut filters = HashMap::new();
        for (id, inbox) in candidates {
            // 推送订阅属于一个会话, 只登记这个会话自己的账号。
            if !s.owns(&id) || !s.supports_email_push(&id) {
                continue;
            }
            let mut filter = json!({"inMailbox": inbox});
            if !own.is_empty() {
                let not_mine: Vec<Value> = own.iter().map(|addr| json!({"from": addr})).collect();
                filter = json!({"operator": "AND", "conditions": [
                    filter,
                    {"operator": "NOT", "conditions": not_mine},
                ]});
            }
            filters.insert(id.clone(), filter);
            ids.push(id);
        }
        (ids, filters)
    }

    /// 自己的地址, 排序后用于推送过滤。
    /// 待接: 通知领域的 ownAddresses (所有登录的登录名 + 所有账号的发件身份, 带缓存); 接上之前只有登录名。
    fn push_own_addresses(&self) -> Vec<String> {
        let mut own: Vec<String> = self
            .read_state()
            .sign_ins()
            .map(|s| s.cfg.username.to_lowercase())
            .filter(|u| !u.is_empty())
            .collect();
        own.sort();
        own.dedup();
        own
    }

    /// 保证中转里有这个登录的登记, 并把最新的设备令牌带过去。
    async fn ensure_relay(
        self: &Arc<Self>,
        sign_in: &str,
        reg: PushRelayReg,
        info: &PushInfo,
        deps: &PushDeps,
    ) -> AppResult<PushRelayReg> {
        let body = json!({
            "topic": PUSH_TOPIC, "token": info.token, "sandbox": info.sandbox,
            // 占位文字: 扩展解不开密文时原样显示; 每次续期都会带上, 换语言后下次续期生效。
            "alert": {"title": "CZL Mail", "body": self.t("新邮件", &[])},
        });
        if !reg.id.is_empty() {
            match deps
                .relay
                .call(
                    Method::PUT,
                    &format!("/v1/subscriptions/{}", reg.id),
                    &reg.secret,
                    Some(body.clone()),
                )
                .await
            {
                Ok(_) => return Ok(reg),
                // 中转那边没有了, 重新登记; 旧 JMAP 订阅指向的地址已失效。
                Err(RelayError::NotFound) => {}
                Err(err) => return Err(err.into()),
            }
        }
        #[derive(Deserialize)]
        struct Created {
            #[serde(default)]
            id: String,
            #[serde(default)]
            secret: String,
            #[serde(default)]
            url: String,
        }
        let created = deps
            .relay
            .call(Method::POST, "/v1/subscriptions", "", Some(body))
            .await?;
        let created: Created =
            serde_json::from_value(created).map_err(|_| AppError::from(RelayError::Decode))?;
        let reg = PushRelayReg {
            id: created.id,
            secret: created.secret,
            url: created.url,
            ..PushRelayReg::default()
        };
        self.save_push_reg(sign_in, reg.clone()).await?;
        Ok(reg)
    }

    /// 从中转取服务端推来的 PushVerification (同样加密, 交原生壳解密), 返回验证码。
    async fn await_verification(
        &self,
        sign_in: &str,
        reg: &PushRelayReg,
        sub_id: &str,
        deps: &PushDeps,
    ) -> AppResult<String> {
        #[derive(Deserialize, Default)]
        struct Pending {
            #[serde(default, deserialize_with = "crate::gojson::null_default")]
            messages: Vec<String>,
        }
        #[derive(Deserialize)]
        struct Verification {
            #[serde(default, rename = "@type")]
            kind: String,
            #[serde(default, rename = "pushSubscriptionId")]
            sub_id: String,
            #[serde(default, rename = "verificationCode")]
            code: String,
        }
        let deadline = tokio::time::Instant::now() + deps.verify_wait;
        while tokio::time::Instant::now() < deadline {
            let pending = deps
                .relay
                .call(
                    Method::GET,
                    &format!("/v1/subscriptions/{}/pending", reg.id),
                    &reg.secret,
                    None,
                )
                .await?;
            let pending: Pending = serde_json::from_value(pending).unwrap_or_default();
            if let Some(native) = &deps.native {
                for m in &pending.messages {
                    let Ok(text) = native.decrypt(m, sign_in).await else {
                        continue;
                    };
                    if let Ok(v) = serde_json::from_str::<Verification>(&text)
                        && v.kind == "PushVerification"
                        && v.sub_id == sub_id
                    {
                        return Ok(v.code);
                    }
                }
            }
            tokio::time::sleep(deps.verify_poll).await;
        }
        Err(AppError::new(2291, "push verification did not arrive"))
    }

    /// 撤掉这个登录的推送 (关了通知、全部静音、退出登录): 删 JMAP 订阅与中转登记。s 为空时只删中转登记。
    async fn drop_push(
        self: &Arc<Self>,
        sign_in: &str,
        s: Option<&dyn PushSession>,
        reg: PushRelayReg,
    ) -> AppResult<()> {
        if reg.id.is_empty() {
            return Ok(());
        }
        if !reg.sub_id.is_empty()
            && let Some(s) = s
            && let Err(err) = s
                .set_push_subscription(None, BTreeMap::new(), vec![reg.sub_id.clone()])
                .await
        {
            tracing::warn!(signin = sign_in, %err, "destroy push subscription");
        }
        match self
            .push_deps()
            .relay
            .call(
                Method::DELETE,
                &format!("/v1/subscriptions/{}", reg.id),
                &reg.secret,
                None,
            )
            .await
        {
            Ok(_) | Err(RelayError::NotFound) => {}
            Err(err) => return Err(err.into()),
        }
        self.save_push_reg(sign_in, PushRelayReg::default()).await
    }

    /// 退出或移除一个登录时撤掉它的推送, 否则这台手机仍会收到该登录的新邮件通知。
    /// 会话还在时连服务器上的订阅一起删; 会话已经没了 (离线、凭据失效) 只删中转登记,
    /// 中转回 404 后服务器会自己停用那个推送地址。
    /// 待接: 会话领域在退出 / 移除登录时调用。
    pub(crate) async fn stop_push(self: &Arc<Self>, sign_in: &str) {
        if !self.push_enabled() || self.store().is_err() {
            return;
        }
        let session: Option<Arc<Syncer>> = self
            .read_state()
            .sign_in(sign_in)
            .and_then(|si| si.session.as_ref())
            .and_then(|s| s.syncer());
        self.set_push_covered(sign_in, &[]);
        let work = async {
            let reg = self.read_push_reg(sign_in).await?;
            let s = session.as_deref().map(|s| s as &dyn PushSession);
            self.drop_push(sign_in, s, reg).await
        };
        let res = tokio::time::timeout(STOP_TIMEOUT, work)
            .await
            .unwrap_or_else(|_| Err(AppError::new(2292, "push relay unreachable")));
        if let Err(err) = res {
            tracing::warn!(signin = sign_in, %err, "drop push");
            // 中转暂时连不上: 登记也不留, 下次登录会重新登记; 留着的话这台手机会一直收到推送。
            let _ = self.save_push_reg(sign_in, PushRelayReg::default()).await;
        }
    }

    /// 主登录换人、清缓存前删掉上一个身份在中转的登记: 旧会话已经没了, 服务器上的订阅删不掉,
    /// 但中转回 404 后服务器会自己停用那个推送地址, 上一个人的新邮件不再推到这台手机。别的登录的登记不动。
    /// 待接: 会话领域在主登录换人时调用。
    pub(crate) async fn forget_push(self: &Arc<Self>) {
        if !self.push_enabled() {
            return;
        }
        let Ok(reg) = self.read_push_reg(accountid::PRIMARY).await else {
            return;
        };
        self.set_push_covered(accountid::PRIMARY, &[]);
        if reg.id.is_empty() {
            return;
        }
        match self
            .push_deps()
            .relay
            .call(
                Method::DELETE,
                &format!("/v1/subscriptions/{}", reg.id),
                &reg.secret,
                None,
            )
            .await
        {
            Ok(_) | Err(RelayError::NotFound) => {}
            Err(err) => tracing::warn!(%err, "forget previous push registration"),
        }
        let _ = self
            .save_push_reg(accountid::PRIMARY, PushRelayReg::default())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::testing::TestApp,
        store::{Mailbox, upsert_mailboxes},
    };

    /// 一个登录的会话: 只认自己前缀的账号, 记下推送订阅的增改删。
    #[derive(Default)]
    struct FakeSession {
        prefix: String,
        inner: Mutex<FakeSessionInner>,
    }

    #[derive(Default)]
    struct FakeSessionInner {
        subs: BTreeMap<String, PushSubscription>,
        next: usize,
        created: Vec<Map<String, Value>>,
        updated: Vec<BTreeMap<String, Map<String, Value>>>,
        deleted: Vec<String>,
    }

    impl FakeSession {
        fn new(prefix: &str) -> Self {
            Self {
                prefix: prefix.to_owned(),
                ..Self::default()
            }
        }
        fn with<T>(&self, f: impl FnOnce(&mut FakeSessionInner) -> T) -> T {
            f(&mut self.inner.lock().unwrap())
        }
    }

    #[async_trait]
    impl PushSession for FakeSession {
        fn server_id(&self, local: &str) -> String {
            accountid::split(local).1.to_owned()
        }
        fn owns(&self, local: &str) -> bool {
            accountid::split(local).0 == self.prefix
        }
        fn supports_email_push(&self, _: &str) -> bool {
            true
        }
        async fn push_subscriptions(&self) -> AppResult<Vec<PushSubscription>> {
            Ok(self.with(|f| f.subs.values().cloned().collect()))
        }
        async fn set_push_subscription(
            &self,
            create: Option<Map<String, Value>>,
            update: BTreeMap<String, Map<String, Value>>,
            destroy: Vec<String>,
        ) -> AppResult<String> {
            Ok(self.with(|f| {
                let mut id = String::new();
                if let Some(create) = create {
                    f.next += 1;
                    id = format!("{}-sub{}", self.prefix, f.next);
                    f.subs.insert(
                        id.clone(),
                        PushSubscription {
                            id: id.clone(),
                            device_client_id: create["deviceClientId"].as_str().unwrap().to_owned(),
                            url: create["url"].as_str().unwrap().to_owned(),
                            ..PushSubscription::default()
                        },
                    );
                    f.created.push(create);
                }
                if !update.is_empty() {
                    f.updated.push(update);
                }
                for d in destroy {
                    f.subs.remove(&d);
                    f.deleted.push(d);
                }
                id
            }))
        }
    }

    /// 推送中转: 每次 POST /v1/subscriptions 发一个新登记, pending 里放该登记对应订阅的验证码。
    #[derive(Default)]
    struct FakeRelay(Mutex<FakeRelayInner>);

    #[derive(Default)]
    struct FakeRelayInner {
        regs: BTreeMap<String, bool>,
        n: usize,
        calls: Vec<String>,
        /// 登记 id → JMAP 订阅 id
        pending: BTreeMap<String, String>,
        /// 每次解密用的登录; 最近一次告诉原生壳的附加登录。
        decrypted_as: Vec<String>,
        native_sign_ins: Vec<String>,
        /// 旧版原生壳: 只会用设备 auth 解密。
        old_native: bool,
    }

    impl FakeRelay {
        fn with<T>(&self, f: impl FnOnce(&mut FakeRelayInner) -> T) -> T {
            f(&mut self.0.lock().unwrap())
        }
    }

    #[async_trait]
    impl PushRelay for FakeRelay {
        async fn call(
            &self,
            method: Method,
            path: &str,
            _secret: &str,
            _body: Option<Value>,
        ) -> Result<Value, RelayError> {
            self.with(|r| {
                r.calls.push(format!("{method} {path}"));
                if method == Method::POST && path == "/v1/subscriptions" {
                    r.n += 1;
                    let id = format!("relay{}", r.n);
                    r.regs.insert(id.clone(), true);
                    return Ok(json!({"id": id, "secret": format!("secret-{id}"), "url": format!("https://relay.example/{id}")}));
                }
                if let Some(id) = path
                    .strip_prefix("/v1/subscriptions/")
                    .and_then(|p| p.strip_suffix("/pending"))
                {
                    let sub = r.pending.get(id).cloned().unwrap_or_default();
                    let msg = json!({"@type":"PushVerification","pushSubscriptionId":sub,"verificationCode":format!("code-{sub}")});
                    return Ok(json!({"messages": [msg.to_string()]}));
                }
                let id = path.trim_start_matches("/v1/subscriptions/");
                if (method == Method::DELETE || method == Method::PUT) && !r.regs.contains_key(id) {
                    return Err(RelayError::NotFound);
                }
                if method == Method::DELETE {
                    r.regs.remove(id);
                }
                Ok(Value::Null)
            })
        }
    }

    #[async_trait]
    impl PushNative for FakeRelay {
        async fn device_info(&self) -> AppResult<PushInfo> {
            Ok(PushInfo {
                token: "tok".into(),
                p256dh: "key1".into(),
                auth: TEST_DEVICE_AUTH.into(),
                device_id: "dev1".into(),
                ..PushInfo::default()
            })
        }
        async fn decrypt(&self, body: &str, sign_in: &str) -> AppResult<String> {
            self.with(|r| {
                r.decrypted_as.push(sign_in.to_owned());
                if r.old_native && !sign_in.is_empty() {
                    return Err(AppError::new(2290, "decrypt failed"));
                }
                Ok(body.to_owned())
            })
        }
        async fn sign_ins(&self, prefixes: &[String]) -> AppResult<()> {
            self.with(|r| r.native_sign_ins = prefixes.to_vec());
            Ok(())
        }
    }

    /// 16 字节的设备 auth (base64url)。
    const TEST_DEVICE_AUTH: &str = "AAECAwQFBgcICQoLDA0ODw";
    /// base64url(HMAC-SHA256(00..0f, "czlmail push auth s2")[:16]), 用 Python 独立算出。
    const PUSH_AUTH_VECTOR_S2: &str = "F_TuYA2bDaAJIPakrEq5uw";

    /// 有主登录 (账号 c) 与附加登录 s2 (账号 s2~c, 与主登录的账号 id 相同) 的 App, 两边都有收件箱。
    fn push_test_app() -> (TestApp, Arc<FakeRelay>) {
        let t = TestApp::new();
        t.accounts(&[("c", true, true), ("s2~c", true, false)]);
        for acc in ["c", "s2~c"] {
            let inbox = Mailbox {
                id: "inbox".into(),
                name: "Inbox".into(),
                role: "inbox".into(),
                ..Mailbox::default()
            };
            t.store()
                .write(|tx| upsert_mailboxes(tx, acc, std::slice::from_ref(&inbox)))
                .unwrap();
        }
        t.set_sign_ins(
            "https://one.example/jmap",
            "me@one.example",
            &[("s2", "https://two.example/jmap", "me@two.example")],
        );
        let relay = Arc::new(FakeRelay::default());
        t.app.push.enabled.store(true, Ordering::Release);
        t.app.set_push_deps(PushDeps {
            native: Some(relay.clone()),
            relay: relay.clone(),
            verify_poll: Duration::from_millis(1),
            verify_wait: PUSH_VERIFY_WAIT,
        });
        (t, relay)
    }

    /// 跑一轮 sync_push; 新建订阅时让中转回该订阅的验证码。
    async fn sync_push_verified(t: &TestApp, relay: &FakeRelay, sign_in: &str, s: &FakeSession) {
        // 订阅 id 在创建时才知道: 预先按假会话的编号规则登记好验证消息。
        let next = format!("{}-sub{}", s.prefix, s.with(|f| f.next) + 1);
        relay.with(|r| {
            let ids: Vec<String> = r.regs.keys().cloned().collect();
            for id in ids {
                r.pending.insert(id, next.clone());
            }
            let upcoming = format!("relay{}", r.n + 1);
            r.pending.insert(upcoming, next.clone());
        });
        t.app.sync_push(sign_in, s).await.unwrap();
    }

    fn regs(t: &TestApp) -> BTreeMap<String, PushRelayReg> {
        load_push_regs(&t.store())
    }

    /// 两个登录各自建一份订阅与中转登记, 只覆盖自己的账号; 推送通知按中转登记认回正确的本机账号。
    #[tokio::test]
    async fn push_per_sign_in() {
        let (t, relay) = push_test_app();
        let primary = FakeSession::new("");
        let second = FakeSession::new("s2");
        sync_push_verified(&t, &relay, "", &primary).await;
        sync_push_verified(&t, &relay, "s2", &second).await;

        assert_eq!(primary.with(|f| f.created.len()), 1);
        assert_eq!(second.with(|f| f.created.len()), 1);
        // 订阅里的账号是服务器上的 id, 只含自己的账号。
        for s in [&primary, &second] {
            let ep = s.with(|f| f.created[0]["emailPush"].clone());
            assert_eq!(ep.as_object().unwrap().len(), 1);
            assert!(ep["c"].is_object(), "{ep}");
        }
        let r = regs(&t);
        assert_eq!(r.len(), 2);
        assert!(!r[""].id.is_empty() && !r["s2"].id.is_empty() && r[""].id != r["s2"].id);
        assert_eq!(
            (r[""].sub_id.as_str(), r["s2"].sub_id.as_str()),
            ("-sub1", "s2-sub1")
        );
        assert!(t.app.push_covers("c") && t.app.push_covers("s2~c"));
        // 自己 (任一登录) 发的信不推。
        let filter = second.with(|f| f.created[0]["emailPush"].to_string());
        for addr in ["me@one.example", "me@two.example"] {
            assert!(filter.contains(addr), "{filter}");
        }

        // 每个登录的订阅用自己的 auth: 主登录是设备原来的, 附加登录是派生的。
        let primary_keys = primary.with(|f| f.created[0]["keys"].clone());
        let second_keys = second.with(|f| f.created[0]["keys"].clone());
        let want_second = push_auth_for(TEST_DEVICE_AUTH, "s2").unwrap();
        assert_eq!(primary_keys["auth"], TEST_DEVICE_AUTH);
        assert_eq!(second_keys["auth"], json!(want_second));
        assert_ne!(want_second, TEST_DEVICE_AUTH);
        assert_eq!(primary_keys["p256dh"], second_keys["p256dh"]);
        // 验证消息按各自登录的 auth 解密; 原生壳知道 s2 有推送。
        assert_eq!(relay.with(|r| r.decrypted_as.clone()), vec!["", "s2"]);
        assert_eq!(relay.with(|r| r.native_sign_ins.clone()), vec!["s2"]);

        // 续期: 订阅还在, 只更新过期时间与账号, 不新建。
        t.app.sync_push("s2", &second).await.unwrap();
        // 第一次更新是写验证码。
        assert_eq!(second.with(|f| (f.created.len(), f.updated.len())), (1, 2));
        let last = second.with(|f| f.updated.last().unwrap()["s2-sub1"].clone());
        assert!(last["expires"].is_string(), "{last:?}");
        assert_eq!(primary.with(|f| f.created.len()), 1);
    }

    /// 静音一个登录的全部账号: 只撤它的订阅与中转登记, 另一个登录照旧。
    #[tokio::test]
    async fn push_drops_only_muted_sign_in() {
        let (t, relay) = push_test_app();
        let primary = FakeSession::new("");
        let second = FakeSession::new("s2");
        sync_push_verified(&t, &relay, "", &primary).await;
        sync_push_verified(&t, &relay, "s2", &second).await;

        t.store()
            .set_string_setting("mutedMailAccounts", r#"["s2~c"]"#)
            .unwrap();
        t.app.sync_push("s2", &second).await.unwrap();
        assert_eq!(second.with(|f| (f.subs.len(), f.deleted.len())), (0, 1));
        let r = regs(&t);
        assert!(!r.contains_key("s2") && !r[""].id.is_empty());
        assert!(!t.app.push_covers("s2~c") && t.app.push_covers("c"));
    }

    /// 退出 / 移除一个登录: 会话不在时只删中转登记; 别的登录不动。主登录换人只删主登录的登记。
    #[tokio::test]
    async fn stop_push_per_sign_in() {
        let (t, relay) = push_test_app();
        let primary = FakeSession::new("");
        let second = FakeSession::new("s2");
        sync_push_verified(&t, &relay, "", &primary).await;
        sync_push_verified(&t, &relay, "s2", &second).await;
        let before = regs(&t);

        // s2 没有挂会话: 只删中转登记。
        t.app.stop_push("s2").await;
        assert!(!relay.with(|r| r.regs.contains_key(&before["s2"].id)));
        assert!(relay.with(|r| r.regs.contains_key(&before[""].id)));
        let r = regs(&t);
        assert!(r.len() == 1 && !r[""].id.is_empty(), "{r:?}");
        assert!(!t.app.push_covers("s2~c") && t.app.push_covers("c"));

        sync_push_verified(&t, &relay, "s2", &second).await;
        t.app.forget_push().await;
        let r = regs(&t);
        assert!(!r.contains_key("") && !r["s2"].id.is_empty(), "{r:?}");
    }

    /// 旧版只存了一份登记 (属于主登录): 升级后认作主登录的登记, 写回时换成按登录分开的格式。
    #[tokio::test]
    async fn push_legacy_registration() {
        let (t, _) = push_test_app();
        let legacy = r#"{"id":"old","secret":"s","url":"https://relay.example/old","keyId":"key1","subId":"sub-old","accounts":["c"]}"#;
        t.store()
            .set_string_setting(SETTING_PUSH_RELAY, legacy)
            .unwrap();
        let reg = t.app.load_push_reg(&t.store(), "");
        assert_eq!((reg.id.as_str(), reg.sub_id.as_str()), ("old", "sub-old"));
        assert!(t.app.load_push_reg(&t.store(), "s2").id.is_empty());
        t.app.prime_push("");
        assert!(t.app.push_covers("c") && !t.app.push_covers("s2~c"));
        t.app
            .save_push_reg(
                "s2",
                PushRelayReg {
                    id: "new".into(),
                    ..PushRelayReg::default()
                },
            )
            .await
            .unwrap();
        let raw = t.store().string_setting(SETTING_PUSH_RELAY).unwrap();
        let state: PushRelayState = serde_json::from_str(&raw).unwrap();
        let regs = state.sign_ins.unwrap();
        assert_eq!(
            (regs[""].id.as_str(), regs["s2"].id.as_str()),
            ("old", "new")
        );
    }

    /// 唤醒要让每个登录的推送循环都醒。
    #[tokio::test]
    async fn wake_push_reaches_every_loop() {
        let t = TestApp::new();
        let mut w1 = t.app.push.wake.subscribe();
        let mut w2 = t.app.push.wake.subscribe();
        t.app.wake_push();
        for w in [&mut w1, &mut w2] {
            tokio::time::timeout(Duration::from_secs(1), w.changed())
                .await
                .unwrap()
                .unwrap();
        }
        // 唤醒之后新订阅的不会立即醒。
        let mut w3 = t.app.push.wake.subscribe();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), w3.changed())
                .await
                .is_err()
        );
    }

    #[test]
    fn set_push_covered_per_sign_in() {
        let t = TestApp::new();
        t.app.set_push_covered("", &["c".to_owned()]);
        t.app.set_push_covered("s2", &["s2~c".to_owned()]);
        t.app.set_push_covered("", &[]);
        assert!(!t.app.push_covers("c") && t.app.push_covers("s2~c"));
    }

    /// 附加登录的 auth 派生与原生壳必须一致: 固定一组向量, 两边测试用同一组。
    #[test]
    fn push_auth_for_vectors() {
        assert_eq!(
            push_auth_for(TEST_DEVICE_AUTH, "").unwrap(),
            TEST_DEVICE_AUTH
        );
        let got = push_auth_for(TEST_DEVICE_AUTH, "s2").unwrap();
        assert_eq!(got, PUSH_AUTH_VECTOR_S2);
        let other = push_auth_for(TEST_DEVICE_AUTH, "s3").unwrap();
        assert!(other != got && other.len() == 22, "{other}");
        assert!(push_auth_for("!!", "s2").is_err());
    }

    /// 验证没成功的订阅不算推送已生效: 下一轮不续期, 删掉重建, 同步照常弹通知。
    #[tokio::test]
    async fn push_unverified_subscription_not_renewed() {
        let (t, relay) = push_test_app();
        let second = FakeSession::new("s2");
        relay.with(|r| r.old_native = true);
        let mut deps = t.app.push_deps();
        deps.verify_wait = Duration::from_millis(20);
        t.app.set_push_deps(deps);

        assert!(t.app.sync_push("s2", &second).await.is_err());
        assert!(!t.app.push_covers("s2~c"));
        // 下一轮: 不能当成续期, 应删掉旧订阅重来。
        assert!(t.app.sync_push("s2", &second).await.is_err());
        assert!(!t.app.push_covers("s2~c"));
        assert_eq!(second.with(|f| (f.created.len(), f.subs.len())), (2, 1));
        for u in second.with(|f| f.updated.clone()) {
            assert!(u.get("s2-sub1").is_none_or(|p| !p.contains_key("expires")));
        }
    }

    /// 没有原生壳 (桌面) 时推送不可用, 报 2290 且不算已覆盖。
    #[tokio::test]
    async fn push_unavailable_without_native_shell() {
        let (t, relay) = push_test_app();
        t.app.set_push_deps(PushDeps {
            native: None,
            relay,
            ..PushDeps::default()
        });
        let err = t
            .app
            .sync_push("", &FakeSession::new(""))
            .await
            .unwrap_err();
        assert_eq!(err.code, 2290);
        assert!(!t.app.push_covers("c"));
    }
}
