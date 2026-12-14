//! 附加登录的跨设备同步 (Go 的 `signin_sync.go`): 在一台设备上添加的附加登录, 别的设备 (主登录是同一个人) 自动加上,
//! 不用逐个再填。
//!
//! 存成主登录个人网盘的 `CZL Mail/sign-ins.json` (读写见 [`super::drive_sync`])。服务器地址、用户名、登录方式明文存,
//! 应用专用密码用同步口令加密 ([`crate::syncseal`]): 口令每台设备输一次, 推导出的密钥存本机密钥库, 口令本身不存。
//! 浏览器授权的登录只同步配置, 令牌不同步 (动态注册的客户端与轮换的刷新令牌都属于一台设备), 加进来是「已退出」,
//! 点登录授权一次。
//!
//! 逐条"最后修改者胜": 本机每条一行 app_settings (`syncedSignIn:<同步键>`, 值是配置 JSON, 移除写空串留墓碑),
//! 添加、重新登录 (密码可能换了) 与移除时刷新; 同步键同 account-settings.json 的登录键 (会话地址 + "#@" + 用户名)。
//! 别的设备移除的登录在本机也移除; 退出登录只影响本机。
//!
//! 在本机加上、移除、重连登录要用会话的能力, 由接会话的一方经 [`SignInConnector`] 提供
//! (挂在 `App.hooks.drive` 上, 见 [`super::drive_sync::DriveSync::set_connector`])。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App, Args,
    account_looks::{LookSignIn, look_endpoint},
    args::reply,
    drive_sync::{
        CODE_NO_DRIVE_SYNC, DRIVE_SYNC_FOLDER, DRIVE_SYNC_TIMEOUT, go_json_indent, iso_time,
        now_iso, parse_iso, retry_drive_sync, with_timeout,
    },
    hooks::DriveFile,
    settings::EVENT_ACCOUNTS_CHANGED,
    state::{SignIn, not_signed_in},
};
use crate::{
    AppError, AppResult, accountid,
    config::{AUTH_OAUTH, AUTH_PASSWORD, Config, ConfigError, File},
    gojson::null_default,
    keychain::KeychainError,
    store::{DataType, StoreError, TimedSetting, put_timed_setting},
    syncseal::{self, Params, SealKey},
};

const SIGN_IN_SYNC_FILE_NAME: &str = "sign-ins.json";
const SIGN_IN_SYNC_FILE_TYPE: &str = "czlmail-sign-ins";
/// 本机 app_settings 里同步记录的键前缀, 后接同步键。
const SYNCED_SIGN_IN_PREFIX: &str = "syncedSignIn:";
/// 同步密钥在系统密钥库里的条目名。
const SIGN_IN_SYNC_KEY_ENTRY: &str = "sign-in-sync-key";
/// 读状态、开启与重设的时间上限 (Go 的 30 秒)。
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);

/// 本机的密钥与网盘里的对不上: 口令在别的设备上改过 (或重设了)。
pub(super) const CODE_SYNC_STALE: u16 = 2189;

fn sync_stale() -> AppError {
    AppError::new(
        CODE_SYNC_STALE,
        "the sync passphrase was changed on another device; enter the new one",
    )
}

/// 主登录的网盘还没同步完 (刚登录): 这时看不到网盘里已有的同步文件, 不能新建口令。
fn drive_not_ready() -> AppError {
    AppError::new(
        2175,
        "the personal files have not finished syncing yet; try again in a moment",
    )
}

pub(super) const ASYNC_METHODS: &[&str] = &[
    "SyncSignIns",
    "EnableSignInSync",
    "DisableSignInSync",
    "ResetSignInSync",
    "GetSignInSync",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SyncSignIns" => app.sync_sign_ins().await.map(|()| Value::Null),
        "EnableSignInSync" => match args.get::<String>(0) {
            Ok(p) => app.enable_sign_in_sync(&p).await.map(|()| Value::Null),
            Err(err) => Err(err),
        },
        "ResetSignInSync" => match args.get::<String>(0) {
            Ok(p) => app.reset_sign_in_sync(&p).await.map(|()| Value::Null),
            Err(err) => Err(err),
        },
        "DisableSignInSync" => app
            .blocking(|a| a.disable_sign_in_sync())
            .await
            .map(|()| Value::Null),
        "GetSignInSync" => app.get_sign_in_sync().await.and_then(reply),
        _ => return None,
    })
}

/// 附加登录同步要用的会话能力, 由接会话的一方实现 (Go 里这些是 App 的方法)。
#[async_trait]
pub(crate) trait SignInConnector: Send + Sync {
    /// 移除一个附加登录 (Go 的 `removeSignIn`): 停掉会话, 删掉凭据、缓存与 config.json 里的配置。
    /// 之后由调用方处理「只剩一个已退出的主登录」。
    async fn remove_sign_in(&self, id: &str) -> AppResult<()>;
    /// 用这个应用专用密码向登录的会话地址核实一次 (Go 的 `probeSession` + `basicAuthClient`)。
    /// `Ok(true)` 能用; `Ok(false)` 服务器明确拒绝了凭据; `Err` 没核实成 (断网、超时、服务器出错), 下一轮再试。
    async fn verify_password(&self, cfg: &Config, password: &str) -> AppResult<bool>;
    /// 用密钥库里刚换上的密码重连一个没有会话的登录 (Go 的 `RetrySignIn`)。
    async fn retry_sign_in(&self, id: &str) -> AppResult<()>;
    /// 恢复刚加上的登录的会话: 连不上时同启动恢复一样退避重试, 或在凭据被拒时提示重新登录
    /// (Go 的 `restoreWithRetry`)。连上或放弃后返回。
    async fn restore_sign_in(&self, id: &str);
}

/// 一个附加登录里可以同步的配置: 不含凭据, 也不含本机状态 (是否退出)。字段顺序同 Go, 存出来的 JSON 逐字节一致。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SyncedSignIn {
    #[serde(deserialize_with = "null_default")]
    server: String,
    #[serde(deserialize_with = "null_default")]
    auth_method: String,
    #[serde(deserialize_with = "null_default")]
    session_endpoint: String,
    #[serde(deserialize_with = "null_default")]
    username: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    issuer: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    client_id: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    redirect_uri: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    scopes: Vec<String>,
}

impl SyncedSignIn {
    fn of(cfg: &Config) -> Self {
        Self {
            server: cfg.server_host.clone(),
            auth_method: cfg.auth_method.clone(),
            session_endpoint: cfg.session_endpoint.clone(),
            username: cfg.username.clone(),
            issuer: cfg.issuer.clone(),
            client_id: cfg.client_id.clone(),
            redirect_uri: cfg.redirect_uri.clone(),
            scopes: cfg.scopes.clone().unwrap_or_default(),
        }
    }

    fn config(&self) -> Config {
        Config {
            server_host: self.server.clone(),
            auth_method: self.auth_method.clone(),
            session_endpoint: self.session_endpoint.clone(),
            username: self.username.clone(),
            issuer: self.issuer.clone(),
            client_id: self.client_id.clone(),
            redirect_uri: self.redirect_uri.clone(),
            scopes: (!self.scopes.is_empty()).then(|| self.scopes.clone()),
            ..Config::default()
        }
    }

    fn encode(&self) -> String {
        crate::gojson::to_string(self).unwrap_or_default()
    }
}

/// 解开一条记录; 墓碑 (空串) 与不完整的配置报告 `false`。
fn decode_synced_sign_in(v: &str) -> (SyncedSignIn, bool) {
    if v.is_empty() {
        return (SyncedSignIn::default(), false);
    }
    let Ok(s) = serde_json::from_str::<SyncedSignIn>(v) else {
        return (SyncedSignIn::default(), false);
    };
    let ok = !s.session_endpoint.is_empty()
        && !s.username.is_empty()
        && (s.auth_method == AUTH_PASSWORD || s.auth_method == AUTH_OAUTH);
    (s, ok)
}

/// 一个登录的同步键, 与 account-settings.json 里登录那一节的键相同。
fn sign_in_sync_key(cfg: &Config) -> String {
    LookSignIn {
        id: String::new(),
        endpoint: look_endpoint(cfg),
        user: cfg.username.clone(),
    }
    .sync_key("", true)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SignInSyncFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    encryption: Option<Params>,
    #[serde(deserialize_with = "null_default")]
    sign_ins: BTreeMap<String, SignInSyncEntry>,
}

/// 文件里的一个登录; `sign_in` 为空是墓碑。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SignInSyncEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in: Option<SyncedSignIn>,
    /// 用同步口令加密的应用专用密码 (附加数据为同步键); 浏览器授权的登录、或没有一台设备存着密码时为空。
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    password: String,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

fn parse_sign_in_sync_file(data: Option<&[u8]>) -> AppResult<SignInSyncFile> {
    let Some(data) = data else {
        return Ok(SignInSyncFile::default());
    };
    serde_json::from_slice::<SignInSyncFile>(data)
        .ok()
        .filter(|f| f.kind == SIGN_IN_SYNC_FILE_TYPE)
        .ok_or_else(|| {
            AppError::new(
                2168,
                format!("{DRIVE_SYNC_FOLDER}/{SIGN_IN_SYNC_FILE_NAME} is not a sign-in sync file"),
            )
        })
}

/// 本机密钥库里的同步密钥。字段顺序同 Go。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct KeyRecord {
    /// 主登录的同步键: 网盘属于主登录, 主登录换了人, 旧密钥就作废。
    #[serde(deserialize_with = "null_default")]
    owner: String,
    #[serde(deserialize_with = "null_default")]
    params: Params,
    #[serde(deserialize_with = "null_default")]
    key: String,
}

/// 解开的本机同步密钥。
#[derive(Debug, Clone)]
struct SyncKey {
    params: Params,
    key: SealKey,
}

/// 设置 → 账户里附加登录同步的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct SignInSyncStatus {
    /// unavailable 主登录没有网盘 (或未登录); loading 网盘还没同步完; damaged 网盘里的文件坏了, 只能重设;
    /// off 没开启; locked 别的设备开启了, 本机还没输入口令; stale 口令在别的设备上改过; on 已开启。
    state: String,
    /// 网盘里有、本机还没有的附加登录 (用户名 · 服务器), 提示输入口令时列出。
    pending: Vec<String>,
}

/// 合并后本机要做的事: 加上、移除或更新一个附加登录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SignInSyncAction {
    key: String,
    sign_in: SyncedSignIn,
    removed: bool,
    /// 解开的应用专用密码, 没有或解不开时为空。
    password: String,
}

#[derive(Debug, Default)]
struct SignInSyncPlan {
    /// 要写进本机的同步记录 (键不带前缀)。
    changes: BTreeMap<String, TimedSetting>,
    /// 写回网盘的全部条目; `write` 为真时需要写。
    out: BTreeMap<String, SignInSyncEntry>,
    write: bool,
    /// 远端较新的条目, 本机据此加上、移除或更新登录。
    actions: Vec<SignInSyncAction>,
}

/// 找同步键对应的本机登录 (主登录为空串)。
fn find_sign_in_by_sync_key(f: &File, key: &str) -> Option<String> {
    if f.config.configured() && sign_in_sync_key(&f.config) == key {
        return Some(accountid::PRIMARY.to_owned());
    }
    f.sign_ins
        .iter()
        .find(|s| !s.config.session_endpoint.is_empty() && sign_in_sync_key(&s.config) == key)
        .map(|s| s.id.clone())
}

/// 逐条合并本机记录与网盘条目, 较新的一方胜; 时间相同而内容不同时按内容比大小, 两台设备结论一致。
/// `password` 按同步键取本机存的应用专用密码, 用来给网盘条目补上或更新加密的密码。
///
/// 网盘里的条目不全信: 配置对不上它的同步键的 (被人改了服务器地址, 想骗设备把密码发过去) 当作不存在;
/// 读不懂的 (以后的版本加的登录方式) 原样保留, 不当成移除。只有空条目是墓碑。
fn plan_sign_in_sync(
    local: &HashMap<String, TimedSetting>,
    remote: &BTreeMap<String, SignInSyncEntry>,
    key: &SealKey,
    password: &dyn Fn(&str) -> String,
) -> SignInSyncPlan {
    let mut plan = SignInSyncPlan::default();
    let keys: BTreeSet<&String> = local.keys().chain(remote.keys()).collect();
    for k in keys {
        let in_local = local.contains_key(k);
        let l = local.get(k).cloned().unwrap_or_default();
        let mut in_remote = remote.contains_key(k);
        let r = remote.get(k).cloned().unwrap_or_default();
        let mut rv = TimedSetting {
            value: String::new(),
            updated_at: parse_iso(&r.updated_at),
        };
        if in_remote && let Some(s) = &r.sign_in {
            rv.value = s.encode();
            let (s, ok) = decode_synced_sign_in(&rv.value);
            if ok && sign_in_sync_key(&s.config()) != *k {
                in_remote = false;
            } else if !ok && (!in_local || rv.updated_at >= l.updated_at) {
                plan.out.insert(k.clone(), r.clone());
                continue;
            } else if !ok {
                in_remote = false;
            }
        }
        if !in_local && !in_remote {
            plan.write = true;
            continue;
        }
        let from_remote = in_remote
            && (!in_local
                || rv.updated_at > l.updated_at
                || (rv.updated_at == l.updated_at && rv.value >= l.value));
        let winner = if from_remote {
            if !in_local || rv.updated_at != l.updated_at || rv.value != l.value {
                plan.changes.insert(k.clone(), rv.clone());
                let mut act = SignInSyncAction {
                    key: k.clone(),
                    ..SignInSyncAction::default()
                };
                let (s, ok) = decode_synced_sign_in(&rv.value);
                if ok {
                    act.sign_in = s;
                    if !r.password.is_empty() {
                        act.password = syncseal::open(key, k, &r.password).unwrap_or_default();
                    }
                } else {
                    act.removed = true;
                }
                plan.actions.push(act);
            }
            rv
        } else {
            plan.write = true;
            l
        };

        let mut e = SignInSyncEntry {
            updated_at: iso_time(winner.updated_at),
            ..SignInSyncEntry::default()
        };
        let (s, ok) = decode_synced_sign_in(&winner.value);
        if ok && s.auth_method == AUTH_PASSWORD {
            // 本机胜出时用本机的密码; 远端胜出但没带密码 (加它的设备没开同步时退出过) 时也补上本机的。
            // 本机没有密码 (退出了、或服务器拒绝了) 时沿用远端的。
            if from_remote {
                e.password = r.password.clone();
            }
            if !from_remote || e.password.is_empty() {
                let pw = password(k);
                if !pw.is_empty() {
                    if let Ok(sealed) = syncseal::seal(key, k, &pw) {
                        e.password = sealed;
                        plan.write = true;
                    }
                } else if in_remote {
                    e.password = r.password.clone();
                }
            }
        }
        if ok {
            e.sign_in = Some(s);
        }
        plan.out.insert(k.clone(), e);
    }
    plan.actions.sort_by(|x, y| x.key.cmp(&y.key));
    plan
}

impl App {
    fn primary_sync_key(&self) -> String {
        sign_in_sync_key(&self.read_state().primary.cfg)
    }

    /// 本机的同步密钥; 没开启 (或属于以前的主登录) 时为 `None`。在阻塞线程上调用。
    fn load_sign_in_sync_key(&self) -> AppResult<Option<SyncKey>> {
        let raw = match self.credentials.keychain().get(SIGN_IN_SYNC_KEY_ENTRY) {
            Ok(raw) => raw,
            Err(KeychainError::NotFound) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let Ok(rec) = serde_json::from_str::<KeyRecord>(&raw) else {
            return Ok(None);
        };
        if rec.owner != self.primary_sync_key() {
            return Ok(None);
        }
        let Some(key) = STANDARD
            .decode(&rec.key)
            .ok()
            .and_then(|b| SealKey::from_bytes(&b))
        else {
            return Ok(None);
        };
        if !syncseal::verify(&key, &rec.params) {
            return Ok(None);
        }
        Ok(Some(SyncKey {
            params: rec.params,
            key,
        }))
    }

    /// 在阻塞线程上调用。
    fn save_sign_in_sync_key(&self, params: &Params, key: &SealKey) -> AppResult<()> {
        let rec = KeyRecord {
            owner: self.primary_sync_key(),
            params: params.clone(),
            key: STANDARD.encode(key.as_bytes()),
        };
        let raw = crate::gojson::to_string(&rec).unwrap_or_default();
        self.credentials
            .keychain()
            .set(SIGN_IN_SYNC_KEY_ENTRY, &raw)?;
        Ok(())
    }

    /// 主登录个人网盘的文件列表是否已同步过一次。刚登录时本地还没有网盘的文件列表,
    /// 读不到网盘里已有的同步文件, 这时既不能判断「没开启」, 也不能写文件 (会建出第二个同名文件)。
    async fn drive_ready(self: &Arc<Self>) -> bool {
        self.blocking(|a| {
            let store = a.store()?;
            let account = a.personal_account_id(&store);
            if account.is_empty() {
                return Ok(false);
            }
            Ok(!store.state(&account, DataType::FileNode)?.is_empty())
        })
        .await
        .unwrap_or(false)
    }

    /// 读网盘里的同步文件, 报告附加登录同步的状态。
    async fn get_sign_in_sync(self: &Arc<Self>) -> AppResult<SignInSyncStatus> {
        let _guard = self.hooks.drive.lock().await;
        with_timeout(STATUS_TIMEOUT, async {
            let mut out = SignInSyncStatus {
                state: "unavailable".to_owned(),
                pending: Vec::new(),
            };
            // 网盘还没引导过 (刚登录): 不在这里抢着全量拉取 (大网盘 30 秒内拉不完, 白拉), 等主同步循环引导完。
            if !self.drive_ready().await {
                let account = self.drive_account().await.unwrap_or_default();
                if !account.is_empty()
                    && let Ok(route) = self.route(&account).await
                    && let Ok(syncer) = route.syncer()
                    && syncer.supports_files(&account)
                {
                    out.state = "loading".to_owned();
                }
                return Ok(out);
            }
            let data = match self.open_drive_sync_file(SIGN_IN_SYNC_FILE_NAME).await {
                Ok((_, data)) => data,
                Err(err) if err.code == CODE_NO_DRIVE_SYNC || err.code == not_signed_in().code => {
                    return Ok(out);
                }
                Err(err) => return Err(err),
            };
            let remote = match parse_sign_in_sync_file(data.as_deref()) {
                Ok(remote) => remote,
                Err(err) => {
                    tracing::warn!(%err, "sign-in sync file unreadable");
                    out.state = "damaged".to_owned();
                    return Ok(out);
                }
            };
            let (rec, file) = self
                .blocking(|a| Ok((a.load_sign_in_sync_key()?, a.config.load_file().ok())))
                .await?;
            out.state = match (&rec, &remote.encryption) {
                (None, Some(_)) => "locked",
                (None, None) => "off",
                (Some(rec), Some(enc)) if !enc.same_key(&rec.params) => "stale",
                _ => "on",
            }
            .to_owned();
            if let Some(f) = file {
                for (k, e) in &remote.sign_ins {
                    if let Some(s) = &e.sign_in
                        && find_sign_in_by_sync_key(&f, k).is_none()
                    {
                        out.pending.push(format!("{} · {}", s.username, s.server));
                    }
                }
            }
            out.pending.sort();
            Ok(out)
        })
        .await
    }

    /// 在本机开启附加登录同步: 网盘里已有同步 (别的设备开启的) 时核对口令, 没有时用这个口令新建。
    /// 开启后立即同步一次, 网盘里有、本机没有的附加登录随之加上。
    async fn enable_sign_in_sync(self: &Arc<Self>, passphrase: &str) -> AppResult<()> {
        self.unlock_sign_in_sync(passphrase).await?;
        self.sync_sign_ins().await
    }

    async fn unlock_sign_in_sync(self: &Arc<Self>, passphrase: &str) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        with_timeout(STATUS_TIMEOUT, async {
            let (_, data) = self.open_drive_sync_file(SIGN_IN_SYNC_FILE_NAME).await?;
            let remote = parse_sign_in_sync_file(data.as_deref())?;
            if remote.encryption.is_none() && !self.drive_ready().await {
                return Err(drive_not_ready());
            }
            let passphrase = passphrase.to_owned();
            let created = remote.encryption.is_none();
            self.blocking(move |a| {
                // Argon2 推导要一秒左右, 放在阻塞线程上。
                let (params, key) = match remote.encryption {
                    Some(p) => {
                        let key = syncseal::unlock(&passphrase, &p)?;
                        (p, key)
                    }
                    // 网盘里还没有: 新建参数, 文件在随后的同步里写出。
                    None => syncseal::new(&passphrase)?,
                };
                tracing::info!(new = created, "sign-in sync enabled");
                a.save_sign_in_sync_key(&params, &key)
            })
            .await
        })
        .await
    }

    /// 换一个同步口令 (改口令或忘了旧口令)。本机的密钥还对得上网盘时, 已同步的密码全部改用新口令加密;
    /// 对不上时 (忘了口令) 只有本机存着的密码能重新加密, 只存在别的设备上的密码要在那台设备上输入新口令后补上。
    /// 别的设备之后要输入新口令。
    async fn reset_sign_in_sync(self: &Arc<Self>, passphrase: &str) -> AppResult<()> {
        // 新参数与旧密钥在重试之外各取一次: 重试时本机已存成新密钥, 再读就分不出旧的了,
        // 已同步的密码会被当成解不开丢掉。
        let passphrase = passphrase.to_owned();
        let (params, key, old) = self
            .blocking(move |a| {
                let (params, key) = syncseal::new(&passphrase)?;
                Ok((params, key, a.load_sign_in_sync_key()?))
            })
            .await?;
        retry_drive_sync(|| self.reset_sign_in_sync_once(&params, &key, old.as_ref())).await?;
        self.sync_sign_ins().await
    }

    async fn reset_sign_in_sync_once(
        self: &Arc<Self>,
        params: &Params,
        key: &SealKey,
        old: Option<&SyncKey>,
    ) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        with_timeout(STATUS_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(SIGN_IN_SYNC_FILE_NAME).await?;
            if !self.drive_ready().await {
                return Err(drive_not_ready());
            }
            let mut remote = parse_sign_in_sync_file(data.as_deref()).unwrap_or_else(|err| {
                // 文件坏了: 重设就是从空文件重新开始, 各设备之后把自己的附加登录再写进来。
                tracing::warn!(%err, "resetting unreadable sign-in sync file");
                SignInSyncFile::default()
            });
            let can_open = match (old, &remote.encryption) {
                (Some(old), Some(enc)) => enc.same_key(&old.params),
                _ => false,
            };
            for (k, e) in &mut remote.sign_ins {
                if e.password.is_empty() {
                    continue;
                }
                let sealed = std::mem::take(&mut e.password);
                if can_open
                    && let Some(old) = old
                    && let Ok(pw) = syncseal::open(&old.key, k, &sealed)
                {
                    e.password = syncseal::seal(key, k, &pw).unwrap_or_default();
                }
            }
            remote.version = 1;
            remote.kind = SIGN_IN_SYNC_FILE_TYPE.to_owned();
            remote.encryption = Some(params.clone());
            remote.exported_at = now_iso();
            // 先写网盘再存本机密钥: 写网盘失败 (超时、一直撞上别的设备的写入) 时什么都没变, 旧口令照常能用;
            // 存密钥失败时网盘已是新口令, 本机显示「口令已更改」, 输入刚设的口令就能接上。
            // 反过来的话写网盘失败后本机拿着网盘里没有的新密钥, 刚设的口令输进去也对不上。
            file.write(go_json_indent(&remote)?).await?;
            tracing::info!(kept = can_open, "sign-in sync passphrase reset");
            let (params, key) = (params.clone(), key.clone());
            self.blocking(move |a| a.save_sign_in_sync_key(&params, &key))
                .await
        })
        .await
    }

    /// 在本机关闭附加登录同步 (删掉本机的密钥)。网盘里的数据与别的设备不受影响。在阻塞线程上调用。
    fn disable_sign_in_sync(&self) -> AppResult<()> {
        self.credentials
            .keychain()
            .delete_if_exists(SIGN_IN_SYNC_KEY_ENTRY)?;
        Ok(())
    }

    /// 立即与网盘里的 sign-ins.json 合并, 并在本机加上、移除或更新相应的附加登录。本机没开启时什么都不做。
    ///
    /// 远端较新的条目先在本机做完 (加上、移除、更新密码) 再记进本机的同步记录; 没做成的不记, 下一轮还会再做,
    /// 不会因为写网盘超时或程序退出而永远漏掉一个登录。
    pub(super) async fn sync_sign_ins(self: &Arc<Self>) -> AppResult<()> {
        let Some(plan) = retry_drive_sync(|| self.merge_sign_ins()).await? else {
            return Ok(());
        };
        let mut done = BTreeMap::new();
        for act in &plan.actions {
            if let Err(err) = self.apply_sign_in_sync(act).await {
                tracing::warn!(key = %act.key, %err, "apply synced sign-in");
                continue;
            }
            if let Some(v) = plan.changes.get(&act.key) {
                done.insert(act.key.clone(), v.clone());
            }
        }
        if done.is_empty() {
            return Ok(());
        }
        self.blocking(move |a| {
            a.store()?.write(|tx| {
                for (k, v) in &done {
                    let key = format!("{SYNCED_SIGN_IN_PREFIX}{k}");
                    // 合并之后本机可能刚有更新的操作 (添加、移除), 不能拿较旧的远端记录盖掉它。
                    let cur: Option<i64> = tx
                        .query_row(
                            "SELECT updated_at FROM app_settings WHERE key = ?",
                            [&key],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(StoreError::query)?;
                    if cur.is_some_and(|c| c > v.updated_at) {
                        continue;
                    }
                    put_timed_setting(tx, &key, v)?;
                }
                Ok(())
            })?;
            Ok(())
        })
        .await
    }

    async fn merge_sign_ins(self: &Arc<Self>) -> AppResult<Option<SignInSyncPlan>> {
        let _guard = self.hooks.drive.lock().await;
        let Some(rec) = self.blocking(|a| a.load_sign_in_sync_key()).await? else {
            return Ok(None);
        };
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(SIGN_IN_SYNC_FILE_NAME).await?;
            let remote = parse_sign_in_sync_file(data.as_deref())?;
            if let Some(enc) = &remote.encryption
                && !enc.same_key(&rec.params)
            {
                return Err(sync_stale());
            }
            if !self.drive_ready().await {
                return Ok(None);
            }
            let had_encryption = remote.encryption.is_some();
            let key = rec.key.clone();
            let plan = self
                .blocking(move |a| {
                    let store = a.store()?;
                    let cfg_file = a.config.load_file()?;
                    a.record_unsynced_sign_ins(&cfg_file)?;
                    let local = store.timed_settings_with_prefix(SYNCED_SIGN_IN_PREFIX)?;
                    let password = |k: &str| a.shareable_password(&cfg_file, k);
                    Ok(plan_sign_in_sync(&local, &remote.sign_ins, &key, &password))
                })
                .await?;
            if plan.write || !had_encryption || !file.exists() {
                let out = SignInSyncFile {
                    version: 1,
                    kind: SIGN_IN_SYNC_FILE_TYPE.to_owned(),
                    exported_at: now_iso(),
                    encryption: Some(rec.params.clone()),
                    sign_ins: plan.out.clone(),
                };
                file.write(go_json_indent(&out)?).await?;
            }
            Ok(Some(plan))
        })
        .await
    }

    /// 本机存的、可以传到网盘的某个附加登录的密码; 没有时为空。在阻塞线程上调用。
    fn shareable_password(&self, f: &File, key: &str) -> String {
        let Some(id) = find_sign_in_by_sync_key(f, key) else {
            return String::new();
        };
        if id == accountid::PRIMARY {
            return String::new();
        }
        // 服务器拒绝了的密码不往外传: 它会盖掉别的设备上能用的那个。
        let rejected = self
            .read_state()
            .sign_in(&id)
            .is_some_and(|si| !si.reason.is_empty());
        if rejected {
            return String::new();
        }
        let Some(cfg) = f.sign_in(&id) else {
            return String::new();
        };
        self.credentials
            .load_password(&cfg.session_endpoint, &cfg.username)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// 给还没有同步记录的附加登录 (开启同步之前加的) 补一条。时间记成最早:
    /// 网盘里已有同一个登录时以网盘的为准 (那边的密码可能更新), 本机的只在网盘里没有时传上去。
    fn record_unsynced_sign_ins(&self, f: &File) -> AppResult<()> {
        let store = self.store()?;
        for s in &f.sign_ins {
            if !s.config.configured() {
                continue;
            }
            let key = format!("{SYNCED_SIGN_IN_PREFIX}{}", sign_in_sync_key(&s.config));
            if !matches!(store.string_setting(&key), Err(StoreError::NotFound)) {
                continue;
            }
            let v = TimedSetting {
                value: SyncedSignIn::of(&s.config).encode(),
                updated_at: 1,
            };
            store.write(|tx| put_timed_setting(tx, &key, &v))?;
        }
        Ok(())
    }

    /// 添加或重新登录一个附加登录后刷新它的同步记录 (配置或密码可能变了), 并在后台同步。
    /// 由接会话的一方在 AddSignIn / 重新登录成功后调用 (Go 的 `recordSignIn`)。在阻塞线程上调用。
    pub(crate) fn record_sign_in(&self, id: &str) {
        if id == accountid::PRIMARY {
            return;
        }
        let Ok(f) = self.config.load_file() else {
            return;
        };
        if let Some(cfg) = f.sign_in(id)
            && cfg.configured()
        {
            self.put_synced_sign_in(&sign_in_sync_key(cfg), &SyncedSignIn::of(cfg).encode());
        }
    }

    /// 用户移除一个附加登录后留墓碑, 别的设备同步时也移除它 (Go 的 `recordSignInRemoved`)。
    /// `cfg` 是移除前的配置。在阻塞线程上调用。
    pub(crate) fn record_sign_in_removed(&self, cfg: &Config) {
        if !cfg.session_endpoint.is_empty() && !cfg.username.is_empty() {
            self.put_synced_sign_in(&sign_in_sync_key(cfg), "");
        }
    }

    /// 写一条本机的同步记录。修改时间至少比原来那条晚一秒: 时间按秒记,
    /// 刚从网盘合并来的记录可能与这次操作在同一秒, 同秒时比内容, 本机的操作就可能输给它覆盖的那一条。
    ///
    /// 本机没开启同步时记成最早 (时间 1), 也不触发同步: 这时的添加、移除只影响本机 (移除确认框也这么说),
    /// 以后开启同步, 网盘里已有的条目照样胜出, 不会拿关着同步时的墓碑去移除别的设备上的登录。
    fn put_synced_sign_in(&self, sync_key: &str, value: &str) {
        let Ok(store) = self.store() else {
            return;
        };
        let key = format!("{SYNCED_SIGN_IN_PREFIX}{sync_key}");
        let enabled = matches!(self.load_sign_in_sync_key(), Ok(Some(_)));
        let mut v = TimedSetting {
            value: value.to_owned(),
            updated_at: 1,
        };
        if enabled {
            v.updated_at = jiff::Timestamp::now().as_second();
            if let Ok(cur) = store.timed_settings(&[&key])
                && let Some(c) = cur.get(&key)
                && c.updated_at >= v.updated_at
            {
                v.updated_at = c.updated_at + 1;
            }
        }
        if let Err(err) = store.write(|tx| put_timed_setting(tx, &key, &v)) {
            tracing::warn!(%err, "record synced sign-in");
            return;
        }
        if enabled {
            self.hooks.drive.changed(DriveFile::SignIns);
        }
    }

    /// 按网盘里较新的条目在本机加上、移除或更新一个附加登录。主登录不受影响。
    async fn apply_sign_in_sync(self: &Arc<Self>, act: &SignInSyncAction) -> AppResult<()> {
        let f = self.blocking(|a| Ok(a.config.load_file()?)).await?;
        let found = find_sign_in_by_sync_key(&f, &act.key);
        if found.as_deref() == Some(accountid::PRIMARY) {
            return Ok(());
        }
        if act.removed {
            let Some(id) = found else {
                return Ok(());
            };
            tracing::info!(signin = %id, "removing sign-in removed on another device");
            let connector = self.hooks.drive.connector().ok_or_else(not_signed_in)?;
            let removed = connector.remove_sign_in(&id).await;
            let settled = self.blocking(|a| Ok(a.settle_signed_out_primary()?)).await;
            return removed.and(settled.map(|_| ()));
        }
        if let Some(id) = found {
            return self.update_synced_password(&id, &f, &act.password).await;
        }
        self.import_sign_in(act).await
    }

    /// 别的设备换了某个登录的密码后更新本机存的密码; 这个登录正因凭据被拒停着时用新密码重连。
    /// 本机退出了的登录不动: 退出是本机的选择。
    async fn update_synced_password(
        self: &Arc<Self>,
        id: &str,
        f: &File,
        password: &str,
    ) -> AppResult<()> {
        let Some(cfg) = f.sign_in(id).cloned() else {
            return Ok(());
        };
        if password.is_empty() || cfg.auth_method != AUTH_PASSWORD || cfg.signed_out {
            return Ok(());
        }
        let current = {
            let cfg = cfg.clone();
            self.blocking(move |a| {
                Ok(a.credentials
                    .load_password(&cfg.session_endpoint, &cfg.username)?)
            })
            .await?
        };
        if current.as_deref() == Some(password) {
            return Ok(());
        }
        let (connected, idle) = {
            let st = self.read_state();
            let Some(si) = st.sign_in(id) else {
                return Ok(());
            };
            let connected = si.session.is_some();
            let restoring = si.restoring.load(std::sync::atomic::Ordering::Acquire);
            (connected, !connected && !restoring)
        };
        let connector = self.hooks.drive.connector();
        // 本机的会话正连着 (本机的密码能用): 新密码先向服务器核实, 核实不过不换, 免得拿坏密码盖掉好密码。
        if connected {
            let connector = connector.clone().ok_or_else(not_signed_in)?;
            // 断网、超时、服务器出错: 这次没核实成, 不算做完, 下一轮再试。
            if !connector.verify_password(&cfg, password).await? {
                tracing::warn!(signin = %id, "synced password rejected, keeping the local one");
                return Ok(());
            }
        }
        {
            let password = password.to_owned();
            self.blocking(move |a| {
                Ok(a.credentials
                    .save_password(&cfg.session_endpoint, &cfg.username, &password)?)
            })
            .await?;
        }
        tracing::info!(signin = %id, "password updated from another device");
        if idle && let Some(connector) = connector {
            let app = Arc::clone(self);
            let id = id.to_owned();
            tokio::spawn(async move {
                if let Err(err) = connector.retry_sign_in(&id).await {
                    tracing::warn!(signin = %id, %err, "reconnect with synced password");
                }
                app.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
            });
        }
        Ok(())
    }

    /// 加上一个别的设备添加的登录。有密码就在后台连接 (同启动时恢复会话, 连不上会退避重试或提示重新登录);
    /// 浏览器授权的登录与没有密码的加成「已退出」, 在设置 → 账户里点登录。
    async fn import_sign_in(self: &Arc<Self>, act: &SignInSyncAction) -> AppResult<()> {
        let mut cfg = act.sign_in.config();
        cfg.signed_out = cfg.auth_method != AUTH_PASSWORD || act.password.is_empty();
        let (key, password) = (act.key.clone(), act.password.clone());
        let added = self
            .blocking(move |a| {
                let mut added = None;
                a.config.update_file(|f| {
                    if find_sign_in_by_sync_key(f, &key).is_some() {
                        return Ok::<(), ConfigError>(());
                    }
                    // 查重之后才写密码: 同一个身份刚被手动加上时, 不能拿同步来的密码盖掉用户输入的。
                    if !cfg.signed_out
                        && let Err(err) = a.credentials.save_password(
                            &cfg.session_endpoint,
                            &cfg.username,
                            &password,
                        )
                    {
                        tracing::warn!(%err, "save synced password");
                        cfg.signed_out = true;
                    }
                    added = Some((f.add_sign_in(cfg.clone()), cfg.clone()));
                    Ok(())
                })?;
                Ok(added)
            })
            .await?;
        let Some((id, cfg)) = added else {
            return Ok(());
        };
        self.write_state().extra.push(SignIn::new(&id, cfg.clone()));
        tracing::info!(signin = %id, connect = !cfg.signed_out, "sign-in added from another device");
        self.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
        if !cfg.signed_out {
            match self.hooks.drive.connector() {
                Some(connector) => {
                    let app = Arc::clone(self);
                    tokio::spawn(async move {
                        connector.restore_sign_in(&id).await;
                        app.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
                    });
                }
                None => {
                    tracing::warn!(signin = %id, "no session connector; synced sign-in stays offline")
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sync_key() -> SealKey {
        syncseal::new("correct horse").unwrap().1
    }

    fn gateway_sign_in() -> SyncedSignIn {
        SyncedSignIn {
            server: "gw.example.net".into(),
            auth_method: AUTH_PASSWORD.into(),
            session_endpoint: "https://gw.example.net/.well-known/jmap".into(),
            username: "user@example.net".into(),
            ..SyncedSignIn::default()
        }
    }

    const GATEWAY_KEY: &str = "https://gw.example.net/.well-known/jmap#@user@example.net";

    fn no_password(_: &str) -> String {
        String::new()
    }

    fn local(value: String, at: i64) -> HashMap<String, TimedSetting> {
        HashMap::from([(
            GATEWAY_KEY.to_owned(),
            TimedSetting {
                value,
                updated_at: at,
            },
        )])
    }

    fn remote(
        sign_in: Option<SyncedSignIn>,
        password: &str,
        at: i64,
    ) -> BTreeMap<String, SignInSyncEntry> {
        BTreeMap::from([(
            GATEWAY_KEY.to_owned(),
            SignInSyncEntry {
                sign_in,
                password: password.to_owned(),
                updated_at: iso_time(at),
            },
        )])
    }

    #[test]
    fn sign_in_sync_key_matches_account_looks() {
        let mut cfg = gateway_sign_in().config();
        cfg.session_endpoint = "https://GW.example.net/.well-known/jmap/".into();
        cfg.username = "User@Example.net".into();
        assert_eq!(sign_in_sync_key(&cfg), GATEWAY_KEY);
    }

    // 与 Go 的 json.Marshal 逐字节相同 (本机记录要与 Go 版写的比内容)。
    #[test]
    fn synced_sign_in_encodes_like_go() {
        let mut s = gateway_sign_in();
        assert_eq!(
            s.encode(),
            r#"{"server":"gw.example.net","authMethod":"password","sessionEndpoint":"https://gw.example.net/.well-known/jmap","username":"user@example.net"}"#
        );
        s.auth_method = AUTH_OAUTH.into();
        s.issuer = "https://idp.example.net".into();
        s.client_id = "c".into();
        s.scopes = vec!["openid".into()];
        assert_eq!(
            s.encode(),
            r#"{"server":"gw.example.net","authMethod":"oauth","sessionEndpoint":"https://gw.example.net/.well-known/jmap","username":"user@example.net","issuer":"https://idp.example.net","clientId":"c","scopes":["openid"]}"#
        );
        assert!(decode_synced_sign_in(&s.encode()).1);
        assert!(!decode_synced_sign_in("").1);
        assert!(!decode_synced_sign_in("{").1);
    }

    #[test]
    fn plan_imports_remote_sign_in_with_password() {
        let key = test_sync_key();
        let sealed = syncseal::seal(&key, GATEWAY_KEY, "app-pass").unwrap();
        let plan = plan_sign_in_sync(
            &HashMap::new(),
            &remote(Some(gateway_sign_in()), &sealed, 100),
            &key,
            &no_password,
        );
        assert_eq!(plan.actions.len(), 1);
        assert!(!plan.actions[0].removed);
        assert_eq!(plan.actions[0].password, "app-pass");
        assert!(!plan.write, "nothing new to upload");
        assert_eq!(plan.changes[GATEWAY_KEY].updated_at, 100);
    }

    #[test]
    fn plan_uploads_local_sign_in() {
        let key = test_sync_key();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 200),
            &BTreeMap::new(),
            &key,
            &|_| "app-pass".to_owned(),
        );
        assert!(plan.write && plan.actions.is_empty());
        let e = &plan.out[GATEWAY_KEY];
        assert_eq!(
            syncseal::open(&key, GATEWAY_KEY, &e.password).unwrap(),
            "app-pass"
        );
    }

    #[test]
    fn plan_tombstone_removes_older_local() {
        let key = test_sync_key();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 100),
            &remote(None, "", 200),
            &key,
            &no_password,
        );
        assert_eq!(plan.actions.len(), 1);
        assert!(plan.actions[0].removed);
        let e = &plan.out[GATEWAY_KEY];
        assert!(e.sign_in.is_none() && e.password.is_empty(), "{e:?}");
    }

    #[test]
    fn plan_newer_local_re_add_beats_tombstone() {
        let key = test_sync_key();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 300),
            &remote(None, "", 200),
            &key,
            &no_password,
        );
        assert!(plan.actions.is_empty() && plan.write);
        assert!(plan.out[GATEWAY_KEY].sign_in.is_some());
    }

    // 别的设备重新登录换了密码: 配置没变, 只有时间与密文变了, 本机也要拿到新密码。
    #[test]
    fn plan_password_change_only_is_applied() {
        let key = test_sync_key();
        let sealed = syncseal::seal(&key, GATEWAY_KEY, "new-pass").unwrap();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 100),
            &remote(Some(gateway_sign_in()), &sealed, 200),
            &key,
            &|_| "old-pass".to_owned(),
        );
        assert_eq!(plan.actions.len(), 1);
        assert_eq!(plan.actions[0].password, "new-pass");
        assert!(!plan.write, "remote already newest");
        assert_eq!(
            plan.out[GATEWAY_KEY].password, sealed,
            "remote password replaced by the older local one"
        );
    }

    #[test]
    fn plan_steady_state_is_quiet() {
        let key = test_sync_key();
        let sealed = syncseal::seal(&key, GATEWAY_KEY, "app-pass").unwrap();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 100),
            &remote(Some(gateway_sign_in()), &sealed, 100),
            &key,
            &|_| "app-pass".to_owned(),
        );
        assert!(!plan.write && plan.actions.is_empty() && plan.changes.is_empty());
    }

    #[test]
    fn plan_fills_missing_remote_password() {
        let key = test_sync_key();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 100),
            &remote(Some(gateway_sign_in()), "", 100),
            &key,
            &|_| "app-pass".to_owned(),
        );
        assert!(plan.write && !plan.out[GATEWAY_KEY].password.is_empty());
    }

    #[test]
    fn plan_oauth_carries_no_password() {
        let key = test_sync_key();
        let mut s = gateway_sign_in();
        s.auth_method = AUTH_OAUTH.into();
        s.issuer = "https://idp.example.net".into();
        s.client_id = "client".into();
        let plan = plan_sign_in_sync(&local(s.encode(), 100), &BTreeMap::new(), &key, &|_| {
            "should-not-upload".to_owned()
        });
        assert!(plan.out[GATEWAY_KEY].password.is_empty());
    }

    // 同一秒里两台设备写了不同内容: 两边按同一规则选出同一个。
    #[test]
    fn plan_equal_times_converge() {
        let key = test_sync_key();
        let a = gateway_sign_in();
        let mut b = gateway_sign_in();
        b.server = "other.example.net".into();
        let plan_a = plan_sign_in_sync(
            &local(a.encode(), 100),
            &remote(Some(b.clone()), "", 100),
            &key,
            &no_password,
        );
        let plan_b = plan_sign_in_sync(
            &local(b.encode(), 100),
            &remote(Some(a), "", 100),
            &key,
            &no_password,
        );
        assert_eq!(
            plan_a.out[GATEWAY_KEY].sign_in.as_ref().unwrap().server,
            plan_b.out[GATEWAY_KEY].sign_in.as_ref().unwrap().server,
            "devices disagree on the winner"
        );
    }

    // 能改网盘文件的人把服务器地址换成自己的, 想骗设备把密码发过去: 配置对不上同步键的条目不导入。
    #[test]
    fn plan_ignores_forged_endpoint() {
        let key = test_sync_key();
        let sealed = syncseal::seal(&key, GATEWAY_KEY, "app-pass").unwrap();
        let mut forged = gateway_sign_in();
        forged.session_endpoint = "https://evil.example.net/.well-known/jmap".into();
        let plan = plan_sign_in_sync(
            &HashMap::new(),
            &remote(Some(forged), &sealed, 100),
            &key,
            &no_password,
        );
        assert!(
            plan.actions.is_empty(),
            "forged entry imported: {:?}",
            plan.actions
        );
        assert!(!plan.out.contains_key(GATEWAY_KEY) && plan.write);
    }

    // 以后的版本加的登录方式: 读不懂不等于移除, 原样留在文件里。
    #[test]
    fn plan_keeps_unknown_entries() {
        let key = test_sync_key();
        let mut future = gateway_sign_in();
        future.auth_method = "passkey".into();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 50),
            &remote(Some(future), "", 100),
            &key,
            &no_password,
        );
        assert!(plan.actions.is_empty() && plan.changes.is_empty());
        assert_eq!(
            plan.out[GATEWAY_KEY]
                .sign_in
                .as_ref()
                .map(|s| s.auth_method.as_str()),
            Some("passkey")
        );
    }

    // 开启同步前就有的登录记成最早: 网盘里已有的 (可能是更新的密码) 胜出, 本机的旧密码不往外推。
    #[test]
    fn plan_preexisting_sign_in_defers_to_remote() {
        let key = test_sync_key();
        let sealed = syncseal::seal(&key, GATEWAY_KEY, "new-pass").unwrap();
        let plan = plan_sign_in_sync(
            &local(gateway_sign_in().encode(), 1),
            &remote(Some(gateway_sign_in()), &sealed, 100),
            &key,
            &|_| "old-pass".to_owned(),
        );
        assert!(!plan.write && plan.out[GATEWAY_KEY].password == sealed);
    }

    #[test]
    fn find_sign_in_by_sync_key_cases() {
        let f = File {
            config: Config {
                auth_method: AUTH_PASSWORD.into(),
                session_endpoint: "https://mail.example.net/.well-known/jmap".into(),
                username: "me@example.net".into(),
                ..Config::default()
            },
            sign_ins: vec![crate::config::SignIn {
                id: "s2".into(),
                config: gateway_sign_in().config(),
            }],
            ..File::default()
        };
        assert_eq!(
            find_sign_in_by_sync_key(&f, GATEWAY_KEY).as_deref(),
            Some("s2")
        );
        let primary = sign_in_sync_key(&f.config);
        assert_eq!(find_sign_in_by_sync_key(&f, &primary).as_deref(), Some(""));
        assert_eq!(find_sign_in_by_sync_key(&f, "x#@y"), None);
    }

    /// 只记下调用的会话能力。
    #[derive(Default)]
    struct FakeConnector {
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl FakeConnector {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
        fn record(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
    }

    #[async_trait]
    impl SignInConnector for FakeConnector {
        async fn remove_sign_in(&self, id: &str) -> AppResult<()> {
            self.record(format!("remove {id}"));
            Ok(())
        }
        async fn verify_password(&self, _: &Config, password: &str) -> AppResult<bool> {
            self.record(format!("verify {password}"));
            Ok(true)
        }
        async fn retry_sign_in(&self, id: &str) -> AppResult<()> {
            self.record(format!("retry {id}"));
            Ok(())
        }
        async fn restore_sign_in(&self, id: &str) {
            self.record(format!("restore {id}"));
        }
    }

    /// 测试结束时删掉写进测试密钥库的条目。
    struct Cleanup(crate::keychain::Keychain, Vec<String>);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            for user in &self.1 {
                let _ = self.0.delete_if_exists(user);
            }
        }
    }

    async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..100 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}");
    }

    // 两台设备: A 有附加登录并开启同步; B 只登录主账号, 输入同步口令后附加登录自动加上并去连接;
    // B 移除它, 墓碑写回网盘, A 随之移除 (Go `TestSignInSyncAcrossDevices`)。
    #[tokio::test(flavor = "multi_thread")]
    async fn sign_in_sync_across_devices() {
        use crate::app::drive_sync::tests::{device_with_keychain, drive_file, drive_server};
        if !crate::keychain::tests::system_keyring_available() {
            return;
        }
        // 两台设备各有自己的密钥库 (同一个服务名会让两边的同步口令密钥互相覆盖, 后台的合并读到对方的密钥),
        // 服务名带进程号: 同时跑的另一个测试进程用同名条目时不互相删掉。
        let service_a = crate::keychain::tests::process_service("signin-sync-a");
        let service_b = crate::keychain::tests::process_service("signin-sync-b");
        let srv = drive_server().await;
        let a = device_with_keychain(&srv, &service_a).await;
        let carol = Config {
            server_host: "two.test".into(),
            auth_method: AUTH_PASSWORD.into(),
            session_endpoint: format!("{}/two/jmap", srv.url()),
            username: "carol@two.test".into(),
            ..Config::default()
        };
        let entries = vec![
            SIGN_IN_SYNC_KEY_ENTRY.to_owned(),
            crate::config::password_key(&carol.session_endpoint, &carol.username),
        ];
        let _cleanup_a = Cleanup(a.app.credentials.keychain().clone(), entries.clone());
        let _cleanup_b = Cleanup(crate::keychain::Keychain::new(service_b.clone()), entries);
        a.app.call("DisableSignInSync", Vec::new()).await.unwrap();
        a.app
            .config
            .update_file(|f| {
                f.add_sign_in(carol.clone());
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        a.app
            .credentials
            .save_password(&carol.session_endpoint, &carol.username, "pw-carol")
            .unwrap();
        let ca = Arc::new(FakeConnector::default());
        a.app.hooks.drive.set_connector(ca.clone());

        // 网盘还没引导过: 显示「正在读取」, 不新建口令。
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap(),
            serde_json::json!({"state": "loading", "pending": []})
        );
        drive_file(&a, SIGN_IN_SYNC_FILE_NAME).await; // 让网盘缓存追上
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap(),
            serde_json::json!({"state": "off", "pending": []})
        );
        let err = a
            .app
            .call("EnableSignInSync", vec!["short".into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2186);
        a.app
            .call("EnableSignInSync", vec!["correct horse".into()])
            .await
            .unwrap();
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap(),
            serde_json::json!({"state": "on", "pending": []})
        );
        let raw = drive_file(&a, SIGN_IN_SYNC_FILE_NAME).await.unwrap();
        let file = parse_sign_in_sync_file(Some(raw.as_bytes())).unwrap();
        let key = sign_in_sync_key(&carol);
        assert!(file.encryption.is_some());
        assert!(!file.sign_ins[&key].password.is_empty(), "{raw}");
        assert!(!raw.contains("pw-carol"), "password must be encrypted");

        // 换一台设备: 新的数据目录与缓存库, 钥匙串里没有同步密钥, 也没有附加登录的密码。
        a.app.call("DisableSignInSync", Vec::new()).await.unwrap();
        a.app
            .credentials
            .delete_password(&carol.session_endpoint, &carol.username)
            .unwrap();
        let b = device_with_keychain(&srv, &service_b).await;
        let cb = Arc::new(FakeConnector::default());
        b.app.hooks.drive.set_connector(cb.clone());
        drive_file(&b, SIGN_IN_SYNC_FILE_NAME).await;
        assert_eq!(
            b.app.call("GetSignInSync", Vec::new()).await.unwrap(),
            serde_json::json!({"state": "locked", "pending": ["carol@two.test · two.test"]})
        );
        let err = b
            .app
            .call("EnableSignInSync", vec!["wrong horse!".into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2185);
        b.app
            .call("EnableSignInSync", vec!["correct horse".into()])
            .await
            .unwrap();
        let cfg_file = b.app.config.load_file().unwrap();
        assert_eq!(cfg_file.sign_ins.len(), 1);
        let s2 = cfg_file.sign_ins[0].id.clone();
        assert!(!cfg_file.sign_ins[0].config.signed_out);
        assert_eq!(
            b.app
                .credentials
                .load_password(&carol.session_endpoint, &carol.username)
                .unwrap()
                .as_deref(),
            Some("pw-carol")
        );
        assert!(b.app.read_state().sign_in(&s2).is_some());
        let restore = format!("restore {s2}");
        wait_for("synced sign-in connects", || cb.calls().contains(&restore)).await;

        // 再同步一次不会重复添加。
        b.app.call("SyncSignIns", Vec::new()).await.unwrap();
        assert_eq!(b.app.config.load_file().unwrap().sign_ins.len(), 1);
        assert_eq!(b.app.read_state().extra.len(), 1);

        // B 移除 (会话侧移除后记下墓碑), 墓碑写回网盘。
        tokio::time::sleep(Duration::from_millis(1100)).await;
        b.app
            .config
            .update_file(|f| {
                f.remove_sign_in(&s2);
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        b.app.write_state().extra.clear();
        b.app.record_sign_in_removed(&carol);
        b.app.call("SyncSignIns", Vec::new()).await.unwrap();
        let raw = drive_file(&b, SIGN_IN_SYNC_FILE_NAME).await.unwrap();
        let file = parse_sign_in_sync_file(Some(raw.as_bytes())).unwrap();
        let e = &file.sign_ins[&key];
        assert!(e.sign_in.is_none() && e.password.is_empty(), "{raw}");

        // A 再开启同步 (它的密钥库在上面关同步时清掉了): 网盘里的墓碑较新, A 也移除。
        a.app
            .call("EnableSignInSync", vec!["correct horse".into()])
            .await
            .unwrap();
        a.app.call("SyncSignIns", Vec::new()).await.unwrap();
        assert!(
            ca.calls().iter().any(|c| c.starts_with("remove ")),
            "{:?}",
            ca.calls()
        );

        // 口令在别的设备上重设过: 本机报「口令已更改」(2189), 状态 stale; 重设后用新口令。
        b.app
            .call("ResetSignInSync", vec!["battery staple".into()])
            .await
            .unwrap();
        let raw = drive_file(&b, SIGN_IN_SYNC_FILE_NAME).await.unwrap();
        let file = parse_sign_in_sync_file(Some(raw.as_bytes())).unwrap();
        // 用旧口令的密钥模拟另一台还没输入新口令的设备。
        let (old_params, old_key) = syncseal::new("correct horse").unwrap();
        a.app.save_sign_in_sync_key(&old_params, &old_key).unwrap();
        assert!(!file.encryption.unwrap().same_key(&old_params));
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap()["state"],
            "stale"
        );
        assert_eq!(
            a.app
                .call("SyncSignIns", Vec::new())
                .await
                .unwrap_err()
                .code,
            CODE_SYNC_STALE
        );
        // 网盘里的文件坏了: 状态 damaged, 只能重设。
        crate::app::drive_sync::tests::put_drive_file(&a, SIGN_IN_SYNC_FILE_NAME, "garbage").await;
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap()["state"],
            "damaged"
        );
        assert_eq!(
            a.app
                .call("SyncSignIns", Vec::new())
                .await
                .unwrap_err()
                .code,
            2168
        );
        a.app
            .call("ResetSignInSync", vec!["battery staple".into()])
            .await
            .unwrap();
        assert_eq!(
            a.app.call("GetSignInSync", Vec::new()).await.unwrap()["state"],
            "on"
        );
    }

    #[test]
    fn sign_in_sync_file_parses_and_rejects() {
        assert_eq!(
            parse_sign_in_sync_file(None).unwrap(),
            SignInSyncFile::default()
        );
        assert_eq!(parse_sign_in_sync_file(Some(b"{")).unwrap_err().code, 2168);
        assert_eq!(
            parse_sign_in_sync_file(Some(br#"{"type":"webmail-templates"}"#))
                .unwrap_err()
                .code,
            2168
        );
        let f = parse_sign_in_sync_file(Some(
            br#"{"version":1,"type":"czlmail-sign-ins","signIns":null}"#,
        ))
        .unwrap();
        assert!(f.sign_ins.is_empty() && f.encryption.is_none());
    }
}
