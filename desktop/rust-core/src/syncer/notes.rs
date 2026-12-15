//! 笔记库的远端: 个人网盘 FileNode 的条件读写 (对应 Go 版 `syncer/notes.go` 与 `desktop/notes.go` 的 noteRemote)。

use std::collections::HashSet;

use async_trait::async_trait;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::filenode_schema::{Creates, Updates, adapt_file_node_write, rejects_file_schema};
use super::pim::{file_node_from, pim_get};
use super::pim_write::pim_set;
use super::{SyncError, SyncResult, Syncer, lock};
use crate::capability::{FEATURE_FILES, UnsupportedError};
use crate::jmap::{
    Call, ChangesResponse, DataType, GetResponse, JmapError, QueryResponse, Request, SetResponse,
    capability, method_error,
};
use crate::notes::{Changer, Delta, Inspector, Node, NoteError, NoteResult, Remote, Snapshot};
use crate::store::FileNode;

/// 缓存层的文件节点 → 笔记的远端节点 (时间换成毫秒)。
fn to_note_node(n: FileNode, with_times: bool) -> Node {
    Node {
        id: n.id,
        parent_id: n.parent_id,
        name: n.name,
        directory: n.is_directory,
        blob_id: n.blob_id,
        kind: n.content_type,
        size: n.size,
        created: if with_times { n.created * 1000 } else { 0 },
        modified: if with_times { n.modified * 1000 } else { 0 },
    }
}

fn parse_nodes(raw: &[Box<RawValue>], with_times: bool) -> NoteResult<Vec<Node>> {
    raw.iter()
        .map(|data| {
            file_node_from(data.get())
                .map(|n| to_note_node(n, with_times))
                .ok_or(NoteError::Unavailable)
        })
        .collect()
}

/// 服务器拒绝写入的类型 → 笔记的错误码: 权限、配额、大小各自一类,
/// 其余 (invalidProperties 等) 是「服务器不接受这次写入」, 带上服务器的原话。
fn note_write_error(kind: &str, detail: String) -> NoteError {
    match kind {
        // 服务器一时的问题, 退避后自动重试。
        "serverFail" | "serverUnavailable" | "rateLimit" => NoteError::Unavailable,
        // 可能写进去了一部分: 按结果不明处理, 下一轮核对。
        "serverPartialFail" => NoteError::Uncertain,
        // 同名文件在读与写之间出现了: 刷新视图后由拉取配对, 不是这条记录的错。
        "alreadyExists" => NoteError::StateChanged,
        "forbidden" | "accountReadOnly" => NoteError::Forbidden,
        "overQuota" => NoteError::Quota,
        "tooLarge" | "requestTooLarge" => NoteError::TooLarge,
        _ => NoteError::Rejected(detail),
    }
}

impl Syncer {
    /// 读一份一致的、完整的 FileNode 视图, 不信缓存里可能过时的元数据。
    pub async fn file_snapshot(&self, account: &str) -> SyncResult<Snapshot> {
        // 服务器明确没有文件存储时报 2280, 笔记库显示「服务器不支持」而不是「离线」; 会话里没有这个账号时仍按离线处理。
        if self.lacks(account, capability::FILENODE) {
            return Err(UnsupportedError::new(FEATURE_FILES).into());
        }
        if !self.supports_files(account) {
            return Err(NoteError::Unavailable.into());
        }
        let state = self.file_state(account).await?;
        let sid = self.server(account);
        let mut ids: Vec<String> = Vec::new();
        let mut query_state = String::new();
        loop {
            let mut req = Request::new();
            let h = req.invoke(
                Call::query(DataType::FileNode, &sid)
                    .position(ids.len() as i64)
                    .limit(500)
                    .calculate_total(true),
            );
            let resp = self.call(&req).await.map_err(|_| NoteError::Unavailable)?;
            if resp.invocations().count() != 1 {
                return Err(NoteError::Unavailable.into());
            }
            let q: QueryResponse = resp.get(&h).map_err(|_| NoteError::Unavailable)?;
            if !query_state.is_empty() && q.query_state != query_state {
                return Err(NoteError::StateChanged.into());
            }
            query_state = q.query_state;
            let page_empty = q.ids.is_empty();
            ids.extend(q.ids);
            let total = q.total.unwrap_or(0);
            if page_empty || (total > 0 && ids.len() as u64 >= total) {
                break;
            }
            if ids.len() > 100_000 {
                return Err(NoteError::Invalid.into());
            }
        }
        let raw = self
            .get_pim(account, DataType::FileNode, &ids)
            .await
            .map_err(|_| NoteError::Unavailable)?;
        let nodes = parse_nodes(&raw, true)?;
        let after = self.file_state(account).await?;
        if after != state {
            return Err(NoteError::StateChanged.into());
        }
        Ok(Snapshot { state, nodes })
    }

    /// 取 since 之后变过的 FileNode: 每分钟的对账不必重新列出整个网盘。
    /// state 被服务器回收 (cannotCalculateChanges) 等任何失败都报 Unavailable, 调用方退回整表快照。
    pub async fn file_changes(&self, account: &str, since: &str) -> NoteResult<Delta> {
        let mut out = Delta {
            state: since.to_owned(),
            ..Delta::default()
        };
        let mut touched: Vec<String> = Vec::new();
        let mut touched_set = HashSet::new();
        loop {
            let mut req = Request::new();
            let h = req.invoke(Call::changes(
                DataType::FileNode,
                &self.server(account),
                &out.state,
                Some(self.max_objects_in_get as u64),
            ));
            let resp = self.call(&req).await.map_err(|_| NoteError::Unavailable)?;
            if resp.invocations().count() != 1 {
                return Err(NoteError::Unavailable);
            }
            let ch: ChangesResponse = resp.get(&h).map_err(|_| NoteError::Unavailable)?;
            if ch.new_state.is_empty() {
                return Err(NoteError::Unavailable);
            }
            for id in ch.created.iter().chain(&ch.updated) {
                if touched_set.insert(id.clone()) {
                    touched.push(id.clone());
                }
            }
            for id in ch.destroyed {
                if touched_set.remove(&id) {
                    touched.retain(|t| *t != id);
                }
                out.destroyed.push(id);
            }
            out.state = ch.new_state;
            if !ch.has_more_changes {
                break;
            }
        }
        if touched.is_empty() {
            return Ok(out);
        }
        let raw = self
            .get_pim(account, DataType::FileNode, &touched)
            .await
            .map_err(|_| NoteError::Unavailable)?;
        out.changed = parse_nodes(&raw, true)?;
        // 变更里报了却取不到: 可能刚被删, 也可能是服务器少返回了。分不清就不猜, 让调用方退回全量快照,
        // 否则一篇已同步的笔记会被当成「远端已删除」。
        let seen: HashSet<&str> = out.changed.iter().map(|n| n.id.as_str()).collect();
        if touched.iter().any(|id| !seen.contains(id.as_str())) {
            return Err(NoteError::Unavailable);
        }
        Ok(out)
    }

    /// 账号级的 FileNode state, 网盘里一个对象都没有时也取得到。
    pub(super) async fn file_state(&self, account: &str) -> SyncResult<String> {
        let mut req = Request::new();
        let h = req.invoke(pim_get(
            DataType::FileNode,
            &self.server(account),
            Some(Vec::new()),
        ));
        let resp = self.call(&req).await.map_err(|_| NoteError::Unavailable)?;
        if resp.invocations().count() != 1 {
            return Err(NoteError::Unavailable.into());
        }
        let get: GetResponse<Box<RawValue>> = resp.get(&h).map_err(|_| NoteError::Unavailable)?;
        if get.state.is_empty() {
            return Err(NoteError::Unavailable.into());
        }
        Ok(get.state)
    }

    /// 用一个格式正常、与当前不同的 state 且不带任何改动探测条件写入。
    /// Stalwart 可能接受合法 state 的后缀, 拼接不算"不同的 state"。不支持的 state 格式在真正改笔记前就失败。
    async fn verify_file_conditions(&self, account: &str) -> SyncResult<()> {
        if lock(&self.file_cas).contains(account) {
            return Ok(());
        }
        let state = self.file_state(account).await?;
        match self.probe_if_in_state(account, &state).await {
            Err(err) if err.method_error_type() == Some(method_error::STATE_MISMATCH) => {
                lock(&self.file_cas).insert(account.to_owned());
                Ok(())
            }
            _ => Err(NoteError::Unavailable.into()),
        }
    }

    /// 读一个目标对象与当前 state, 供条件写入用。`id` 为空时只取 state。
    pub async fn inspect_file(&self, account: &str, id: &str) -> NoteResult<Snapshot> {
        let ids = if id.is_empty() {
            Vec::new()
        } else {
            vec![id.to_owned()]
        };
        let mut req = Request::new();
        let h = req.invoke(pim_get(
            DataType::FileNode,
            &self.server(account),
            Some(ids),
        ));
        let resp = self.call(&req).await.map_err(|_| NoteError::Unavailable)?;
        if resp.invocations().count() != 1 {
            return Err(NoteError::Unavailable);
        }
        let got: GetResponse<Box<RawValue>> = resp.get(&h).map_err(|_| NoteError::Unavailable)?;
        if got.state.is_empty() {
            return Err(NoteError::Unavailable);
        }
        Ok(Snapshot {
            state: got.state,
            nodes: parse_nodes(&got.list, false)?,
        })
    }

    /// 发一次带 ifInState 的 FileNode/set, 对象按 `typed` 指定的写法改写。
    async fn set_file_once(
        &self,
        account: &str,
        state: &str,
        typed: bool,
        create: &Creates,
        update: &Updates,
    ) -> SyncResult<SetResponse> {
        let (c, u) = adapt_file_node_write(typed, create, update);
        let mut extra = Map::new();
        extra.insert("ifInState".into(), Value::String(state.to_owned()));
        let mut req = Request::new();
        let h = req.invoke(pim_set(
            DataType::FileNode,
            &self.server(account),
            &c,
            &u,
            &[],
            &extra,
        ));
        let resp = self.call(&req).await?;
        if resp.invocations().count() != 1 {
            return Err(SyncError::Unhandled("unexpected response to FileNode/set"));
        }
        resp.get(&h).map_err(SyncError::Request)
    }

    /// 以 `state` 为前提创建 (`id` 为空) 或修改一个节点。条件写入不被支持或被拒时绝不悄悄退回无条件写入。
    pub async fn set_file_conditional(
        &self,
        account: &str,
        state: &str,
        id: &str,
        n: Node,
    ) -> SyncResult<Node> {
        self.verify_file_conditions(account).await?;
        if state.is_empty() {
            return Err(NoteError::Invalid.into());
        }
        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(n.name.clone()));
        obj.insert(
            "parentId".into(),
            if n.parent_id.is_empty() {
                Value::Null
            } else {
                Value::String(n.parent_id.clone())
            },
        );
        // 已有文件不带 blobId: 只改名 / 移动, 正文沿用服务器上那一份。
        if !n.directory && (id.is_empty() || !n.blob_id.is_empty()) {
            obj.insert("blobId".into(), Value::String(n.blob_id.clone()));
            obj.insert("type".into(), Value::String(n.kind.clone()));
        }
        let (mut create, mut update) = (Creates::new(), Updates::new());
        if id.is_empty() {
            create.insert("note".into(), Value::Object(obj));
        } else {
            update.insert(id.to_owned(), obj);
        }
        let typed = self.file_schema_typed(account).await;
        let mut result = self
            .set_file_once(account, state, typed, &create, &update)
            .await;
        // 写法猜错被拒时换另一种重试一次; 被拒的写入不改变 state, ifInState 仍然成立。
        if let Ok(set) = &result
            && rejects_file_schema(set.first_error().map(|(_, e)| e))
            && let Ok(retry) = self
                .set_file_once(account, state, !typed, &create, &update)
                .await
        {
            if retry.is_complete() {
                self.remember_file_schema(account, !typed);
            }
            result = Ok(retry);
        }
        let set = match result {
            Ok(set) => set,
            // stateMismatch 是账号级的: 网盘里别的文件变了也会撞上, 不是这篇笔记的冲突。
            Err(SyncError::Method(me)) if me.kind == method_error::STATE_MISMATCH => {
                return Err(NoteError::StateChanged.into());
            }
            Err(SyncError::Method(me)) => {
                return Err(note_write_error(&me.kind, me.kind.clone()).into());
            }
            Err(_) => return Err(NoteError::Uncertain.into()),
        };
        if let Some((_, err)) = set.first_error() {
            // 带上服务器给的原因 (类型与描述), 界面的「详情」与日志靠它排查。
            return Err(note_write_error(&err.error_type, err.to_string()).into());
        }
        let mut n = n;
        if id.is_empty() {
            match set.created_id("note") {
                Some(created) if !created.is_empty() => created.clone_into(&mut n.id),
                _ => return Err(NoteError::Uncertain.into()),
            }
        } else {
            id.clone_into(&mut n.id);
        }
        // 文件的元数据变化同样让普通的「文件」模块看到。
        self.resync_pim(account, "FileNode").await;
        // 返回服务器上持久的 blob id, 而不是上传时的临时 id。
        if let Ok(latest) = self.inspect_file(account, &n.id).await
            && latest.state == set.new_state
            && latest.nodes.len() == 1
            && let Some(node) = latest.nodes.into_iter().next()
            && node.id == n.id
        {
            n = node;
        }
        Ok(n)
    }
}

/// 同步器错误 → 笔记错误: 笔记模块只认自己的码。
fn as_note_error(err: SyncError) -> NoteError {
    match err {
        SyncError::Note(e) => e,
        // 服务器明确没有文件存储: 笔记库显示「服务器不支持」(2280), 不按离线 (2205) 处理。
        SyncError::Unsupported(e) => NoteError::Unsupported(e),
        other => {
            tracing::warn!(error = %other, "notes remote");
            NoteError::Unavailable
        }
    }
}

#[async_trait]
impl Remote for Syncer {
    async fn snapshot(&self, account: &str) -> NoteResult<Snapshot> {
        self.file_snapshot(account).await.map_err(as_note_error)
    }

    /// 读到上限就停, 超过时报 TooLarge, 不把不受信任的内容整个读进内存。
    async fn download(&self, account: &str, blob: &str, limit: usize) -> NoteResult<Vec<u8>> {
        let read = async {
            self.client
                .download(&self.server(account), blob, Some(limit as u64))
                .await?
                .bytes()
                .await
        };
        match read.await {
            Ok(data) => Ok(data),
            Err(JmapError::TooLarge { .. }) => Err(NoteError::TooLarge),
            Err(_) => Err(NoteError::Unavailable),
        }
    }

    /// 超过服务器公布的上传上限时不发请求。
    async fn upload(&self, account: &str, data: &[u8]) -> NoteResult<String> {
        let limit = self.max_upload_bytes();
        if limit > 0 && data.len() as u64 > limit {
            return Err(NoteError::TooLarge);
        }
        self.upload_blob(account, "", data.to_vec())
            .await
            .map(|up| up.blob_id)
            .map_err(|_| NoteError::Unavailable)
    }

    async fn set(&self, account: &str, state: &str, id: &str, node: Node) -> NoteResult<Node> {
        self.set_file_conditional(account, state, id, node)
            .await
            .map_err(as_note_error)
    }

    fn changer(&self) -> Option<&dyn Changer> {
        Some(self)
    }

    fn inspector(&self) -> Option<&dyn Inspector> {
        Some(self)
    }
}

#[async_trait]
impl Changer for Syncer {
    async fn changes(&self, account: &str, since: &str) -> NoteResult<Delta> {
        self.file_changes(account, since).await
    }
}

#[async_trait]
impl Inspector for Syncer {
    async fn inspect(&self, account: &str, id: &str) -> NoteResult<Snapshot> {
        self.inspect_file(account, id).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{fake_server, session_at, session_with, syncer_with_session};
    use super::*;
    use serde_json::json;

    // 探测拒绝被忽略的前提, 且从不改动真实对象。
    #[tokio::test]
    async fn test_file_condition_probe() {
        for enforced in [true, false] {
            let (base, fake) = fake_server(
                move |name, args| {
                    if name == "FileNode/get" {
                        return (name.into(), json!({"accountId": "c", "state": "s3wmac", "list": [], "notFound": []}));
                    }
                    assert_eq!(args["ifInState"], "n", "unsafe probe: {args}");
                    assert!(args.get("create").is_none() && args.get("update").is_none() && args.get("destroy").is_none(), "unsafe probe: {args}");
                    if enforced {
                        ("error".into(), json!({"type": "stateMismatch"}))
                    } else {
                        (name.into(), json!({"accountId": "c", "oldState": "s3wmac", "newState": "s3wmac"}))
                    }
                },
                axum::Router::new(),
            )
            .await;
            let (s, _dir) = syncer_with_session(
                session_at(
                    &base,
                    json!({"c": {"accountCapabilities": {"urn:ietf:params:jmap:filenode": {}}}}),
                ),
                "",
            );
            let result = s.verify_file_conditions("c").await;
            if enforced {
                result.unwrap();
            } else {
                match result {
                    Err(SyncError::Note(NoteError::Unavailable)) => {}
                    other => panic!("ignored condition was allowed: {other:?}"),
                }
            }
            let probes = fake.names().iter().filter(|n| *n == "FileNode/set").count();
            assert_eq!(probes, 1, "probe count");
        }
    }

    // 服务器拒绝写入时按类型归类: 只有权限类才是「无权写入」。
    #[test]
    fn test_note_write_error() {
        for (kind, want) in [
            ("invalidProperties", NoteError::Rejected(String::new())),
            ("", NoteError::Rejected(String::new())),
            ("forbidden", NoteError::Forbidden),
            ("overQuota", NoteError::Quota),
            ("tooLarge", NoteError::TooLarge),
            ("serverFail", NoteError::Unavailable),
            ("rateLimit", NoteError::Unavailable),
            ("serverPartialFail", NoteError::Uncertain),
            ("alreadyExists", NoteError::StateChanged),
        ] {
            assert_eq!(note_write_error(kind, String::new()), want, "{kind:?}");
        }
    }

    // 笔记库所在账号明确没有文件存储时报 2280 (服务器不支持), 会话里没有该账号时仍是离线 (2205)。
    #[tokio::test]
    async fn test_notes_without_file_storage() {
        let (s, _dir) = syncer_with_session(
            session_with(
                json!({"g": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}}),
            ),
            "",
        );
        assert_eq!(s.file_snapshot("g").await.unwrap_err().code(), 2280);
        // 经笔记的远端接口也保持 2280, 不降成 2205。
        let err = Remote::snapshot(&s, "g").await.unwrap_err();
        assert_eq!(err.code(), 2280, "{err}");
        let (empty, _dir) = syncer_with_session(session_with(json!({})), "");
        match empty.file_snapshot("g").await {
            Err(SyncError::Note(NoteError::Unavailable)) => {}
            other => panic!("no session: {other:?}"),
        }
    }
}
