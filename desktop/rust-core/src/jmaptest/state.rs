//! 服务器的全部状态, 由一把锁保护 (同 Go 版的 `Server.mu`)。账号与用户按下标存, 下标即句柄的身份:
//! 同一台服务器上同 id 的账号被重新添加时, 旧句柄仍指向旧账号 (同 Go 版的指针)。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use super::{Call, Hook, MAIL, Mode, SUBMISSION, Sent, VACATION_RESPONSE};

pub(super) struct Shared {
    state: Mutex<State>,
    /// 每次加一就断开全部现有连接 (Go 版 `CloseClientConnections`)。
    pub(super) kill: watch::Sender<u64>,
}

impl Shared {
    pub(super) fn new(url: String) -> Self {
        Self {
            state: Mutex::new(State {
                url,
                auto_push: true,
                ..State::default()
            }),
            kill: watch::Sender::new(0),
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn close_connections(&self) {
        self.kill.send_modify(|generation| *generation += 1);
    }

    /// 数据变化后按 autoPush 推送。
    pub(super) fn changed(&self, acc: usize) {
        let mut st = self.lock();
        if st.auto_push {
            st.push(acc);
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) url: String,
    pub(super) users: HashMap<String, usize>,
    pub(super) user_list: Vec<UserData>,
    pub(super) accounts: HashMap<String, usize>,
    pub(super) account_list: Vec<AccountData>,
    pub(super) mode: Mode,
    pub(super) auto_push: bool,
    pub(super) calls: Vec<Call>,
    pub(super) submissions: Vec<Sent>,
    pub(super) blobs: HashMap<String, Vec<u8>>,
    pub(super) seq: i64,
    pub(super) streams: HashMap<u64, StreamEntry>,
    pub(super) next_stream: u64,
    pub(super) on_method: Option<Hook>,
    pub(super) session_gen: i64,
    pub(super) closed: bool,
}

/// 一条 EventSource 连接。删掉条目即断开 (发送端随之丢弃, 响应体结束)。
pub(super) struct StreamEntry {
    pub(super) user: usize,
    pub(super) tx: mpsc::Sender<Bytes>,
}

impl StreamEntry {
    /// 不阻塞: 客户端处理慢时丢掉这次推送 (下一次 StateChange 带着最新的全部 state)。
    pub(super) fn send(&self, payload: &[u8]) {
        let mut frame = b"event: state\ndata: ".to_vec();
        frame.extend_from_slice(payload);
        frame.extend_from_slice(b"\n\n");
        let _ = self.tx.try_send(Bytes::from(frame));
    }
}

#[derive(Default)]
pub(super) struct UserData {
    pub(super) name: String,
    pub(super) password: String,
    pub(super) rejected: bool,
    pub(super) grants: Vec<Grant>,
    /// 会话 primaryAccounts 指向的账号, 为空时取最后一个个人账号 (见 `User::set_primary`)。
    pub(super) primary: Option<usize>,
    /// 为真时会话资源回网关的 403 no-upstream (见 `User::set_no_upstream`)。
    pub(super) no_upstream: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Grant {
    pub(super) acc: usize,
    pub(super) personal: bool,
}

impl UserData {
    pub(super) fn sees(&self, acc: usize) -> Option<Grant> {
        self.grants.iter().copied().find(|g| g.acc == acc)
    }
}

/// 服务器上的一个 JMAP 账号, 可以同时被多个用户看到 (共享)。
#[derive(Default)]
pub(super) struct AccountData {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) caps: Vec<String>,
    /// 测试指定的能力对象 (如网关的上游状态), 覆盖 `account_capability` 的默认值。
    pub(super) cap_objs: BTreeMap<String, Value>,
    /// 非空时依赖上游的方法返回 serverUnavailable 附 czlUpstream, 下载回 503 (见 `Account::set_unavailable`)。
    pub(super) unavailable: Option<Value>,
    /// 本账号的变更计数, 各类型的 state 都取自它, 单调递增。
    pub(super) stamp: i64,
    pub(super) types: HashMap<String, Collection>,
}

/// 一个类型的全部对象与变更记录。对象一律是 JSON 对象, 不认识的属性原样保存。
#[derive(Default)]
pub(super) struct Collection {
    pub(super) state: i64,
    pub(super) objs: BTreeMap<String, Object>,
    /// 删除过的对象: 创建时与删除时的 stamp, 供 /changes 判断。
    pub(super) gone: BTreeMap<String, (i64, i64)>,
}

pub(super) struct Object {
    pub(super) created: i64,
    pub(super) updated: i64,
    pub(super) data: Map<String, Value>,
}

impl AccountData {
    pub(super) fn coll(&mut self, typ: &str) -> &mut Collection {
        self.types.entry(typ.to_owned()).or_default()
    }

    fn bump(&mut self, typ: &str) -> i64 {
        self.stamp += 1;
        let stamp = self.stamp;
        self.coll(typ).state = stamp;
        stamp
    }

    /// 新建或整体替换一个对象。
    pub(super) fn put(&mut self, typ: &str, id: &str, mut data: Map<String, Value>) {
        let st = self.bump(typ);
        data.insert("id".into(), id.into());
        let c = self.coll(typ);
        if let Some(o) = c.objs.get_mut(id) {
            o.data = data;
            o.updated = st;
            return;
        }
        c.objs.insert(
            id.to_owned(),
            Object {
                created: st,
                updated: st,
                data,
            },
        );
        c.gone.remove(id);
    }

    pub(super) fn touch(&mut self, typ: &str, id: &str) {
        if self.coll(typ).objs.contains_key(id) {
            let st = self.bump(typ);
            if let Some(o) = self.coll(typ).objs.get_mut(id) {
                o.updated = st;
            }
        }
    }

    pub(super) fn destroy(&mut self, typ: &str, id: &str) -> bool {
        let Some(created) = self.coll(typ).objs.get(id).map(|o| o.created) else {
            return false;
        };
        let st = self.bump(typ);
        let c = self.coll(typ);
        c.gone.insert(id.to_owned(), (created, st));
        c.objs.remove(id);
        true
    }

    pub(super) fn get(&self, typ: &str, id: &str) -> Option<&Map<String, Value>> {
        self.types
            .get(typ)
            .and_then(|c| c.objs.get(id))
            .map(|o| &o.data)
    }

    pub(super) fn get_mut(&mut self, typ: &str, id: &str) -> Option<&mut Map<String, Value>> {
        self.types
            .get_mut(typ)
            .and_then(|c| c.objs.get_mut(id))
            .map(|o| &mut o.data)
    }

    pub(super) fn state_of(&self, typ: &str) -> String {
        self.types.get(typ).map_or(0, |c| c.state).to_string()
    }

    pub(super) fn touch_mailboxes(&mut self, ids: &[String]) {
        for id in ids {
            self.touch("Mailbox", id);
        }
    }

    pub(super) fn emails(&self) -> impl Iterator<Item = (&String, &Object)> {
        self.types
            .get("Email")
            .into_iter()
            .flat_map(|c| c.objs.iter())
    }

    /// Mailbox 对象补上按当前邮件算出的计数与权限。
    pub(super) fn mailbox_view(&self, m: &Map<String, Value>) -> Map<String, Value> {
        let mut out = m.clone();
        let id = m.get("id").and_then(Value::as_str).unwrap_or_default();
        let (mut total, mut unread) = (0, 0);
        let mut threads = std::collections::HashSet::new();
        let mut unread_threads = std::collections::HashSet::new();
        for (_, o) in self.emails() {
            if !is_true(o.data.get("mailboxIds").and_then(|b| b.get(id))) {
                continue;
            }
            total += 1;
            let tid = o
                .data
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            threads.insert(tid);
            if !is_true(o.data.get("keywords").and_then(|k| k.get("$seen"))) {
                unread += 1;
                unread_threads.insert(tid);
            }
        }
        out.insert("totalEmails".into(), total.into());
        out.insert("unreadEmails".into(), unread.into());
        out.insert("totalThreads".into(), threads.len().into());
        out.insert("unreadThreads".into(), unread_threads.len().into());
        let rights: Map<String, Value> = [
            "mayReadItems",
            "mayAddItems",
            "mayRemoveItems",
            "maySetSeen",
            "maySetKeywords",
            "mayCreateChild",
            "mayRename",
            "mayDelete",
            "maySubmit",
        ]
        .into_iter()
        .map(|r| (r.to_owned(), Value::Bool(true)))
        .collect();
        out.insert("myRights".into(), rights.into());
        out
    }

    /// 给邮件的 blobId 拼一份最简单的原文, 供下载 (查看原文、导出)。
    pub(super) fn raw_message(&self, blob_id: &str) -> Option<Vec<u8>> {
        self.emails().find_map(|(_, o)| {
            if o.data.get("blobId").and_then(Value::as_str) != Some(blob_id) {
                return None;
            }
            let subject = o
                .data
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let id = match o.data.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "<nil>".to_owned(),
            };
            let raw = format!(
                "Subject: {subject}\r\nMessage-ID: <{id}>\r\n\r\n{}\r\n",
                body_text(&o.data)
            );
            Some(raw.into_bytes())
        })
    }

    /// 账号全部类型当前 state 的 StateChange。
    pub(super) fn state_payload(&self) -> Vec<u8> {
        let states: BTreeMap<&str, String> = self
            .types
            .iter()
            .map(|(typ, c)| (typ.as_str(), c.state.to_string()))
            .collect();
        let mut changed = Map::new();
        changed.insert(self.id.clone(), json!(states));
        serde_json::to_vec(&json!({"@type": "StateChange", "changed": changed})).unwrap_or_default()
    }

    /// 账号是否声明了某类型所属的能力。
    pub(super) fn supports(&self, typ: &str) -> bool {
        let has = |cap: &str| self.caps.iter().any(|c| c == cap);
        let need = match typ {
            "Identity" => return has(MAIL) || has(SUBMISSION),
            "Mailbox" | "Email" | "Thread" | "SearchSnippet" => MAIL,
            "EmailSubmission" => SUBMISSION,
            "VacationResponse" => VACATION_RESPONSE,
            "Calendar" | "CalendarEvent" | "ParticipantIdentity" | "CalendarEventNotification" => {
                super::CALENDARS
            }
            "AddressBook" | "ContactCard" => super::CONTACTS,
            "FileNode" => super::FILE_NODE,
            "SieveScript" => super::SIEVE,
            "PushSubscription" | "Principal" => return true,
            _ => return false,
        };
        has(need)
    }
}

impl State {
    /// 用户能看到的账号, 看不到时为 None。
    pub(super) fn account_for(&self, user: usize, id: &str) -> Option<usize> {
        let acc = *self.accounts.get(id)?;
        self.user_list.get(user)?.sees(acc).map(|_| acc)
    }

    /// 账号内未用过的 id (测试可能已经用 Email.id 指定过 "m1" 这种)。
    pub(super) fn new_id(&mut self, acc: usize, prefix: &str) -> String {
        loop {
            self.seq += 1;
            let id = format!("{prefix}{}", self.seq);
            let taken = self.account_list.get(acc).is_some_and(|a| {
                a.types
                    .values()
                    .any(|c| c.objs.contains_key(&id) || c.gone.contains_key(&id))
            });
            if !taken {
                return id;
            }
        }
    }

    pub(super) fn account(&mut self, acc: usize) -> &mut AccountData {
        // 下标都来自本服务器分配的句柄, 不会越界; 越界说明测试把别的服务器的句柄传了进来。
        let len = self.account_list.len();
        match self.account_list.get_mut(acc) {
            Some(a) => a,
            None => panic!("jmaptest: account handle {acc} out of range ({len})"),
        }
    }

    pub(super) fn user(&mut self, user: usize) -> &mut UserData {
        let len = self.user_list.len();
        match self.user_list.get_mut(user) {
            Some(u) => u,
            None => panic!("jmaptest: user handle {user} out of range ({len})"),
        }
    }

    /// 断开满足条件的推送连接。
    pub(super) fn drop_streams(&mut self, mut matches: impl FnMut(&StreamEntry) -> bool) {
        self.streams.retain(|_, st| !matches(st));
    }

    /// 立即向能看到这个账号的用户推送一次 StateChange。
    pub(super) fn push(&mut self, acc: usize) {
        let payload = self.account(acc).state_payload();
        for st in self.streams.values() {
            if self
                .user_list
                .get(st.user)
                .is_some_and(|u| u.sees(acc).is_some())
            {
                st.send(&payload);
            }
        }
    }

    /// 用户看到的会话资源。
    pub(super) fn session(&self, user: usize) -> Value {
        let base = format!("{}/jmap", self.url);
        let mut caps = Map::new();
        caps.insert(
            super::CORE.into(),
            json!({
                "maxSizeUpload": 50000000, "maxConcurrentUpload": 4, "maxSizeRequest": 10000000,
                "maxConcurrentRequests": 4, "maxCallsInRequest": 16, "maxObjectsInGet": 500,
                "maxObjectsInSet": 500, "collationAlgorithms": [],
            }),
        );
        caps.insert(MAIL.into(), json!({}));
        let mut accounts = Map::new();
        let mut primary = Map::new();
        let Some(u) = self.user_list.get(user) else {
            return Value::Null;
        };
        for g in &u.grants {
            let Some(acc) = self.account_list.get(g.acc) else {
                continue;
            };
            let mut acc_caps = Map::new();
            for c in &acc.caps {
                let obj = acc
                    .cap_objs
                    .get(c)
                    .cloned()
                    .unwrap_or_else(|| account_capability(c));
                acc_caps.insert(c.clone(), obj);
                caps.entry(c.clone()).or_insert_with(|| json!({}));
            }
            accounts.insert(
                acc.id.clone(),
                json!({
                    "name": acc.name, "isPersonal": g.personal, "isReadOnly": false,
                    "accountCapabilities": acc_caps,
                }),
            );
            if g.personal {
                for c in &acc.caps {
                    primary.insert(c.clone(), acc.id.clone().into());
                }
            }
        }
        if let Some(p) = u.primary
            && u.sees(p).is_some()
            && let Some(acc) = self.account_list.get(p)
        {
            for c in &acc.caps {
                primary.insert(c.clone(), acc.id.clone().into());
            }
        }
        json!({
            "capabilities": caps,
            "accounts": accounts,
            "primaryAccounts": primary,
            "username": u.name,
            "apiUrl": format!("{base}/api"),
            "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
            "uploadUrl": format!("{base}/upload/{{accountId}}"),
            "eventSourceUrl": format!("{base}/eventsource?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
            "state": self.session_gen.to_string(),
        })
    }
}

fn account_capability(uri: &str) -> Value {
    match uri {
        MAIL => json!({
            "maxMailboxesPerEmail": null, "maxMailboxDepth": 10, "maxSizeMailboxName": 255,
            "maxSizeAttachmentsPerEmail": 50000000, "emailQuerySortOptions": ["receivedAt"],
            "mayCreateTopLevelMailbox": true,
        }),
        SUBMISSION => json!({"maxDelayedSend": 0, "submissionExtensions": {}}),
        _ => json!({}),
    }
}

/// JSON 里的 `true` (Go 版 `v == true`)。
pub(super) fn is_true(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

/// 邮件的各段正文, 排序后用换行连起来。
pub(super) fn body_text(m: &Map<String, Value>) -> String {
    let mut parts: Vec<&str> = m
        .get("bodyValues")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|values| values.values())
        .filter_map(|v| v.get("value").and_then(Value::as_str))
        .collect();
    parts.sort_unstable();
    parts.join("\n")
}

/// 值为 true 的邮箱 id, 排序。
pub(super) fn mailboxes_of(m: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = m
        .get("mailboxIds")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|boxes| boxes.iter())
        .filter(|(_, v)| is_true(Some(v)))
        .map(|(id, _)| id.clone())
        .collect();
    out.sort();
    out
}

/// 预览: 正文前 120 字节 (Go 版按字节截, 可能截断多字节字符; 这里退到字符边界)。
pub(super) fn preview(body: &str) -> String {
    body[..body.floor_char_boundary(120)].to_owned()
}
