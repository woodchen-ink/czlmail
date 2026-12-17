//! 把服务端的 JMAP 状态增量拉进本地缓存 (`store`)。
//!
//! 全部增量由一条 EventSource 长连接驱动: 服务端推 StateChange, 其中带着每个账号
//! 每类对象的最新 state token; 与本地记录的 token 不一致的类型才会触发一次拉取。
//! 不做定时轮询 —— 轮询既拖慢新邮件到达, 又在无变化时空转。
//!
//! 对应 Go 版 `internal/syncer`。取消的写法与 Go 不同: Go 用 context, 这里丢弃 future 即取消
//! (在途的请求随之断开); 不能中途放弃的清理 (签名发送的临时草稿) 由守卫在丢弃时另起任务完成。

mod actions;
mod attachment_names;
mod blob;
mod body;
mod compose;
mod correspondence;
mod drive_files;
mod error;
mod filenode_schema;
mod header_info;
#[cfg(test)]
mod integration;
mod lifetime;
mod mail;
mod mailbox_bulk;
mod notes;
mod page;
mod pim;
mod pim_write;
mod push;
mod push_subscription;
mod raw;
mod reconcile;
mod round;
mod search;
mod session_refresh;
#[cfg(test)]
mod testing;
mod wire;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::Transaction;
use tokio::sync::{Notify, RwLock};

use crate::accountid;
use crate::jmap::{Account, Client, Request, Response, Session};
use crate::store::{self, Email, Store, StoreResult};
use crate::upstream;

pub use compose::{Attachment, Draft, SavedDraft, ScheduledSend, Signer};
pub use error::{
    CODE_METHOD, CODE_PUSH, CODE_REQUEST, CODE_SESSION, CODE_STOPPED, CODE_UNHANDLED, SyncError,
    SyncResult,
};
pub use header_info::{AuthResult, HeaderInfo, parse_header_info};
pub use page::PullProgress;
pub use pim::{contact_row_from, event_row_from, file_node_from};
pub use push_subscription::{EmailPushConfig, PushSubscription};
pub use raw::MessageRef;
pub use round::RoundStatus;
pub use search::EmailFilter;
pub use session_refresh::AccountDiff;
pub use wire::Header;

pub use body::parse_unsubscribe;

/// 服务端未公布 Core 限制时的保守取值。RFC 8620 不保证这些字段一定存在,
/// 取值偏小只影响批次数量, 取值偏大会直接被服务端拒绝整个请求。
const DEFAULT_MAX_OBJECTS_IN_GET: usize = 100;
const DEFAULT_MAX_CALLS_IN_REQUEST: usize = 8;

/// 首次同步时预取的邮件条数。
///
/// 邮件账号的历史可以有几十万封, 首次全量拉取既慢又没必要 —— 用户打开客户端先看到的
/// 永远是最近的邮件。这里只预取一个窗口, 随后的 state token 仍然是完整的, 增量同步
/// 照常工作; 更早的邮件在用户向下滚动时按需分页拉取。
const BOOTSTRAP_WINDOW: u64 = 500;

/// 同步器向上层报告的事件。回调在同步任务上、锁外执行, 实现方不应阻塞。
pub trait SyncEvents: Send + Sync {
    /// 同步到新邮件, 供上层弹系统通知。只在真正新建的邮件上触发, 标记已读之类的更新不会触发。
    fn new_mail(&self, _account_id: &str, _emails: &[Email]) {}

    /// 某账号的一轮同步成功落库后回调, 不论是否有新邮件。
    ///
    /// 与 `new_mail` 分开且必须有: 首次引导、邮箱树变化、标记已读都不产生"新邮件",
    /// 只挂 `new_mail` 的话界面在首次登录后永远等不到刷新信号, 表现为一片空白。
    fn changed(&self, _account_id: &str) {}

    /// 日历、通讯录、文件某一类型同步落库后回调, `type_name` 为 JMAP 类型名, 空串表示全部类型。
    /// 与 `changed` 分开: 日历变了不该让邮件列表重载。
    fn pim_changed(&self, _account_id: &str, _type_name: &str) {}

    /// 一轮全账号同步开始、每完成一个账号的邮件、结束时回调。
    fn round(&self, _status: &RoundStatus) {}

    /// 重读会话发现账号增减或改名时回调 (见 `session_refresh`), 在同步新账号之前执行,
    /// 上层据此更新缓存里的账号表并通知界面; 失去访问的账号缓存此时已删掉。
    fn accounts_changed(&self, _diff: &AccountDiff) {}
}

/// 不关心任何事件。
struct NoEvents;

impl SyncEvents for NoEvents {}

/// 针对单个 JMAP 会话 (一组凭据) 工作。该会话下的多个账号 (个人账号与共享账号) 共用同一个同步器。
pub struct Syncer {
    client: Client,
    /// 这个会话在本机账号 id 里的前缀, 主登录为空 (见 [`Syncer::with_sign_in`])。
    prefix: String,
    store: Arc<Store>,
    events: Arc<dyn SyncEvents>,

    max_objects_in_get: usize,
    max_calls_in_request: usize,

    /// 与同步锁分开: 界面随时来读, 不该等一次网络请求。
    round: Mutex<RoundStatus>,

    /// 待处理的重读会话请求; `notify_one` 在没人等时只存一个许可, 多次请求自然合并。
    session_refresh: Notify,
    /// 串行化重读会话与账号清理, 里面是缓存里有、会话里连续缺失的账号及缺失次数。
    /// 与 `mu` 同时持有时先它后 `mu`。
    session_mu: tokio::sync::Mutex<HashMap<String, u32>>,
    /// API 响应里报过、与当前会话不同的 sessionState, 同一个值只请求一次重读。
    stale_session_state: Mutex<String>,

    /// 串行化同一账号上的同步, 避免推送密集时同一类型被并发拉取,
    /// 造成两条任务拿着同一个旧 state token 各拉一遍。
    mu: tokio::sync::Mutex<()>,
    /// 探测过、确实按 ifInState 拒绝过时写入的账号。
    file_cas: Mutex<HashSet<String>>,
    /// 确定不支持 ifInState 的账号 (探测时服务器照常执行了写入), 不再探测。
    file_no_cas: Mutex<HashSet<String>>,
    /// 各账号服务器的 FileNode 属性写法 (账号 → 是否新写法), 见 `filenode_schema`。
    file_schema: Mutex<HashMap<String, bool>>,

    /// 管同步器的寿命, 见 `lifetime`。
    stopped: AtomicBool,
    writes: RwLock<()>,
}

/// 持锁的一方 panic 后数据本身仍然可用 (这些锁只保护简单的表), 照常取用。
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Syncer {
    /// 构造同步器。批量上限取自客户端当前的会话 (客户端连上时已取得)。
    pub fn new(client: Client, store: Arc<Store>) -> Self {
        let core = client.session().core().clone();
        // 超出上限的请求会被整个拒绝, 因此这些值必须在构造批次前就位, 不能等到第一次 413 再退让。
        let max_objects_in_get = positive(core.max_objects_in_get, DEFAULT_MAX_OBJECTS_IN_GET);
        let max_calls_in_request =
            positive(core.max_calls_in_request, DEFAULT_MAX_CALLS_IN_REQUEST);
        tracing::debug!(max_objects_in_get, max_calls_in_request, "core limits");
        Self {
            client,
            prefix: String::new(),
            store,
            events: Arc::new(NoEvents),
            max_objects_in_get,
            max_calls_in_request,
            round: Mutex::new(RoundStatus::default()),
            session_refresh: Notify::new(),
            session_mu: tokio::sync::Mutex::new(HashMap::new()),
            stale_session_state: Mutex::new(String::new()),
            mu: tokio::sync::Mutex::new(()),
            file_cas: Mutex::new(HashSet::new()),
            file_no_cas: Mutex::new(HashSet::new()),
            file_schema: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
            writes: RwLock::new(()),
        }
    }

    /// 设定这个会话在本机账号 id 里的前缀 (见 `accountid`)。主登录不用调用: 前缀为空,
    /// 本机账号 id 与服务器一致。
    ///
    /// 同步器对外收发的一律是本机账号 id (缓存库里的行按它存), 只在拼 JMAP 请求、读会话时换成服务器的账号 id。
    pub fn with_sign_in(mut self, prefix: &str) -> Self {
        prefix.clone_into(&mut self.prefix);
        self
    }

    /// 接收同步事件的一方。
    pub fn with_events(mut self, events: Arc<dyn SyncEvents>) -> Self {
        self.events = events;
        self
    }

    /// 当前会话, 供直接拼 JMAP 请求的调用方读。会话在运行中可能被替换, 不要长期持有。
    pub fn session(&self) -> Arc<Session> {
        self.client.session()
    }

    /// 底层客户端, 供直接拼 JMAP 请求的调用方用 (响应里的 sessionState 经 [`Syncer::note_session_state`] 报告)。
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// 会话里的某个账号 (本机账号 id); 会话里没有它时为 None。
    fn account(&self, account_id: &str) -> Option<Account> {
        self.session().account(&self.server(account_id)).cloned()
    }

    /// 列出会话下全部账号的本机账号 id。
    pub fn accounts(&self) -> Vec<String> {
        self.session()
            .accounts
            .keys()
            .map(|id| self.local(id))
            .collect()
    }

    /// 把一个账号的全部已支持类型拉到最新。
    pub async fn sync_account(&self, account_id: &str) -> SyncResult<()> {
        self.sync_account_then(account_id, || {}).await
    }

    /// 先同步邮件再同步日历/通讯录/文件。`after_mail` 在邮件落库并通知界面之后、PIM 开始之前调用。
    ///
    /// 邮件一落库就通知, 不等 PIM: 首次登录时 PIM 是全量引导, 等它做完再通知的话,
    /// 邮件早就在库里了界面却还是空的。
    async fn sync_account_then(
        &self,
        account_id: &str,
        after_mail: impl FnOnce(),
    ) -> SyncResult<()> {
        // 邮箱必须先于邮件同步: 邮件携带的 mailboxIds 指向邮箱, 反过来会让界面在
        // 邮件已入库而邮箱树尚未建立的窗口期里显示出无归属的邮件。
        self.sync_mail(account_id).await?;
        after_mail();

        // 日历、通讯录、文件放在邮件之后且不影响返回值: 邮件是主业务,
        // 某个共享账号没有日历权限不该让整个账号显示同步失败。
        {
            let _guard = self.mu.lock().await;
            self.sync_pim(account_id).await;
        }

        // 回调放在锁外: 回调方可能反过来调用本同步器, 持锁回调会死锁。
        self.notify_pim(account_id, "");
        Ok(())
    }

    fn is_personal(&self, account_id: &str) -> bool {
        self.account(account_id).is_some_and(|a| a.is_personal)
    }

    /// 只把一个账号的邮箱与邮件拉到最新, 不碰日历/通讯录/文件。
    ///
    /// 写操作之后用它而不是 [`Syncer::sync_account`]: 后者顺带同步 PIM, 每次删除、移动都要多等几个来回。
    pub async fn sync_mail(&self, account_id: &str) -> SyncResult<()> {
        {
            let _guard = self.mu.lock().await;
            self.sync_mailboxes(account_id).await?;
            self.sync_emails(account_id).await?;
        }
        self.notify_changed(account_id);
        Ok(())
    }

    /// 通知 PIM 变化, `type_name` 为空表示全部类型。
    fn notify_pim(&self, account_id: &str, type_name: &str) {
        self.events.pim_changed(account_id, type_name);
    }

    fn notify_changed(&self, account_id: &str) {
        self.events.changed(account_id);
    }

    /// 收到推送后按类型比对本地 state, 只拉真正落后的部分。
    async fn apply_state_change(&self, change: &crate::jmap::StateChange) {
        for (server_id, type_states) in &change.changed {
            // 会话里没有的账号多半是刚共享过来的: 重读会话后由 refresh_session 引导它, 这里先跳过。
            if !self.knows_account(server_id) {
                self.request_session_refresh();
                continue;
            }
            let account_id = self.local(server_id);
            for (type_name, remote_state) in type_states {
                let Some(dt) = data_type_from_name(type_name) else {
                    continue;
                };
                if !handles(dt) {
                    continue;
                }
                let local_state = match self.local_state(&account_id, dt).await {
                    Ok(state) => state,
                    Err(err) => {
                        tracing::error!(account = %server_id, r#type = %type_name, error = %err, "read local state");
                        continue;
                    }
                };
                if &local_state == remote_state {
                    continue;
                }
                if let Err(err) = self.sync_type(&account_id, dt).await {
                    self.log_sync_error("sync type", &account_id, &err);
                }
            }
        }
    }

    async fn sync_type(&self, account_id: &str, dt: store::DataType) -> SyncResult<()> {
        {
            let _guard = self.mu.lock().await;
            match dt {
                store::DataType::Mailbox => self.sync_mailboxes(account_id).await?,
                store::DataType::Email => self.sync_emails(account_id).await?,
                other => {
                    if let Some(kind) = pim::kind_for(other) {
                        self.sync_pim_kind(account_id, kind).await?;
                    }
                }
            }
        }
        match pim::kind_for(dt) {
            Some(kind) => self.notify_pim(account_id, kind.type_name),
            None => self.notify_changed(account_id),
        }
        Ok(())
    }

    /// 发起请求并把方法级错误提升为错误。
    ///
    /// JMAP 的方法错误不体现在 HTTP 状态码上: 请求整体返回 200, 失败的方法在
    /// methodResponses 里被替换成一个 error 调用。不显式检查就会把错误当成空结果处理。
    async fn call(&self, req: &Request) -> SyncResult<Response> {
        if self.stopped() {
            return Err(SyncError::Stopped);
        }
        let resp = self.client.call(req).await.map_err(SyncError::Request)?;
        self.note_session_state(resp.session_state());
        for (name, args, _) in resp.invocations() {
            if name != "error" {
                continue;
            }
            let args = serde_json::from_str(args.get()).unwrap_or_default();
            if let Some(me) = upstream::method_error_of(name, &args) {
                return Err(SyncError::Method(me));
            }
        }
        Ok(resp)
    }

    /// 记一次同步失败。网关上游邮箱不可用是账号的状态 (界面按上游状态显示), 只记信息级日志。
    fn log_sync_error(&self, msg: &str, account_id: &str, err: &SyncError) {
        if err.upstream().is_some() {
            tracing::info!(account = %account_id, error = %err, cause = ?std::error::Error::source(err), "{msg}: upstream mailbox unavailable");
            return;
        }
        tracing::error!(account = %account_id, error = %err, cause = ?std::error::Error::source(err), "{msg}");
    }

    /// 账号在当前会话里公布的网关上游状态, 不是网关账号或会话里没有它时为 None。
    pub fn upstream(&self, account_id: &str) -> Option<upstream::Info> {
        let acc = self.account(account_id)?;
        let caps: store::Capabilities = acc
            .account_capabilities
            .iter()
            .filter_map(|(uri, raw)| {
                serde_json::from_str(raw.get())
                    .ok()
                    .map(|v| (uri.clone(), v))
            })
            .collect();
        upstream::of(&caps)
    }

    /// 把本机账号 id 换成服务器的账号 id。别的登录的账号 id 换成空 id: 前缀去掉后可能正好撞上
    /// 本会话里的某个账号 (Stalwart 的账号 id 只有一个字母), 宁可让请求失败也不能读写错账号。
    fn server(&self, local: &str) -> String {
        let (prefix, id) = accountid::split(local);
        if prefix != self.prefix {
            return String::new();
        }
        id.to_owned()
    }

    /// 本机账号 id 在服务器上的账号 id, 不属于这个会话时为空。
    pub fn server_id(&self, local: &str) -> String {
        self.server(local)
    }

    /// 把服务器的账号 id 换成本机账号 id。
    fn local(&self, server_id: &str) -> String {
        accountid::join(&self.prefix, server_id)
    }

    /// 本机账号 id 是否属于这个会话。
    pub fn owns(&self, local: &str) -> bool {
        accountid::split(local).0 == self.prefix
    }

    /// 在后台线程上读缓存库 (SQLite 接口是同步的)。
    async fn read<T, F>(&self, work: F) -> SyncResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> StoreResult<T> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|_| SyncError::Background)?
            .map_err(SyncError::Store)
    }

    /// 本地记录的 state token, 首次同步前为空串。
    async fn local_state(&self, account_id: &str, dt: store::DataType) -> SyncResult<String> {
        let id = account_id.to_owned();
        self.read(move |st| st.state(&id, dt)).await
    }

    /// 同步器写缓存一律经它 (事务版), 见 `lifetime`。
    async fn write<T, F>(&self, work: F) -> SyncResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> StoreResult<T> + Send + 'static,
    {
        self.writing(move |st| st.write(work)).await
    }
}

/// 推送与 state 表里的类型名 → 缓存层的类型。
fn data_type_from_name(name: &str) -> Option<store::DataType> {
    use store::DataType as D;
    Some(match name {
        "Mailbox" => D::Mailbox,
        "Email" => D::Email,
        "Thread" => D::Thread,
        "Calendar" => D::Calendar,
        "CalendarEvent" => D::CalendarEvent,
        "AddressBook" => D::AddressBook,
        "ContactCard" => D::ContactCard,
        "FileNode" => D::FileNode,
        _ => return None,
    })
}

/// 当前是否实现了该类型的同步。
fn handles(dt: store::DataType) -> bool {
    matches!(dt, store::DataType::Mailbox | store::DataType::Email) || pim::kind_for(dt).is_some()
}

fn positive(n: u64, fallback: usize) -> usize {
    if n > 0 {
        usize::try_from(n).unwrap_or(usize::MAX)
    } else {
        fallback
    }
}

/// 把 ids 切成不超过 size 的批次。
fn chunk<T: Clone>(ids: &[T], size: usize) -> Vec<Vec<T>> {
    let size = if size == 0 {
        DEFAULT_MAX_OBJECTS_IN_GET
    } else {
        size
    };
    ids.chunks(size).map(<[T]>::to_vec).collect()
}

/// 布尔 → JSON 关键字补丁的值: 设置为 true, 清除为 null。
fn keyword_value(set: bool) -> serde_json::Value {
    if set {
        serde_json::Value::Bool(true)
    } else {
        serde_json::Value::Null
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{session_with, syncer_with_session};
    use serde_json::json;

    // 附加登录的同步器对外只说本机账号 id, 发给服务器时去掉前缀。
    #[tokio::test]
    async fn test_sign_in_prefix_mapping() {
        let sess = || session_with(json!({"c": {"isPersonal": true}}));
        let (primary, _d1) = syncer_with_session(sess(), "");
        let (extra, _d2) = syncer_with_session(sess(), "s2");

        assert_eq!(primary.accounts(), vec!["c"]);
        assert_eq!(extra.accounts(), vec!["s2~c"]);
        assert_eq!(extra.server("s2~c"), "c");
        assert_eq!(extra.server_id("s2~c"), "c");
        assert_eq!(primary.server("c"), "c");
        assert!(extra.owns("s2~c"));
        assert!(!extra.owns("c"));
        assert!(!extra.owns("s3~c"));
        assert!(primary.owns("c"));
        assert!(!primary.owns("s2~c"));
        // 别的登录的账号不能映射到这个会话。
        assert_eq!(extra.server("c"), "");
        assert_eq!(primary.server("s2~c"), "");
        assert!(extra.is_personal("s2~c"));
        assert!(!primary.is_personal("s2~c"));
    }

    #[test]
    fn test_chunk() {
        let ids: Vec<u32> = (0..5).collect();
        assert_eq!(super::chunk(&ids, 2), vec![vec![0, 1], vec![2, 3], vec![4]]);
        assert_eq!(super::chunk(&ids, 0).len(), 1);
        assert!(super::chunk::<u32>(&[], 3).is_empty());
    }
}
