//! 个人网盘里的同步文件 (Go 的 `drive_sync.go`): 读写的公共部分、条件写与重试、后台触发。
//!
//! 跨设备同步的数据 (模板、AI 与 MCP 设置、账户设置、标签、筛选文件夹、签名库、附加登录) 按类别各一个 JSON 文件,
//! 存在主登录个人网盘的 `CZL Mail` 文件夹里 (服务端的文件存储, 同时可经 WebDAV 访问)。
//!
//! 每次同步: 网盘缓存先追上服务器, 记下版本号, 读缓存里的文件合并, 再带这个版本号条件写回
//! ([`crate::syncer::Syncer::set_files_if_in_state`])。两台设备同时写时后写的那台被拒 (2176), 由
//! [`retry_drive_sync`] 重读重合并, 不会盖掉先写的内容 (以前后写的直接覆盖, 别的设备刚重设的同步口令会被冲掉)。
//!
//! 合并结果与远端一致时不上传: 写网盘会触发网盘变化 → 各文件再合并一次, 无条件上传就会来回触发。
//! 文件的 JSON 与 Go 版逐字节相同 (两个版本的设备会同时在线互相同步): 两格缩进、对象的键按字典序、
//! `<` `>` `&` 转义成 `<` 等。

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{
    App, Args,
    args::reply,
    hooks::DriveFile,
    signin_sync::SignInConnector,
    state::{ROUTE_WAIT, not_signed_in},
};
use crate::{
    AppError, AppResult,
    shell::FileDialog,
    store::{FileNode, TimedSetting},
    syncer::Syncer,
};

/// 网盘里放同步文件的文件夹。
pub(super) const DRIVE_SYNC_FOLDER: &str = "CZL Mail";
/// 网盘在读写之间变了时整轮重来的次数上限。
const DRIVE_SYNC_ATTEMPTS: usize = 3;
/// 网盘在读与写之间被别处改过 (`syncer::SyncError::FilesChanged`)。
const CODE_FILES_CHANGED: u16 = 2176;
/// 服务器没有文件存储。
pub(super) const CODE_NO_DRIVE_SYNC: u16 = 2164;
/// 同步文件最多读这么多, 多出的截掉 (同 Go 的 `io.LimitReader`)。
const READ_LIMIT: usize = 8 << 20;
/// 一轮同步的上限 (Go 的 `context.WithTimeout(a.ctx, time.Minute)`)。
pub(super) const DRIVE_SYNC_TIMEOUT: Duration = Duration::from_secs(60);
/// 本机连续改动 (拖动排序、连着改几个标签) 合成一次后台合并。
const DEBOUNCE: Duration = Duration::from_millis(300);

/// 界面直接调的同步方法 (设置页的「立即同步」)。
pub(super) const ASYNC_METHODS: &[&str] = &[
    "SyncTemplates",
    "SyncAISettings",
    "SyncAccountSettings",
    "SyncMessageTags",
    "SyncSignatures",
    "SyncSmartFolders",
    "ImportTemplatesFile",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    _args: &Args,
) -> Option<AppResult<Value>> {
    let file = match method {
        "SyncTemplates" => DriveFile::Templates,
        "SyncAISettings" => DriveFile::AiSettings,
        "SyncAccountSettings" => DriveFile::AccountSettings,
        "SyncMessageTags" => DriveFile::MessageTags,
        "SyncSignatures" => DriveFile::Signatures,
        "SyncSmartFolders" => DriveFile::SmartFolders,
        "ImportTemplatesFile" => {
            return Some(app.import_templates_file().await.and_then(reply));
        }
        _ => return None,
    };
    Some(app.sync_drive_file(file).await.map(|()| Value::Null))
}

/// 服务器没有文件存储 (不公布 FileNode, 例如把 IMAP 转成 JMAP 的网关)。这时模板与同步的设置只留在本机;
/// 后台同步遇到它不记警告, 否则每次改设置都会重复同一条。
pub(super) fn no_drive_sync() -> AppError {
    AppError::new(
        CODE_NO_DRIVE_SYNC,
        "the server has no file storage; templates and synced settings stay on this device",
    )
}

/// 一轮同步超过了上限。Go 版这里是不带码的 `context deadline exceeded`, 新编 2196。
fn timed_out() -> AppError {
    AppError::new(2196, "drive sync timed out")
}

/// 同步文件编码失败 (结构体总能编码, 正常走不到)。Go 版直接返回编码错误不带码, 新编 2198。
fn encode_failed(err: &serde_json::Error) -> AppError {
    tracing::error!(%err, "encode drive sync file");
    AppError::new(2198, "encode sync file")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 网盘同步的进程内状态 (挂在 [`super::hooks::Hooks`] 上)。
pub(crate) struct DriveSync {
    app: Weak<App>,
    /// 串行化所有网盘同步 (Go 的 `driveSyncMu`): 各同步首次运行时都可能去建 CZL Mail 文件夹,
    /// 并发执行会建出两个同名文件夹。
    mu: tokio::sync::Mutex<()>,
    /// 已排上、还没开始的后台合并; 开始前又有改动的不再另排一次。
    pending: Mutex<HashSet<DriveFile>>,
    /// 排上或正在跑的后台合并数; 测试据此等后台合并做完, 不按时间猜。
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
    /// 附加登录同步要用的会话能力, 由接会话的一方挂上。
    connector: RwLock<Option<Arc<dyn SignInConnector>>>,
}

impl Default for DriveSync {
    fn default() -> Self {
        Self::new(Weak::new())
    }
}

impl DriveSync {
    pub(crate) fn new(app: Weak<App>) -> Self {
        Self {
            app,
            mu: tokio::sync::Mutex::new(()),
            pending: Mutex::new(HashSet::new()),
            in_flight: Arc::default(),
            connector: RwLock::new(None),
        }
    }

    /// 挂上附加登录同步要用的会话能力 (加上、移除、核实、重连登录)。
    pub(crate) fn set_connector(&self, connector: Arc<dyn SignInConnector>) {
        *self
            .connector
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(connector);
    }

    pub(super) fn connector(&self) -> Option<Arc<dyn SignInConnector>> {
        self.connector
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 拿网盘同步锁; 持锁期间读写网盘 (异步锁, 可以跨 await)。
    pub(super) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mu.lock().await
    }

    /// 本机改了某个同步文件里的数据: 稍后在后台合并一次, 失败只记日志 (Go 的 `sync*Soon`)。
    /// 可以在阻塞线程上调用; 没有异步运行时 (同步的单元测试) 时不做。
    pub(crate) fn changed(&self, file: DriveFile) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            tracing::debug!(?file, "drive sync skipped: no runtime");
            return;
        };
        let Some(app) = self.app.upgrade() else {
            return;
        };
        if !lock(&self.pending).insert(file) {
            return;
        }
        let in_flight = InFlight::start(&self.in_flight);
        rt.spawn(async move {
            let _in_flight = in_flight;
            tokio::time::sleep(DEBOUNCE).await;
            // 开始前取下标记: 合并进行中又有改动的, 再排一次。
            lock(&app.hooks.drive.pending).remove(&file);
            match app.sync_drive_file(file).await {
                Ok(()) => {}
                Err(err) if quiet(file, &err) => {
                    tracing::debug!(?file, %err, "drive sync skipped");
                }
                Err(err) => tracing::warn!(?file, %err, "drive sync"),
            }
        });
    }
}

/// 一次排上的后台合并, 做完 (含任务被中止) 时计数减一。
struct InFlight(Arc<std::sync::atomic::AtomicUsize>);

impl InFlight {
    fn start(count: &Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
impl DriveSync {
    /// 等排上的后台合并全部做完 (测试用; 慢机器上不按固定时间猜)。
    pub(crate) async fn settled(&self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.in_flight.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            assert!(
                Instant::now() < deadline,
                "background drive sync never finished"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// 后台同步里不值得记警告的失败: 没有网盘; 附加登录的口令在别的设备上改过 (等用户输入新口令)。
fn quiet(file: DriveFile, err: &AppError) -> bool {
    err.code == CODE_NO_DRIVE_SYNC
        || (file == DriveFile::SignIns && err.code == super::signin_sync::CODE_SYNC_STALE)
}

/// 运行一轮网盘同步 (读、合并、条件写), 写入因网盘变了被拒时整轮重来。
/// 每轮重新拿锁、重新读: 合并以对方刚写的内容为准再做一次。
pub(super) async fn retry_drive_sync<T, F, Fut>(mut once: F) -> AppResult<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    let mut last = None;
    for _ in 0..DRIVE_SYNC_ATTEMPTS {
        match once().await {
            Err(err) if err.code == CODE_FILES_CHANGED => last = Some(err),
            other => return other,
        }
    }
    Err(last.unwrap_or_else(|| AppError::new(CODE_FILES_CHANGED, "files changed")))
}

/// 给一轮同步加上时间上限。
pub(super) async fn with_timeout<T>(
    limit: Duration,
    work: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(timed_out()))
}

/// 一次同步读到的远端文件位置, 写回时复用。
pub(super) struct DriveSyncFile {
    syncer: Arc<Syncer>,
    account_id: String,
    name: String,
    /// 读到这份内容时网盘的版本号, 写回时作 ifInState。
    state: String,
    folder: Option<FileNode>,
    file: Option<FileNode>,
}

impl DriveSyncFile {
    /// 远端文件是否已存在。
    pub(super) fn exists(&self) -> bool {
        self.file.is_some()
    }

    /// 上传新内容, 文件或文件夹不存在时创建。每一步都带读到时的版本号: 网盘在这之间变了 (包括别的设备
    /// 先建出了同名文件夹或文件) 时报 2176, 由 [`retry_drive_sync`] 重来。
    pub(super) async fn write(&mut self, data: Vec<u8>) -> AppResult<()> {
        let up = self
            .syncer
            .upload_blob(&self.account_id, "application/json", data)
            .await?;
        if let Some(file) = &self.file {
            let mut update = BTreeMap::new();
            update.insert(
                file.id.clone(),
                object(json!({"blobId": up.blob_id, "type": "application/json"})),
            );
            let (_, state) = self
                .syncer
                .set_files_if_in_state(&self.account_id, &self.state, &Map::new(), &update)
                .await?;
            self.state = state;
            return Ok(());
        }
        let folder_id = match &self.folder {
            Some(folder) => folder.id.clone(),
            None => {
                let mut create = Map::new();
                create.insert(
                    "dir".into(),
                    json!({"parentId": null, "name": DRIVE_SYNC_FOLDER}),
                );
                let (created, state) = self
                    .syncer
                    .set_files_if_in_state(&self.account_id, &self.state, &create, &BTreeMap::new())
                    .await?;
                self.state = state;
                created.get("dir").cloned().unwrap_or_default()
            }
        };
        let mut create = Map::new();
        create.insert(
            "file".into(),
            json!({"parentId": folder_id, "name": self.name, "blobId": up.blob_id, "type": "application/json"}),
        );
        let (_, state) = self
            .syncer
            .set_files_if_in_state(&self.account_id, &self.state, &create, &BTreeMap::new())
            .await?;
        self.state = state;
        Ok(())
    }
}

fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

impl App {
    /// 按种类合并一个同步文件 (界面的 Sync* 方法与后台触发共用)。
    pub(super) async fn sync_drive_file(self: &Arc<Self>, file: DriveFile) -> AppResult<()> {
        match file {
            DriveFile::Templates => self.sync_templates().await,
            DriveFile::AiSettings => self.sync_ai_settings().await,
            DriveFile::AccountSettings => self.sync_account_settings().await,
            DriveFile::MessageTags => self.sync_message_tags().await,
            DriveFile::SignIns => self.sync_sign_ins().await,
            DriveFile::Signatures => self.sync_signatures().await,
            DriveFile::SmartFolders => self.sync_smart_folders().await,
        }
    }

    /// 网盘有变化 (含首次同步) 时由接会话的一方调用 (Go `OnPIMChanged` 里类型为 FileNode 或空的分支):
    /// 变的是主登录的个人网盘时, 在后台把所有同步文件各合并一次 (Go 的 `syncDriveSoon`)。
    pub(crate) fn on_drive_changed(&self, account_id: &str) {
        let Ok(store) = self.store() else {
            return;
        };
        if account_id.is_empty() || account_id != self.personal_account_id(&store) {
            return;
        }
        for file in DriveFile::ALL {
            self.hooks.drive.changed(file);
        }
    }

    /// 是否有任一登录连着; 会话正在恢复时最多等 [`ROUTE_WAIT`] (Go 的 `signedIn`)。
    async fn signed_in(&self) -> bool {
        let deadline = Instant::now() + ROUTE_WAIT;
        loop {
            let (connected, restoring) = {
                let st = self.read_state();
                let connected = st.sign_ins().any(|s| s.session.is_some());
                let restoring = st
                    .sign_ins()
                    .any(|s| s.restoring.load(std::sync::atomic::Ordering::Acquire));
                (connected, restoring)
            };
            if connected {
                return true;
            }
            if !restoring || Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// 主登录的个人账号 (网盘同步文件跟它走), 没有时为空。
    pub(super) async fn drive_account(self: &Arc<Self>) -> AppResult<String> {
        self.blocking(|a| {
            let store = a.store()?;
            Ok(a.personal_account_id(&store))
        })
        .await
    }

    /// 定位个人网盘里的 `CZL Mail/<name>`, 返回文件句柄与当前内容 (不存在时为 `None`)。
    pub(super) async fn open_drive_sync_file(
        self: &Arc<Self>,
        name: &str,
    ) -> AppResult<(DriveSyncFile, Option<Vec<u8>>)> {
        let account_id = self.drive_account().await?;
        if account_id.is_empty() {
            // 先报未登录: 会话还没建立时缓存里也可能还没有账号。
            if !self.signed_in().await {
                return Err(not_signed_in());
            }
            return Err(AppError::new(2160, "no personal account"));
        }
        let syncer = self.route(&account_id).await?.syncer()?;
        if !syncer.supports_files(&account_id) {
            return Err(no_drive_sync());
        }
        // 先让缓存追上服务器: 刚登录的设备缓存里还没有网盘的文件, 别的设备刚写的内容也要读到最新的。
        let state = syncer.catch_up_files(&account_id).await?;
        let (folder, file) = {
            let account_id = account_id.clone();
            let name = name.to_owned();
            self.blocking(move |a| {
                let store = a.store()?;
                let folder = store
                    .file_node_by_name(&account_id, "", DRIVE_SYNC_FOLDER)
                    .ok();
                let file = folder
                    .as_ref()
                    .and_then(|f| store.file_node_by_name(&account_id, &f.id, &name).ok());
                Ok((folder, file))
            })
            .await?
        };
        let blob_id = file.as_ref().map(|f| f.blob_id.clone()).unwrap_or_default();
        let handle = DriveSyncFile {
            syncer: Arc::clone(&syncer),
            account_id: account_id.clone(),
            name: name.to_owned(),
            state,
            folder,
            file,
        };
        if blob_id.is_empty() {
            return Ok((handle, None));
        }
        let mut download = syncer.download_blob(&account_id, &blob_id).await?;
        let mut data = Vec::new();
        while data.len() < READ_LIMIT {
            let chunk = download.chunk().await.map_err(|source| {
                AppError::from(crate::syncer::SyncError::Blob {
                    what: "download blob",
                    source,
                })
            })?;
            let Some(chunk) = chunk else { break };
            data.extend_from_slice(&chunk);
        }
        data.truncate(READ_LIMIT);
        Ok((handle, Some(data)))
    }

    /// 从本地 JSON 文件 (本程序或 Bulwark 的模板导出) 导入模板, 返回导入条数。
    async fn import_templates_file(self: &Arc<Self>) -> AppResult<i64> {
        self.store()?;
        let dialog = FileDialog {
            title: self.t("导入邮件模板", &[]),
            filters: vec![crate::shell::FileFilter {
                name: self.t("模板文件 (*.json)", &[]),
                pattern: "*.json".to_owned(),
            }],
            ..FileDialog::default()
        };
        let Some(path) = self.pick_file(dialog).await? else {
            return Ok(0);
        };
        let data = tokio::fs::read(&path).await.map_err(|err| {
            tracing::warn!(%err, path = %path.display(), "read template file");
            AppError::new(2197, "read template file")
        })?;
        let count = self.blocking(move |a| a.import_templates(&data)).await?;
        self.hooks.drive.changed(DriveFile::Templates);
        Ok(count)
    }

    /// 选一个文件; 没有宿主 (移动端、测试) 或对话框打不开时报 2993。
    async fn pick_file(&self, dialog: FileDialog) -> AppResult<Option<PathBuf>> {
        Ok(self.open_file_dialog(dialog).await?)
    }
}

/// 与 Go `json.MarshalIndent(v, "", "  ")` 逐字节相同: 两格缩进, 字符串里的 `<` `>` `&` 与 U+2028 / U+2029 转义。
pub(super) fn go_json_indent<T: Serialize + ?Sized>(value: &T) -> AppResult<Vec<u8>> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"  ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value.serialize(&mut ser).map_err(|e| encode_failed(&e))?;
    let raw = String::from_utf8(buf).unwrap_or_default();
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    Ok(out.into_bytes())
}

/// RFC 3339 时间 (可带小数秒与时区) 转 Unix 秒; 空串或解不开为 0。
pub(super) fn parse_iso(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    s.parse::<jiff::Timestamp>().map_or(0, |t| t.as_second())
}

/// Unix 秒转 UTC 的 RFC 3339 (不带小数秒), 同 Go 的 `time.Unix(s, 0).UTC().Format(time.RFC3339)`。
pub(super) fn iso_time(unix: i64) -> String {
    jiff::Timestamp::from_second(unix)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

/// 现在的 UTC 时间 (同步文件的 exportedAt)。
pub(super) fn now_iso() -> String {
    iso_time(jiff::Timestamp::now().as_second())
}

/// 逐项合并的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct TimedMerge {
    /// 合并后应写进同步文件的全部条目 (按键排序)。
    pub(super) merged: BTreeMap<String, TimedSetting>,
    /// 需要写回本地的条目。
    pub(super) changes: BTreeMap<String, TimedSetting>,
    /// 远端是否需要更新。
    pub(super) remote_changed: bool,
}

/// 逐项合并本地与远端 (Go 的 `mergeTimed`)。
/// 只在一边存在的项取那一边; 两边都有时取修改时间较新的, 相同时不动。
/// `known` 为 `None` 时所有键都认; 不认识的键只保留远端的值, 不写回本地。
pub(super) fn merge_timed(
    local: &HashMap<String, TimedSetting>,
    remote: &HashMap<String, TimedSetting>,
    known: Option<&dyn Fn(&str) -> bool>,
) -> TimedMerge {
    let known = |k: &str| known.is_none_or(|f| f(k));
    let mut out = TimedMerge::default();
    for (k, r) in remote {
        out.merged.insert(k.clone(), r.clone());
        let l = local.get(k);
        if !known(k) {
            continue;
        }
        match l {
            None => {
                out.changes.insert(k.clone(), r.clone());
            }
            Some(l) if r.updated_at > l.updated_at => {
                if r.value != l.value {
                    out.changes.insert(k.clone(), r.clone());
                }
            }
            Some(l) if l.updated_at > r.updated_at => {
                out.merged.insert(k.clone(), l.clone());
                if l.value != r.value {
                    out.remote_changed = true;
                }
            }
            Some(_) => {}
        }
    }
    for (k, l) in local {
        if !remote.contains_key(k) {
            out.merged.insert(k.clone(), l.clone());
            out.remote_changed = true;
        }
    }
    out
}

#[cfg(test)]
pub(super) mod tests {

    use super::*;
    use crate::{
        app::testing::TestApp,
        jmap::Client,
        jmaptest::{self, BasicAuth, Server},
    };

    pub(crate) fn ts(value: &str, at: i64) -> TimedSetting {
        TimedSetting {
            value: value.to_owned(),
            updated_at: at,
        }
    }

    pub(crate) const USER: &str = "alice@one.test";
    const PASSWORD: &str = "pw-alice";

    /// 一台假服务器: 一个用户, 个人账号 `a` 带文件存储。
    pub(crate) async fn drive_server() -> Server {
        let srv = Server::new().await.unwrap();
        let user = srv.add_user(USER, PASSWORD);
        let acc = srv.add_account("a", USER, &[jmaptest::MAIL, jmaptest::FILE_NODE]);
        user.grant(&acc, true);
        srv
    }

    /// 一台设备: 自己的数据目录与缓存库, 主登录连着 `srv` (配置也写进 config.json)。
    pub(crate) async fn device(srv: &Server) -> TestApp {
        device_in(srv, TestApp::new()).await
    }

    /// 同 [`device`], 用自己的测试密钥库服务名: 同步密钥这类固定条目名不与别的测试 (如 purge) 抢。
    pub(crate) async fn device_with_keychain(srv: &Server, service: &str) -> TestApp {
        assert!(service.starts_with("czlmail-rust-test"));
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(crate::app::testing::Recorder::default());
        let app = App::new(crate::app::AppOptions {
            data_dir: dir.path().to_path_buf(),
            version: "v2026.12.0".to_owned(),
            events: events.clone(),
            keychain: crate::keychain::Keychain::new(service),
            locales: Arc::new(crate::app::hooks::SourceLocale),
        });
        app.startup();
        device_in(srv, TestApp { app, events, dir }).await
    }

    async fn device_in(srv: &Server, t: TestApp) -> TestApp {
        t.set_sign_ins(&srv.session_url(), USER, &[]);
        let cfg = crate::config::Config {
            server_host: "one.test".into(),
            auth_method: crate::config::AUTH_PASSWORD.into(),
            session_endpoint: srv.session_url(),
            username: USER.into(),
            ..crate::config::Config::default()
        };
        t.app.write_state().primary.cfg = cfg.clone();
        t.app
            .config
            .update_file(|f| {
                f.config = cfg;
                Ok::<(), crate::config::ConfigError>(())
            })
            .unwrap();
        t.accounts(&[("a", true, true)]);
        let client = Client::connect(&srv.session_url(), Arc::new(BasicAuth::new(USER, PASSWORD)))
            .await
            .unwrap();
        let syncer = Arc::new(Syncer::new(client, t.store()));
        t.app
            .attach_session(
                "",
                Arc::new(crate::app::signin_connect::LiveSession::new(syncer)),
            )
            .unwrap();
        t
    }

    /// 网盘里同步文件的原文。
    pub(crate) async fn drive_file(t: &TestApp, name: &str) -> Option<String> {
        let _guard = t.app.hooks.drive.lock().await;
        let (_, data) = t.app.open_drive_sync_file(name).await.unwrap();
        data.map(|d| String::from_utf8(d).unwrap())
    }

    /// 直接往网盘里写一个同步文件 (模拟别的设备或被改坏的文件)。
    pub(crate) async fn put_drive_file(t: &TestApp, name: &str, body: &str) {
        let _guard = t.app.hooks.drive.lock().await;
        let (mut file, _) = t.app.open_drive_sync_file(name).await.unwrap();
        file.write(body.as_bytes().to_vec()).await.unwrap();
    }

    /// 两台设备几乎同时写同一个同步文件: 读到之后网盘被别人写过, 这次写入被拒 (由 retry_drive_sync 重读重合并),
    /// 不覆盖对方。文件还不存在时两边都要新建, 后建的那个也被拒, 不会出现两个同名文件 (Go `TestDriveSyncFileWriteIsConditional`)。
    #[tokio::test(flavor = "multi_thread")]
    async fn drive_sync_file_write_is_conditional() {
        let srv = drive_server().await;
        let t = device(&srv).await;
        const NAME: &str = "conflict-test.json";
        let guard = t.app.hooks.drive.lock().await;
        let open = || async { t.app.open_drive_sync_file(NAME).await.unwrap().0 };

        // 都还没有文件: 先写的建出文件夹与文件, 后写的被拒。
        let (mut first, mut second) = (open().await, open().await);
        first.write(br#"{"from":"first"}"#.to_vec()).await.unwrap();
        let err = second
            .write(br#"{"from":"second"}"#.to_vec())
            .await
            .unwrap_err();
        assert_eq!(err.code, CODE_FILES_CHANGED, "second create");

        // 已有文件: 读到之后被别人更新过, 这次更新被拒; 重读后能写。
        let (mut stale, mut fresh) = (open().await, open().await);
        assert!(stale.exists());
        fresh.write(br#"{"from":"fresh"}"#.to_vec()).await.unwrap();
        let err = stale
            .write(br#"{"from":"stale"}"#.to_vec())
            .await
            .unwrap_err();
        assert_eq!(err.code, CODE_FILES_CHANGED, "stale update");
        drop(guard);
        assert_eq!(
            drive_file(&t, NAME).await.as_deref(),
            Some(r#"{"from":"fresh"}"#),
            "the stale write must not land"
        );
        let folders = t
            .store()
            .file_node_by_name("a", "", DRIVE_SYNC_FOLDER)
            .unwrap();
        assert!(folders.is_directory);
    }

    // 没有会话时报未登录; 服务器没有文件存储时报 2164 (后台同步只记调试日志)。
    #[tokio::test(flavor = "multi_thread")]
    async fn no_session_or_no_drive() {
        let t = TestApp::new();
        let err = t.app.call("SyncMessageTags", Vec::new()).await.unwrap_err();
        assert_eq!(err.code, 2002);

        let srv = Server::new().await.unwrap();
        let user = srv.add_user(USER, PASSWORD);
        let acc = srv.add_account("a", USER, &[jmaptest::MAIL]);
        user.grant(&acc, true);
        let t = device(&srv).await;
        let err = t.app.call("SyncTemplates", Vec::new()).await.unwrap_err();
        assert_eq!(err.code, CODE_NO_DRIVE_SYNC);
        assert!(quiet(DriveFile::Templates, &err));
        // 测试里没有挂宿主, 文件对话框打不开。
        let err = t
            .app
            .call("ImportTemplatesFile", Vec::new())
            .await
            .unwrap_err();
        assert_eq!(err.code, 2993);
    }

    // 合并逐条按修改时间, 墓碑与普通值一样参与比较 (Go `TestMergeTimedAccountLooks`)。
    #[test]
    fn merge_timed_account_looks() {
        let local = HashMap::from([
            ("e#a".to_owned(), ts(r#"{"name":"A"}"#, 200)),
            ("e#b".to_owned(), ts("", 300)),
        ]);
        let remote = HashMap::from([
            ("e#a".to_owned(), ts(r#"{"name":"A old"}"#, 100)),
            ("e#b".to_owned(), ts(r#"{"color":"red"}"#, 100)),
            ("e#c".to_owned(), ts(r#"{"color":"gray"}"#, 50)),
        ]);
        let m = merge_timed(&local, &remote, None);
        assert!(m.remote_changed, "local edits must be pushed");
        assert_eq!(
            m.changes,
            BTreeMap::from([("e#c".to_owned(), remote["e#c"].clone())])
        );
        assert_eq!(m.merged["e#a"].value, r#"{"name":"A"}"#);
        assert_eq!(m.merged["e#b"].value, "");
        assert_eq!(m.merged["e#c"].value, r#"{"color":"gray"}"#);
    }

    // retry_drive_sync 只重试网盘变了这一种失败, 最多三次。
    #[tokio::test]
    async fn retry_only_on_files_changed() {
        let mut calls = 0;
        let r: AppResult<()> = retry_drive_sync(|| {
            calls += 1;
            let n = calls;
            async move {
                if n < 2 {
                    Err(AppError::new(CODE_FILES_CHANGED, "files changed"))
                } else {
                    Ok(())
                }
            }
        })
        .await;
        assert!(r.is_ok());
        assert_eq!(calls, 2);

        let mut calls = 0;
        let r: AppResult<()> = retry_drive_sync(|| {
            calls += 1;
            async { Err(no_drive_sync()) }
        })
        .await;
        assert_eq!((r.unwrap_err().code, calls), (CODE_NO_DRIVE_SYNC, 1));

        let mut calls = 0;
        let r: AppResult<()> = retry_drive_sync(|| {
            calls += 1;
            async { Err(AppError::new(CODE_FILES_CHANGED, "files changed")) }
        })
        .await;
        assert_eq!((r.unwrap_err().code, calls), (CODE_FILES_CHANGED, 3));
    }

    // 输出与 Go 的 MarshalIndent 相同: 两格缩进、键排序、HTML 字符转义、空对象 {}。
    #[test]
    fn json_indent_matches_go() {
        #[derive(Serialize)]
        struct F {
            version: i64,
            #[serde(rename = "type")]
            kind: &'static str,
            tags: BTreeMap<String, String>,
            empty: BTreeMap<String, String>,
        }
        let got = go_json_indent(&F {
            version: 1,
            kind: "t",
            tags: BTreeMap::from([
                ("b".to_owned(), "<a&b>".to_owned()),
                ("a".to_owned(), "x".to_owned()),
            ]),
            empty: BTreeMap::new(),
        })
        .unwrap();
        let want = "{\n  \"version\": 1,\n  \"type\": \"t\",\n  \"tags\": {\n    \"a\": \"x\",\n    \"b\": \"\\u003ca\\u0026b\\u003e\"\n  },\n  \"empty\": {}\n}";
        assert_eq!(String::from_utf8(got).unwrap(), want);
    }

    #[test]
    fn iso_round_trip() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            parse_iso("2026-09-17T08:00:00.5+08:00"),
            parse_iso("2026-09-17T00:00:00Z")
        );
        assert_eq!(parse_iso(""), 0);
        assert_eq!(parse_iso("yesterday"), 0);
        assert_eq!(
            iso_time(parse_iso("2026-09-17T00:00:00Z")),
            "2026-09-17T00:00:00Z"
        );
    }
}
