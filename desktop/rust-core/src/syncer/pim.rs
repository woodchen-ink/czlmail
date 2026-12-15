//! 日历、通讯录、文件的同步。
//!
//! 与邮件不同, 这几类对象总量有限 (几千条量级), 首次直接全量引导, 之后走 /changes。
//! 容器类型 (Calendar / AddressBook) 每次变化都整表重取: 数量以个计, 全量比算增量简单可靠。
//!
//! 共享账号可能没有这几类权限 (Stalwart 可用角色禁掉), 也可能根本不公布该能力;
//! 单个类型失败只记日志, 不影响邮件与其它类型。

use std::collections::BTreeMap;

use rusqlite::Transaction;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::mail::CANNOT_CALCULATE_CHANGES;
use super::{SyncError, SyncResult, Syncer};
use crate::capability::{UnsupportedError, feature_of};
use crate::gojson::null_default;
use crate::jmap::{
    Call, ChangesResponse, DataType, GetResponse, QueryResponse, Request, capability,
};
use crate::pim::datetime::parse_rfc3339;
use crate::store::{
    self, AddressBook, Calendar, ContactEmailRow, ContactRow, EventRow, FileNode, MyRights,
    PimTable, StoreResult,
};

type Apply = fn(&Transaction<'_>, &str, &[Box<RawValue>]) -> StoreResult<()>;

/// 一类对象如何落库。
#[derive(Clone, Copy)]
pub(super) struct PimKind {
    pub(super) type_name: &'static str,
    pub(super) jmap_type: DataType,
    pub(super) data_type: store::DataType,
    pub(super) table: PimTable,
    /// 为真表示整表替换, 不走 /changes。
    pub(super) container: bool,
    apply: Apply,
}

pub(super) const PIM_KINDS: [PimKind; 5] = [
    PimKind {
        type_name: "Calendar",
        jmap_type: DataType::Calendar,
        data_type: store::DataType::Calendar,
        table: PimTable::Calendars,
        container: true,
        apply: apply_calendars,
    },
    PimKind {
        type_name: "CalendarEvent",
        jmap_type: DataType::CalendarEvent,
        data_type: store::DataType::CalendarEvent,
        table: PimTable::Events,
        container: false,
        apply: apply_events,
    },
    PimKind {
        type_name: "AddressBook",
        jmap_type: DataType::AddressBook,
        data_type: store::DataType::AddressBook,
        table: PimTable::AddressBooks,
        container: true,
        apply: apply_address_books,
    },
    PimKind {
        type_name: "ContactCard",
        jmap_type: DataType::ContactCard,
        data_type: store::DataType::ContactCard,
        table: PimTable::Contacts,
        container: false,
        apply: apply_contacts,
    },
    PimKind {
        type_name: "FileNode",
        jmap_type: DataType::FileNode,
        data_type: store::DataType::FileNode,
        table: PimTable::FileNodes,
        container: false,
        apply: apply_file_nodes,
    },
];

pub(super) fn kind_for(dt: store::DataType) -> Option<PimKind> {
    PIM_KINDS.iter().find(|k| k.data_type == dt).copied()
}

pub(super) fn kind_named(type_name: &str) -> Option<PimKind> {
    PIM_KINDS.iter().find(|k| k.type_name == type_name).copied()
}

/// 某类型所属的能力。
pub(super) fn uri_for(type_name: &str) -> &'static str {
    match type_name {
        "Calendar" | "CalendarEvent" => capability::CALENDARS,
        "AddressBook" | "ContactCard" => capability::CONTACTS,
        "Email" => capability::MAIL,
        "SieveScript" => capability::SIEVE,
        "Principal" => capability::PRINCIPALS,
        _ => capability::FILENODE,
    }
}

/// T/get, `ids` 为 None 时取全部 (不带 ids 参数)。
pub(super) fn pim_get(jmap_type: DataType, account: &str, ids: Option<Vec<String>>) -> Call {
    let call = Call::get(jmap_type, account);
    match ids {
        Some(ids) => call.ids(ids),
        None => call,
    }
}

impl Syncer {
    /// 账号是否公布了某能力。
    fn account_supports(&self, account_id: &str, uri: &str) -> bool {
        self.account(account_id)
            .is_some_and(|acc| acc.has_capability(uri))
    }

    /// 账号所在的服务器明确没有公布某能力: 账号在会话里, 而能力表里没有它。
    /// 账号不在会话里 (别的登录、会话还没对上) 时为假, 照常发请求, 失败按离线处理, 不当作不支持。
    pub fn lacks(&self, account_id: &str, uri: &str) -> bool {
        self.account(account_id)
            .is_some_and(|acc| !acc.has_capability(uri))
    }

    /// 账号的服务器明确不支持某能力时返回 2280, 供写操作前检查。
    pub fn require(&self, account_id: &str, uri: &str) -> SyncResult<()> {
        if self.lacks(account_id, uri) {
            return Err(UnsupportedError::new(feature_of(uri)).into());
        }
        Ok(())
    }

    /// 账号所在的服务器是否提供文件存储 (FileNode)。
    pub fn supports_files(&self, account_id: &str) -> bool {
        self.account_supports(account_id, capability::FILENODE)
    }

    /// 清掉服务器已不再公布这类能力的账号的本机缓存与 state。调用方持有 mu。
    ///
    /// 缓存只是服务器的镜像: 不清的话日历里还画着旧日程、到点照弹提醒, 通讯录与收件人补全还列着旧联系人,
    /// 而这些对象已经无法再同步或修改。在这一处清掉, 所有读路径 (日程、提醒、联系人、补全、网盘) 自然一致,
    /// 不用逐处按能力过滤。state 一起删: 能力恢复后 (服务器升级、管理员重新开启、一次瞬时异常) 下一轮全量引导回来, 不丢数据。
    /// 能力还在但账号没有权限 (共享账号被角色禁掉) 不走这里, 那种情况同步失败只记日志, 保留缓存。
    async fn drop_pim(&self, account_id: &str, k: PimKind) -> SyncResult<()> {
        let state = self.local_state(account_id, k.data_type).await?;
        let account = account_id.to_owned();
        let empty = self
            .read(move |st| st.objects_empty(k.table, &account))
            .await?;
        if state.is_empty() && empty {
            return Ok(());
        }
        tracing::info!(account = %account_id, r#type = k.type_name, "server no longer advertises capability, clearing cache");
        let account = account_id.to_owned();
        self.write(move |tx| {
            store::clear_objects(tx, k.table, &account)?;
            store::reset_state(tx, &account, k.data_type)
        })
        .await
    }

    /// 同步一个账号的全部 PIM 类型。调用方持有 mu。
    pub(super) async fn sync_pim(&self, account_id: &str) {
        for k in PIM_KINDS {
            if let Err(err) = self.sync_pim_kind(account_id, k).await {
                tracing::warn!(account = %account_id, r#type = k.type_name, error = %err, "sync pim");
            }
        }
    }

    pub(super) async fn sync_pim_kind(&self, account_id: &str, k: PimKind) -> SyncResult<()> {
        let uri = uri_for(k.type_name);
        if self.lacks(account_id, uri) {
            return self.drop_pim(account_id, k).await;
        }
        if !self.account_supports(account_id, uri) {
            return Ok(());
        }
        let mut local = self.local_state(account_id, k.data_type).await?;
        if local.is_empty() || k.container {
            return self.bootstrap_pim(account_id, k).await;
        }

        loop {
            let mut req = Request::new();
            let h = req.invoke(Call::changes(
                k.jmap_type,
                &self.server(account_id),
                &local,
                Some(self.max_objects_in_get as u64),
            ));
            let resp = match self.call(&req).await {
                Ok(resp) => resp,
                Err(err) if err.method_error_type() == Some(CANNOT_CALCULATE_CHANGES) => {
                    return self.bootstrap_pim(account_id, k).await;
                }
                Err(err) => return Err(err),
            };
            let ch: ChangesResponse = resp.get(&h).map_err(SyncError::Request)?;

            let touched: Vec<String> = ch.created.iter().chain(&ch.updated).cloned().collect();
            let objs = self.get_pim(account_id, k.jmap_type, &touched).await?;
            let account = account_id.to_owned();
            let destroyed = ch.destroyed.clone();
            let new_state = ch.new_state.clone();
            self.write(move |tx| {
                (k.apply)(tx, &account, &objs)?;
                store::delete_objects(tx, k.table, &account, &destroyed)?;
                store::set_state(tx, &account, k.data_type, &new_state)
            })
            .await?;

            local = ch.new_state;
            if !ch.has_more_changes {
                return Ok(());
            }
        }
    }

    /// 全量引导。先用空 ids 的 /get 取当前 state 再分页拉取:
    /// 拉取期间发生的变更会在下一次 /changes 里重放, 重放是幂等的。
    async fn bootstrap_pim(&self, account_id: &str, k: PimKind) -> SyncResult<()> {
        let sid = self.server(account_id);
        let mut req = Request::new();
        let get = if k.container {
            req.invoke(pim_get(k.jmap_type, &sid, None))
        } else {
            req.invoke(pim_get(k.jmap_type, &sid, Some(Vec::new())))
        };
        let query = (!k.container).then(|| req.invoke(Call::query(k.jmap_type, &sid)));
        let resp = self.call(&req).await?;
        let got: GetResponse<Box<RawValue>> = resp.get(&get).map_err(SyncError::Request)?;
        let state = got.state;
        let mut objs = got.list;

        if let Some(query) = query {
            let q: QueryResponse = resp.get(&query).map_err(SyncError::Request)?;
            let total = q.total.unwrap_or(0);
            let mut ids = q.ids;
            // 服务端可能对 query 结果分页, 取到 total 为止。
            while (ids.len() as u64) < total {
                let mut more = Request::new();
                let h = more.invoke(Call::query(k.jmap_type, &sid).position(ids.len() as i64));
                let r = self.call(&more).await?;
                let Ok(page) = r.get::<QueryResponse>(&h) else {
                    break;
                };
                if page.ids.is_empty() {
                    break;
                }
                ids.extend(page.ids);
            }
            objs = self.get_pim(account_id, k.jmap_type, &ids).await?;
        }

        tracing::info!(account = %account_id, r#type = k.type_name, count = objs.len(), "bootstrapped pim");
        let account = account_id.to_owned();
        self.write(move |tx| {
            if !k.container {
                store::clear_objects(tx, k.table, &account)?;
            }
            (k.apply)(tx, &account, &objs)?;
            store::set_state(tx, &account, k.data_type, &state)
        })
        .await
    }

    /// 按批次取对象原文。
    pub(super) async fn get_pim(
        &self,
        account_id: &str,
        jmap_type: DataType,
        ids: &[String],
    ) -> SyncResult<Vec<Box<RawValue>>> {
        let mut out = Vec::new();
        for batch in ids.chunks(self.max_objects_in_get.max(1)) {
            let mut req = Request::new();
            let h = req.invoke(pim_get(
                jmap_type,
                &self.server(account_id),
                Some(batch.to_vec()),
            ));
            let resp = self.call(&req).await?;
            let got: GetResponse<Box<RawValue>> = resp.get(&h).map_err(SyncError::Request)?;
            out.extend(got.list);
        }
        Ok(out)
    }
}

/// `null` 与缺省都当 `true` 的布尔 (Go 的 `*bool` 为 nil 时取真)。
fn true_unless_false(v: Option<bool>) -> bool {
    v.unwrap_or(true)
}

fn apply_calendars(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[Box<RawValue>],
) -> StoreResult<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        #[serde(default, deserialize_with = "null_default")]
        id: String,
        #[serde(default, deserialize_with = "null_default")]
        name: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        sort_order: i64,
        #[serde(default)]
        is_visible: Option<bool>,
        #[serde(default)]
        is_subscribed: Option<bool>,
        #[serde(default, deserialize_with = "null_default")]
        is_default: bool,
        #[serde(default)]
        my_rights: MyRights,
        #[serde(default)]
        default_alerts_with_time: Option<Box<RawValue>>,
        #[serde(default)]
        default_alerts_without_time: Option<Box<RawValue>>,
    }
    let cals: Vec<Calendar> = list
        .iter()
        .filter_map(|raw| serde_json::from_str::<Raw>(raw.get()).ok())
        .map(|c| Calendar {
            account_id: account_id.to_owned(),
            id: c.id,
            name: c.name,
            description: c.description.unwrap_or_default(),
            color: c.color.unwrap_or_default(),
            sort_order: c.sort_order,
            is_visible: true_unless_false(c.is_visible),
            is_subscribed: true_unless_false(c.is_subscribed),
            is_default: c.is_default,
            my_rights: c.my_rights,
            default_alerts_with_time: raw_text(c.default_alerts_with_time),
            default_alerts_without_time: raw_text(c.default_alerts_without_time),
        })
        .collect();
    store::replace_calendars(tx, account_id, &cals)
}

/// Go 的 `json.RawMessage` 转字符串: 缺省为空串, null 为 "null"。
fn raw_text(raw: Option<Box<RawValue>>) -> String {
    raw.map(|r| r.get().to_owned()).unwrap_or_default()
}

fn apply_address_books(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[Box<RawValue>],
) -> StoreResult<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        #[serde(default, deserialize_with = "null_default")]
        id: String,
        #[serde(default, deserialize_with = "null_default")]
        name: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        sort_order: i64,
        #[serde(default)]
        is_subscribed: Option<bool>,
        #[serde(default, deserialize_with = "null_default")]
        is_default: bool,
        #[serde(default)]
        my_rights: MyRights,
    }
    let books: Vec<AddressBook> = list
        .iter()
        .filter_map(|raw| serde_json::from_str::<Raw>(raw.get()).ok())
        .map(|b| AddressBook {
            account_id: account_id.to_owned(),
            id: b.id,
            name: b.name,
            description: b.description.unwrap_or_default(),
            sort_order: b.sort_order,
            is_subscribed: true_unless_false(b.is_subscribed),
            is_default: b.is_default,
            my_rights: b.my_rights,
        })
        .collect();
    store::replace_address_books(tx, account_id, &books)
}

fn apply_events(tx: &Transaction<'_>, account_id: &str, list: &[Box<RawValue>]) -> StoreResult<()> {
    let rows: Vec<EventRow> = list
        .iter()
        .filter_map(|raw| event_row_from(raw.get()))
        .collect();
    store::upsert_events(tx, account_id, &rows)
}

/// 把事件原文转成落库形态 (解析不了或没有 id 时为 None)。创建/修改事件后本地回写也用它。
pub fn event_row_from(raw: &str) -> Option<EventRow> {
    let e = crate::pim::parse_event(raw).ok()?;
    if e.id.is_empty() {
        return None;
    }
    // 解析不出开始时间的事件仍然落库 (可被搜索到), 只是不会出现在日程视图里。
    let (start_at, end_at) = e.span().unwrap_or((0, Some(0)));
    Some(EventRow {
        id: e.id.clone(),
        calendar_ids: e.calendar_id_list(),
        uid: e.uid.clone(),
        title: e.title.clone(),
        description: e.description.clone(),
        location: e.location(),
        start_at,
        end_at,
        all_day: e.show_without_time,
        time_zone: e.time_zone.clone().unwrap_or_default(),
        recurring: e.is_recurring(),
        status: e.status.clone(),
        raw: raw.to_owned(),
        updated_at: parse_updated(&e.updated),
    })
}

fn apply_contacts(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[Box<RawValue>],
) -> StoreResult<()> {
    let rows: Vec<ContactRow> = list
        .iter()
        .filter_map(|raw| contact_row_from(raw.get()))
        .collect();
    store::upsert_contacts(tx, account_id, &rows)
}

/// 把联系人原文转成落库形态 (解析不了或没有 id 时为 None)。
pub fn contact_row_from(raw: &str) -> Option<ContactRow> {
    #[derive(Deserialize, Default)]
    struct Media {
        #[serde(default, deserialize_with = "null_default")]
        kind: String,
    }
    #[derive(Deserialize, Default)]
    struct Extra {
        #[serde(default, deserialize_with = "null_default")]
        keywords: BTreeMap<String, bool>,
        #[serde(default, deserialize_with = "null_default")]
        media: BTreeMap<String, Option<Media>>,
    }
    let c = crate::pim::parse_card(raw).ok()?;
    if c.id.is_empty() {
        return None;
    }
    let extra: Extra = serde_json::from_str(raw).unwrap_or_default();
    // BTreeMap 按键排好序, 与 Go 排序后的结果相同。
    let keywords: Vec<String> = extra
        .keywords
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(k, _)| k)
        .collect();
    let has_photo = extra.media.values().flatten().any(|m| m.kind == "photo");
    Some(ContactRow {
        id: c.id.clone(),
        address_book_ids: c.address_book_id_list(),
        uid: c.uid.clone(),
        kind: c.kind.clone(),
        display_name: c.display_name(),
        sort_name: c.sort_name(),
        emails: c
            .email_list()
            .into_iter()
            .map(|e| ContactEmailRow {
                email: e.address,
                label: e.label,
            })
            .collect(),
        phones: c.phone_list().into_iter().map(|p| p.number).collect(),
        organization: c.organization(),
        keywords,
        has_photo,
        raw: raw.to_owned(),
        updated_at: parse_updated(&c.updated),
    })
}

fn apply_file_nodes(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[Box<RawValue>],
) -> StoreResult<()> {
    let nodes: Vec<(FileNode, String)> = list
        .iter()
        .filter_map(|raw| {
            let mut n = file_node_from(raw.get())?;
            account_id.clone_into(&mut n.account_id);
            Some((n, raw.get().to_owned()))
        })
        .collect();
    store::upsert_file_nodes(tx, account_id, &nodes)
}

/// 解析文件节点 (解析不了或没有 id 时为 None)。
pub fn file_node_from(raw: &str) -> Option<FileNode> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        #[serde(default, deserialize_with = "null_default")]
        id: String,
        #[serde(default)]
        parent_id: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        node_type: String,
        #[serde(rename = "@type", default, deserialize_with = "null_default")]
        at_type: String,
        #[serde(default)]
        blob_id: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        size: i64,
        #[serde(default, deserialize_with = "null_default")]
        name: String,
        #[serde(rename = "type", default)]
        kind: Option<String>,
        #[serde(default)]
        media_type: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        created: String,
        #[serde(default, deserialize_with = "null_default")]
        modified: String,
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        my_rights: MyRights,
    }
    let n: Raw = serde_json::from_str(raw).ok()?;
    if n.id.is_empty() {
        return None;
    }
    let blob_id = n.blob_id.unwrap_or_default();
    // 新草案 (Stalwart 1.x) 用 @type 与 mediaType, 旧草案用 nodeType 与 type, 见 filenode_schema;
    // 有的实现两者都不给, 以"没有 blob"判定目录。
    let is_directory = n.at_type == "Directory"
        || n.node_type == "directory"
        || n.node_type == "folder"
        || (n.at_type.is_empty() && n.node_type.is_empty() && blob_id.is_empty());
    Some(FileNode {
        account_id: String::new(),
        id: n.id,
        parent_id: n.parent_id.unwrap_or_default(),
        name: n.name,
        is_directory,
        content_type: n.kind.or(n.media_type).unwrap_or_default(),
        blob_id,
        size: n.size,
        created: parse_updated(&n.created),
        modified: parse_updated(&n.modified),
        role: n.role.unwrap_or_default(),
        my_rights: n.my_rights,
    })
}

/// RFC 3339 时间 → Unix 秒, 解析不了为 0。
fn parse_updated(s: &str) -> i64 {
    parse_rfc3339(s).map_or(0, |t| t.timestamp().as_second())
}

#[cfg(test)]
mod tests {
    use super::super::testing::session_with;
    use super::super::testing::syncer_with_session;
    use super::*;
    use serde_json::json;

    /// 只有邮件能力的服务器 (如经 JMAP 代理接入的 Gmail)。
    fn mail_only() -> crate::jmap::Session {
        session_with(
            json!({"g": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}}),
        )
    }

    // 只有会话里的账号明确没公布能力才算不支持; 不认识的账号照常放行。
    #[test]
    fn test_lacks() {
        let (s, _dir) = syncer_with_session(mail_only(), "");
        assert!(s.lacks("g", capability::CALENDARS));
        assert!(s.lacks("g", capability::SUBMISSION));
        assert!(!s.lacks("g", capability::MAIL));
        assert!(!s.lacks("unknown", capability::CALENDARS));
        // 还没有会话 (Go 的 nil Session) 对应这里账号表为空的会话: 离线不能藏起功能。
        let (empty, _dir) = syncer_with_session(session_with(json!({})), "");
        assert!(!empty.lacks("g", capability::CALENDARS));
    }

    // 只有账号公布了 FileNode 能力才算有文件存储; 会话里没有该账号时为否。
    #[test]
    fn test_supports_files() {
        let session = session_with(json!({
            "files": {"accountCapabilities": {"urn:ietf:params:jmap:filenode": {}}},
            "mail": {"accountCapabilities": {"urn:ietf:params:jmap:mail": {}}},
        }));
        let (s, _dir) = syncer_with_session(session, "");
        assert!(s.supports_files("files"));
        assert!(!s.supports_files("mail"));
        assert!(!s.supports_files("unknown"));
        let (empty, _dir) = syncer_with_session(session_with(json!({})), "");
        assert!(!empty.supports_files("files"));
    }

    // 服务器不再公布日历/通讯录时, 那个账号缓存里的日程与联系人连同 state 一起清掉
    // (日历不再画旧日程、提醒不再弹、联系人与补全不再列); 不在这个会话里的账号 (别的登录、会话还没恢复) 不动。
    #[tokio::test]
    async fn test_drop_pim_when_capability_gone() {
        let (s, _dir) = syncer_with_session(mail_only(), "");
        let seed = |acc: &'static str| {
            s.store
                .write(|tx| {
                    store::upsert_events(
                        tx,
                        acc,
                        &[EventRow {
                            id: "e1".into(),
                            calendar_ids: vec!["cal".into()],
                            title: "old".into(),
                            start_at: 1_700_000_000,
                            end_at: Some(1_700_003_600),
                            raw: "{}".into(),
                            ..EventRow::default()
                        }],
                    )?;
                    store::upsert_contacts(
                        tx,
                        acc,
                        &[ContactRow {
                            id: "p1".into(),
                            display_name: "old".into(),
                            raw: "{}".into(),
                            ..ContactRow::default()
                        }],
                    )?;
                    store::set_state(tx, acc, store::DataType::CalendarEvent, "s1")?;
                    store::set_state(tx, acc, store::DataType::ContactCard, "s1")
                })
                .unwrap();
        };
        seed("g");
        seed("other");

        {
            let _guard = s.mu.lock().await;
            s.sync_pim("g").await;
            s.sync_pim("other").await;
        }

        for table in [PimTable::Events, PimTable::Contacts] {
            assert!(
                s.store.objects_empty(table, "g").unwrap(),
                "{table:?} of the mail-only account not cleared"
            );
            assert!(
                !s.store.objects_empty(table, "other").unwrap(),
                "{table:?} outside the session was cleared"
            );
        }
        for dt in [store::DataType::CalendarEvent, store::DataType::ContactCard] {
            assert_eq!(s.store.state("g", dt).unwrap(), "", "{dt:?} state kept");
            assert_eq!(s.store.state("other", dt).unwrap(), "s1");
        }
    }

    // 重读会话换会话时, 能力检查同时在读。
    #[test]
    fn test_session_swap_while_reading() {
        let (s, _dir) = syncer_with_session(mail_only(), "");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..200 {
                    s.client.set_session(mail_only());
                }
            });
            for _ in 0..200 {
                assert!(s.lacks("g", capability::CALENDARS));
                assert!(!s.supports_files("g"));
                assert_eq!(s.accounts(), ["g"]);
            }
        });
    }

    #[test]
    fn test_file_node_from_typed_schema() {
        let file = file_node_from(
            r#"{"id":"f","parentId":null,"@type":"File","blobId":"b","size":3,"name":"t.json","mediaType":"application/json"}"#,
        )
        .unwrap();
        assert!(!file.is_directory);
        assert_eq!(file.content_type, "application/json");
        let dir =
            file_node_from(r#"{"id":"d","parentId":null,"@type":"Directory","name":"Notes"}"#)
                .unwrap();
        assert!(dir.is_directory);
        let legacy =
            file_node_from(r#"{"id":"l","blobId":"b","name":"x.txt","type":"text/plain"}"#)
                .unwrap();
        assert!(!legacy.is_directory);
        assert_eq!(legacy.content_type, "text/plain");
        assert!(file_node_from(r#"{"name":"no id"}"#).is_none());
    }

    #[test]
    fn test_contact_row_from() {
        let row = contact_row_from(
            r#"{"id":"c1","uid":"u","name":{"full":"Eva"},"keywords":{"b":true,"a":true,"x":false},
                "media":{"m1":{"kind":"logo"},"m2":{"kind":"photo"}},"updated":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(row.keywords, vec!["a", "b"]);
        assert!(row.has_photo);
        assert_eq!(row.updated_at, 1_767_225_600);
        assert!(contact_row_from(r#"{"uid":"no id"}"#).is_none());
    }

    #[test]
    fn test_event_row_from_without_start() {
        let row = event_row_from(r#"{"id":"e","title":"x","start":"bad"}"#).unwrap();
        assert_eq!((row.start_at, row.end_at), (0, Some(0)));
        assert!(event_row_from(r#"{"title":"no id"}"#).is_none());
    }

    #[test]
    fn test_uri_for() {
        assert_eq!(uri_for("CalendarEvent"), capability::CALENDARS);
        assert_eq!(uri_for("ContactCard"), capability::CONTACTS);
        assert_eq!(uri_for("FileNode"), capability::FILENODE);
    }
}
