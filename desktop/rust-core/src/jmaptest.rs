//! 测试用的内存 JMAP 服务器, 只在测试里用 (本 crate 的 `cfg(test)` 或 feature `test-support`), 不进正式程序。
//!
//! 一个 [`Server`] 是一台邮件服务器: 多个用户 (Basic 认证), 每个用户能看到若干账号 (个人 + 共享),
//! 账号 id 由测试指定 (两台服务器都用 "a" 就能让账号 id 撞车), 每个账号声明自己的能力。
//! 实现了客户端实际会发的方法: 会话资源、Mailbox / Email / Identity / EmailSubmission / VacationResponse,
//! 日历、通讯录、文件等按能力声明的类型走通用的 get / changes / query / set, 以及 EventSource 推送、blob 上传下载。
//!
//! 状态由测试控制: 加信、改已读、删信 (默认自动推送 StateChange), 离线 (503 或直接断连接),
//! 拒绝某个用户的凭据 (401), 增删共享账号。客户端发来的每个方法调用都记在 [`Server::calls`] 里,
//! 可以据此断言请求发到了哪台服务器、用的是哪个服务器账号 id; [`Server::on_method`] 钩子可以在方法执行前卡住它, 用来复现竞态。
//!
//! 对应 Go 版 `internal/jmaptest`, 方法名一一对应 (Go 的 `AddUser` 即 `add_user`)。用法见测试 `example_new`。

mod api;
mod auth;
mod http;
mod state;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;

pub use auth::BasicAuth;

use state::{AccountData, Grant, Shared, UserData, mailboxes_of, preview};

// 能力 URI, 与 Stalwart 会话里公布的一致。
pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
/// 账号支持 CalendarEvent/parse (邀请横幅), 不在 [`ALL_CAPS`] 里, 要的测试自己加。
pub const CALENDARS_PARSE: &str = "urn:ietf:params:jmap:calendars:parse";
pub const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
pub const FILE_NODE: &str = "urn:ietf:params:jmap:filenode";
pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
pub const VACATION_RESPONSE: &str = "urn:ietf:params:jmap:vacationresponse";
pub const PRINCIPALS: &str = "urn:ietf:params:jmap:principals";
/// czlmail 网关的账号级能力, 对象由测试用 [`Account::set_capability`] 给出。
pub const UPSTREAM: &str = "https://czl.net/jmap/upstream";

/// [`Server::add_account`] 不传能力时的默认值: 收发邮件。
pub const DEFAULT_CAPS: &[&str] = &[MAIL, SUBMISSION];

/// 全部能力, 相当于 Stalwart 的个人账号。
pub const ALL_CAPS: &[&str] = &[
    MAIL,
    SUBMISSION,
    CALENDARS,
    CONTACTS,
    FILE_NODE,
    SIEVE,
    VACATION_RESPONSE,
];

/// 服务器的在线状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// 正常服务。
    #[default]
    Online,
    /// 一切请求回 503 (维护中、反向代理后的服务挂了)。
    Unavailable,
    /// 直接断开连接, 客户端看到的是网络错误 (服务器关机、断网)。
    Down,
}

/// 客户端发来的一个方法调用。
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// 发起请求的用户名。
    pub user: String,
    pub method: String,
    /// 参数里的 accountId (服务器账号 id), 没有时为空。
    pub account_id: String,
    /// 原始参数 (结果引用还没解开)。
    pub args: Value,
}

/// 一次 EmailSubmission/set 创建的发信记录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sent {
    pub user: String,
    pub account_id: String,
    pub identity_id: String,
    pub email_id: String,
    pub subject: String,
    pub from: Vec<String>,
    pub to: Vec<String>,
}

/// [`Server::on_method`] 的钩子。
type Hook = Arc<dyn Fn(Call) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// 一台内存 JMAP 服务器。方法都可以并发调用; 丢弃即关闭 (同 Go 版测试结束时的自动关闭)。
pub struct Server {
    shared: Arc<Shared>,
    url: String,
    accept: JoinHandle<()>,
}

impl Server {
    /// 在本机随机端口启动一台服务器。要在 tokio 运行时里调用。
    pub async fn new() -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let shared = Arc::new(Shared::new(url.clone()));
        let accept = http::serve(listener, Arc::clone(&shared));
        Ok(Self {
            shared,
            url,
            accept,
        })
    }

    /// 服务器地址 (http://127.0.0.1:端口), 登录时填它作服务器地址, 会话资源在 /.well-known/jmap。
    pub fn url(&self) -> &str {
        &self.url
    }

    /// 会话资源地址。
    pub fn session_url(&self) -> String {
        format!("{}/.well-known/jmap", self.url)
    }

    /// 断开全部推送连接并关闭服务器。
    pub fn close(&self) {
        {
            let mut st = self.shared.lock();
            if st.closed {
                return;
            }
            st.closed = true;
            st.drop_streams(|_| true);
        }
        self.accept.abort();
        self.shared.close_connections();
    }

    /// 切换在线状态。离线时断开全部推送连接; Down 时另断开全部连接。
    pub fn set_mode(&self, m: Mode) {
        {
            let mut st = self.shared.lock();
            st.mode = m;
            if m != Mode::Online {
                st.drop_streams(|_| true);
            }
        }
        if m == Mode::Down {
            self.shared.close_connections();
        }
    }

    /// 数据变化后是否自动推送 StateChange (默认开)。关掉后用 [`Server::push`] 手动推。
    pub fn set_auto_push(&self, on: bool) {
        self.shared.lock().auto_push = on;
    }

    /// 设置方法执行前的钩子, 在服务器锁外、按请求任务调用并等它完成。
    /// 钩子里等待就能把客户端卡在某个调用上 (比如让一次 Email/get 等到测试把登录移除了再回)。
    pub fn on_method<F, Fut>(&self, f: F)
    where
        F: Fn(Call) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let hook: Hook = Arc::new(move |call| Box::pin(f(call)));
        self.shared.lock().on_method = Some(hook);
    }

    /// 取消钩子 (Go 版传 nil)。
    pub fn clear_on_method(&self) {
        self.shared.lock().on_method = None;
    }

    /// 至今收到的全部方法调用。
    pub fn calls(&self) -> Vec<Call> {
        self.shared.lock().calls.clone()
    }

    /// 某方法的全部调用。
    pub fn calls_to(&self, method: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| c.method == method)
            .collect()
    }

    /// 清空调用记录。
    pub fn reset_calls(&self) {
        self.shared.lock().calls.clear();
    }

    /// 至今发出的邮件。
    pub fn submissions(&self) -> Vec<Sent> {
        self.shared.lock().submissions.clone()
    }

    /// 加一个用户。
    pub fn add_user(&self, username: &str, password: &str) -> User {
        let mut st = self.shared.lock();
        let idx = st.user_list.len();
        st.user_list.push(UserData {
            name: username.to_owned(),
            password: password.to_owned(),
            ..UserData::default()
        });
        st.users.insert(username.to_lowercase(), idx);
        User {
            shared: Arc::clone(&self.shared),
            idx,
        }
    }

    /// 加一个账号, `caps` 为空时用 [`DEFAULT_CAPS`]。会建好 inbox / drafts / sent / archive / junk / trash
    /// 六个邮箱 (id 即 role) 与一个发件身份 (id `<账号 id>-identity`, 地址是 name, name 不像地址时是 `<name>@jmaptest.invalid`)。
    /// 账号 id 在一台服务器内唯一; 不同服务器可以重复, 用来测账号 id 撞车。
    pub fn add_account(&self, id: &str, name: &str, caps: &[&str]) -> Account {
        let caps = if caps.is_empty() { DEFAULT_CAPS } else { caps };
        let mut acc = AccountData {
            id: id.to_owned(),
            name: name.to_owned(),
            caps: caps.iter().map(|c| (*c).to_owned()).collect(),
            ..AccountData::default()
        };
        for (i, (mb_id, mb_name)) in DEFAULT_MAILBOXES.iter().enumerate() {
            acc.put(
                "Mailbox",
                mb_id,
                api::object(json!({
                    "name": mb_name, "role": mb_id, "parentId": null, "sortOrder": i, "isSubscribed": true,
                })),
            );
        }
        let email = if name.contains('@') {
            name.to_owned()
        } else {
            format!("{name}@jmaptest.invalid")
        };
        acc.put(
            "Identity",
            &format!("{id}-identity"),
            identity(name, &email),
        );
        let mut st = self.shared.lock();
        let idx = st.account_list.len();
        st.account_list.push(acc);
        st.accounts.insert(id.to_owned(), idx);
        st.session_gen += 1;
        Account {
            shared: Arc::clone(&self.shared),
            idx,
        }
    }

    /// 断开全部推送连接 (网关在上游状态变化时这样做, 让客户端重连并重读会话)。
    pub fn drop_streams(&self) {
        self.shared.lock().drop_streams(|_| true);
    }

    /// 某用户当前的推送连接数 (None 时是全部), 供测试等客户端连上。
    pub fn stream_count(&self, user: Option<&User>) -> usize {
        let st = self.shared.lock();
        st.streams
            .values()
            .filter(|s| user.is_none_or(|u| u.same_server(&self.shared) && s.user == u.idx))
            .count()
    }

    /// 放一份 blob (附件、内嵌图片、网盘文件的内容), 之后可按 `<账号 id>/<blob_id>` 下载。
    pub fn put_blob(&self, account_id: &str, blob_id: &str, data: Vec<u8>) {
        self.shared
            .lock()
            .blobs
            .insert(format!("{account_id}/{blob_id}"), data);
    }

    /// 立即向能看到这些账号的用户推送一次 StateChange (自动推送关掉时用)。
    pub fn push(&self, accounts: &[&Account]) {
        for a in accounts {
            self.shared.lock().push(a.idx);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.close();
    }
}

/// 默认建的邮箱, id 与 role 同名。
const DEFAULT_MAILBOXES: [(&str, &str); 6] = [
    ("inbox", "Inbox"),
    ("drafts", "Drafts"),
    ("sent", "Sent"),
    ("archive", "Archive"),
    ("junk", "Junk"),
    ("trash", "Trash"),
];

fn identity(name: &str, email: &str) -> Map<String, Value> {
    api::object(json!({
        "name": name, "email": email, "replyTo": null, "bcc": null,
        "textSignature": "", "htmlSignature": "", "mayDelete": false,
    }))
}

/// 服务器上的一个登录用户。
#[derive(Clone)]
pub struct User {
    shared: Arc<Shared>,
    idx: usize,
}

impl PartialEq for User {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared) && self.idx == other.idx
    }
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("User").field(&self.name()).finish()
    }
}

impl User {
    fn same_server(&self, shared: &Arc<Shared>) -> bool {
        Arc::ptr_eq(&self.shared, shared)
    }

    /// 用户名。
    pub fn name(&self) -> String {
        self.shared.lock().user(self.idx).name.clone()
    }

    /// 让用户能看到账号; `personal` 为真时是该用户的个人账号 (会话里 isPersonal, 也是 primaryAccounts)。
    /// 已经能看到时改个人/共享属性。会话变化不主动推送, 客户端在重读会话时看到。
    pub fn grant(&self, acc: &Account, personal: bool) -> &Self {
        let mut st = self.shared.lock();
        let u = st.user(self.idx);
        match u.grants.iter_mut().find(|g| g.acc == acc.idx) {
            Some(g) => g.personal = personal,
            None => u.grants.push(Grant {
                acc: acc.idx,
                personal,
            }),
        }
        st.session_gen += 1;
        self
    }

    /// 让会话 primaryAccounts 的各能力都指向这个账号 (czlmail 网关里用户选的默认邮箱)。
    /// 不调用时指向最后授予的个人账号。
    pub fn set_primary(&self, acc: &Account) {
        let mut st = self.shared.lock();
        st.user(self.idx).primary = Some(acc.idx);
        st.session_gen += 1;
    }

    /// 为真时会话资源回 403 application/problem+json (type https://czl.net/jmap/gateway/no-upstream),
    /// 模拟 czlmail 网关里这个用户还没有添加任何邮箱。
    pub fn set_no_upstream(&self, on: bool) {
        self.shared.lock().user(self.idx).no_upstream = on;
    }

    /// 收回用户对账号的访问 (撤销共享)。
    pub fn revoke(&self, acc: &Account) {
        let mut st = self.shared.lock();
        st.user(self.idx).grants.retain(|g| g.acc != acc.idx);
        st.session_gen += 1;
    }

    /// 为真时服务器拒绝这个用户的凭据 (一切请求回 401), 并断开他的推送连接, 模拟应用专用密码被撤销。
    pub fn reject(&self, on: bool) {
        let mut st = self.shared.lock();
        st.user(self.idx).rejected = on;
        if on {
            let idx = self.idx;
            st.drop_streams(|s| s.user == idx);
        }
    }

    /// 改密码 (旧密码随即失效)。
    pub fn set_password(&self, password: &str) {
        let mut st = self.shared.lock();
        st.user(self.idx).password = password.to_owned();
        let idx = self.idx;
        st.drop_streams(|s| s.user == idx);
    }
}

/// 服务器上的一个 JMAP 账号, 可以同时被多个用户看到 (共享)。
#[derive(Clone)]
pub struct Account {
    shared: Arc<Shared>,
    idx: usize,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Account").field(&self.id()).finish()
    }
}

/// [`Account::add_email`] 的参数。零值字段取默认: 收件箱、未读、此刻收到。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Email {
    /// 为空时自动分配。不同账号、不同服务器上可以重复 (测撞车)。
    pub id: String,
    pub subject: String,
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// 邮箱 id, 默认 "inbox"。
    pub mailbox: String,
    pub seen: bool,
    pub flagged: bool,
    /// 默认此刻。
    pub received_at: Option<Timestamp>,
    pub body: String,
    /// 附件文件名, 内容是文件名本身。
    pub attachments: Vec<String>,
    pub thread_id: String,
}

/// 一封邮件在服务器上的当前状态, 供断言。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailInfo {
    pub id: String,
    pub subject: String,
    pub mailboxes: Vec<String>,
    pub keywords: Vec<String>,
}

impl Account {
    /// 服务器上的账号 id。
    pub fn id(&self) -> String {
        self.shared.lock().account(self.idx).id.clone()
    }

    /// 把账号的发件身份换成这些地址 (id 依次为 `<账号 id>-identity`, `<账号 id>-identity2`, ...)。
    pub fn set_identities(&self, emails: &[&str]) {
        let mut st = self.shared.lock();
        let a = st.account(self.idx);
        let old: Vec<String> = a.coll("Identity").objs.keys().cloned().collect();
        for id in old {
            a.destroy("Identity", &id);
        }
        for (i, email) in emails.iter().enumerate() {
            let mut id = format!("{}-identity", a.id);
            if i > 0 {
                id.push_str(&(i + 1).to_string());
            }
            let name = a.name.clone();
            a.put("Identity", &id, identity(&name, email));
        }
    }

    /// 改账号的能力 (下一次读会话生效)。
    pub fn set_caps(&self, caps: &[&str]) {
        let mut st = self.shared.lock();
        st.account(self.idx).caps = caps.iter().map(|c| (*c).to_owned()).collect();
        st.session_gen += 1;
    }

    /// 设定账号某能力的对象 (如网关的 Upstream 状态), 没有这项能力时加上; `obj` 为 None 时去掉这项能力。
    /// 改了会话 state, 下一次读会话与之后的 API 响应 (sessionState) 都能看到; 不断开推送, 要模拟网关断流用 [`Server::drop_streams`]。
    pub fn set_capability(&self, uri: &str, obj: Option<Value>) {
        let mut st = self.shared.lock();
        let a = st.account(self.idx);
        match obj {
            None => {
                a.caps.retain(|c| c != uri);
                a.cap_objs.remove(uri);
            }
            Some(obj) => {
                if !a.caps.iter().any(|c| c == uri) {
                    a.caps.push(uri.to_owned());
                }
                a.cap_objs.insert(uri.to_owned(), obj);
            }
        }
        st.session_gen += 1;
    }

    /// 模拟网关的上游邮箱不可用: 之后这个账号上的方法都返回 serverUnavailable 附
    /// czlUpstream {status, code}, 下载回 503 problem JSON; status 为空时恢复。只管方法结果, 账号能力里的上游状态另用 [`Account::set_capability`] 改。
    pub fn set_unavailable(&self, status: &str, code: i64) {
        self.shared.lock().account(self.idx).unavailable =
            (!status.is_empty()).then(|| json!({"status": status, "code": code}));
    }

    /// 改账号名称 (下一次读会话生效)。
    pub fn rename(&self, name: &str) {
        let mut st = self.shared.lock();
        st.account(self.idx).name = name.to_owned();
        st.session_gen += 1;
    }

    /// 放进一封邮件, 返回邮件 id。
    pub fn add_email(&self, e: Email) -> String {
        let id = {
            let mut st = self.shared.lock();
            let id = if e.id.is_empty() {
                st.new_id(self.idx, "m")
            } else {
                e.id.clone()
            };
            let (obj, mailbox) = email_object(&id, e);
            let a = st.account(self.idx);
            a.put("Email", &id, obj);
            a.touch_mailboxes(&[mailbox]);
            id
        };
        self.shared.changed(self.idx);
        id
    }

    /// 新建或整体替换任意类型的对象, 属性原样保存 (id 用参数里的)。用来放 [`Account::add_email`]
    /// 做不出来的邮件 (HTML、内嵌图、邮件头) 与日历、通讯录、网盘对象。Email 会同时刷新所在邮箱的计数。
    pub fn put_object(&self, typ: &str, id: &str, obj: Value) {
        {
            let mut st = self.shared.lock();
            let a = st.account(self.idx);
            let obj = api::object(obj);
            let boxes = if typ == "Email" {
                mailboxes_of(&obj)
            } else {
                Vec::new()
            };
            a.put(typ, id, obj);
            a.touch_mailboxes(&boxes);
        }
        self.shared.changed(self.idx);
    }

    /// 设或清一封邮件的关键字 (如 "$seen")。
    pub fn set_keyword(&self, email_id: &str, keyword: &str, on: bool) {
        {
            let mut st = self.shared.lock();
            let a = st.account(self.idx);
            if let Some(m) = a.get_mut("Email", email_id) {
                let kw = m.entry("keywords").or_insert_with(|| json!({}));
                if !kw.is_object() {
                    *kw = json!({});
                }
                if let Value::Object(kw) = kw {
                    if on {
                        kw.insert(keyword.to_owned(), Value::Bool(true));
                    } else {
                        kw.remove(keyword);
                    }
                }
                let boxes = mailboxes_of(m);
                a.touch("Email", email_id);
                a.touch_mailboxes(&boxes);
            }
        }
        self.shared.changed(self.idx);
    }

    /// 删掉一封邮件 (别的客户端删的)。
    pub fn destroy_email(&self, email_id: &str) {
        {
            let mut st = self.shared.lock();
            let a = st.account(self.idx);
            if let Some(boxes) = a.get("Email", email_id).map(mailboxes_of) {
                a.destroy("Email", email_id);
                a.touch_mailboxes(&boxes);
            }
        }
        self.shared.changed(self.idx);
    }

    /// 某类型对象的当前内容 (副本), 供断言 PIM、发件身份、自动回复 ("VacationResponse"/"singleton") 等。
    pub fn object(&self, typ: &str, id: &str) -> Option<Map<String, Value>> {
        self.shared.lock().account(self.idx).get(typ, id).cloned()
    }

    /// 账号里全部邮箱的名称, 排序。
    pub fn mailbox_names(&self) -> Vec<String> {
        let mut st = self.shared.lock();
        let mut out: Vec<String> = st
            .account(self.idx)
            .coll("Mailbox")
            .objs
            .values()
            .filter_map(|o| {
                o.data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        out.sort();
        out
    }

    /// 账号里的全部邮件, 按 id 排序。
    pub fn emails(&self) -> Vec<EmailInfo> {
        let mut st = self.shared.lock();
        st.account(self.idx)
            .emails()
            .map(|(id, o)| email_info(id, &o.data))
            .collect()
    }

    /// 一封邮件的当前状态, 不存在时为 None。
    pub fn email_by_id(&self, id: &str) -> Option<EmailInfo> {
        let mut st = self.shared.lock();
        st.account(self.idx)
            .get("Email", id)
            .map(|m| email_info(id, m))
    }
}

/// 测试放进来的邮件的完整 JMAP 对象, 与投递到的邮箱。
fn email_object(id: &str, e: Email) -> (Map<String, Value>, String) {
    let mailbox = if e.mailbox.is_empty() {
        "inbox".to_owned()
    } else {
        e.mailbox
    };
    let received = e
        .received_at
        .unwrap_or_else(Timestamp::now)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let thread_id = if e.thread_id.is_empty() {
        format!("t{id}")
    } else {
        e.thread_id
    };
    let mut keywords = Map::new();
    if e.seen {
        keywords.insert("$seen".into(), Value::Bool(true));
    }
    if e.flagged {
        keywords.insert("$flagged".into(), Value::Bool(true));
    }
    let addrs = |list: &[String]| -> Vec<Value> {
        list.iter()
            .map(|a| json!({"name": null, "email": a}))
            .collect()
    };
    let body = if e.body.is_empty() {
        format!("Body of {}", e.subject)
    } else {
        e.body
    };
    let text_part = json!({"partId": "1", "type": "text/plain", "disposition": null, "name": null, "size": body.len()});
    let mut structure = text_part.clone();
    let mut attachments = Vec::new();
    if !e.attachments.is_empty() {
        let mut sub = vec![text_part.clone()];
        for (i, name) in e.attachments.iter().enumerate() {
            let part = json!({
                "partId": (i + 2).to_string(), "blobId": format!("{id}-att{i}"), "type": "application/octet-stream",
                "disposition": "attachment", "name": name, "size": name.len(),
            });
            sub.push(part.clone());
            attachments.push(part);
        }
        structure = json!({"partId": null, "type": "multipart/mixed", "subParts": sub});
    }
    let mut mailbox_ids = Map::new();
    mailbox_ids.insert(mailbox.clone(), Value::Bool(true));
    let obj = api::object(json!({
        "blobId": format!("{id}-raw"), "threadId": thread_id,
        "mailboxIds": mailbox_ids, "keywords": keywords,
        "size": body.len(), "receivedAt": received, "sentAt": received,
        "from": [{"name": null, "email": e.from}],
        "to": addrs(&e.to),
        "cc": addrs(&e.cc), "bcc": [], "replyTo": [],
        "subject": e.subject, "preview": preview(&body), "hasAttachment": !e.attachments.is_empty(),
        "messageId": [format!("{id}@jmaptest")], "inReplyTo": null, "references": null,
        "bodyStructure": structure,
        "textBody": [text_part], "htmlBody": [text_part],
        "bodyValues": {"1": {"value": body, "isEncodingProblem": false, "isTruncated": false}},
        "attachments": attachments,
        "headers": [],
    }));
    (obj, mailbox)
}

fn email_info(id: &str, m: &Map<String, Value>) -> EmailInfo {
    let mut keywords: Vec<String> = m
        .get("keywords")
        .and_then(Value::as_object)
        .map(|kw| kw.keys().cloned().collect())
        .unwrap_or_default();
    keywords.sort();
    EmailInfo {
        id: id.to_owned(),
        subject: m
            .get("subject")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        mailboxes: mailboxes_of(m),
        keywords,
    }
}

#[cfg(test)]
mod tests;
