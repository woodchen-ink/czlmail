//! 网盘里的同步文件 (模板、各类设置、附加登录) 按"读到哪个版本, 就只在网盘还是那个版本时写"更新:
//! 先让本地的网盘缓存追上服务器 ([`Syncer::catch_up_files`]), 按缓存里的内容合并, 再带 ifInState 写回
//! ([`Syncer::set_files_if_in_state`])。别的设备在这之间写过网盘, 服务器拒绝这次写入 (2176), 调用方重新追上、
//! 重新合并, 不会盖掉对方刚写的内容。ifInState 是整个网盘的版本号, 别的文件变了也会撞上。

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::filenode_schema::{Creates, Updates, adapt_file_node_write, rejects_file_schema};
use super::pim::kind_named;
use super::pim_write::{created_ids, pim_set};
use super::{SyncError, SyncResult, Syncer, lock};
use crate::jmap::{DataType, Request, SetResponse, capability, method_error, set_error};
use crate::store;

impl Syncer {
    /// 把某账号的网盘缓存增量同步到服务器当前版本, 返回缓存对应的 state。
    /// 只在缓存真的变了时通知界面: 网盘变化会触发各同步文件的合并, 合并又先调这里, 无条件通知会来回触发。
    pub async fn catch_up_files(&self, account_id: &str) -> SyncResult<String> {
        self.require(account_id, capability::FILENODE)?;
        let Some(kind) = kind_named("FileNode") else {
            return Err(SyncError::Unhandled("FileNode kind missing"));
        };
        let (before, result, after) = {
            let _guard = self.mu.lock().await;
            let before = self
                .local_state(account_id, store::DataType::FileNode)
                .await
                .unwrap_or_default();
            let result = self.sync_pim_kind(account_id, kind).await;
            let after = self
                .local_state(account_id, store::DataType::FileNode)
                .await;
            (before, result, after)
        };
        result?;
        let after = after?;
        if after != before {
            self.notify_pim(account_id, "FileNode");
        }
        Ok(after)
    }

    /// 带 ifInState 执行一次 FileNode/set, 返回新建对象的 id 与写入后的 state。
    /// 服务器确定不支持 ifInState 时退回不带条件的写入: 设置类文件逐条合并, 偶尔被覆盖下一轮会补回来, 不值得为此停掉同步。
    /// 写成功后让缓存追上, 调用方之后读缓存能看到这次写入。
    pub async fn set_files_if_in_state(
        &self,
        account_id: &str,
        state: &str,
        create: &Creates,
        update: &Updates,
    ) -> SyncResult<(BTreeMap<String, String>, String)> {
        self.require(account_id, capability::FILENODE)?;
        let mut extra = Map::new();
        if !state.is_empty() && self.supports_if_in_state(account_id).await? {
            extra.insert("ifInState".into(), Value::String(state.to_owned()));
        }
        let sid = self.server(account_id);
        let send = |typed: bool| {
            let (c, u) = adapt_file_node_write(typed, create, update);
            let call = pim_set(DataType::FileNode, &sid, &c, &u, &[], &extra);
            async move {
                let mut req = Request::new();
                let h = req.invoke(call);
                let resp = self.call(&req).await?;
                resp.get::<SetResponse>(&h)
                    .map_err(|_| SyncError::Unhandled("unexpected response to FileNode/set"))
            }
        };
        let typed = self.file_schema_typed(account_id).await;
        let mut set = match send(typed).await {
            Ok(set) => set,
            Err(err) if err.method_error_type() == Some(method_error::STATE_MISMATCH) => {
                return Err(SyncError::FilesChanged);
            }
            Err(err) => return Err(err),
        };
        if rejects_file_schema(set.first_error().map(|(_, e)| e)) {
            // 写法猜错被拒的写入不改变 state, ifInState 仍然成立。
            match send(!typed).await {
                Ok(retry) if retry.is_complete() => {
                    self.remember_file_schema(account_id, !typed);
                    set = retry;
                }
                Err(err) if err.method_error_type() == Some(method_error::STATE_MISMATCH) => {
                    return Err(SyncError::FilesChanged);
                }
                _ => {}
            }
        }
        if let Some((_, err)) = set.first_error() {
            if err.is(set_error::ALREADY_EXISTS) {
                return Err(SyncError::FilesChanged);
            }
            return Err(SyncError::Rejected {
                what: "FileNode/set".into(),
                error: err.clone(),
            });
        }
        let created = created_ids(&set);
        if let Err(err) = self.catch_up_files(account_id).await {
            tracing::warn!(account = %account_id, error = %err, "catch up files after write");
        }
        Ok((created, set.new_state))
    }

    /// 服务器是否按 ifInState 拒绝过时的写入。用一个不可能的 state 发一次空的 FileNode/set 探测:
    /// 回 stateMismatch 即支持; 照常成功说明服务器忽略了它 (确定不支持, 记下来以后不再探测);
    /// 断网、服务器出错不下结论, 返回错误, 这一轮不写 (不能因为一次探测失败就退回不带条件的写入)。
    async fn supports_if_in_state(&self, account_id: &str) -> SyncResult<bool> {
        if lock(&self.file_cas).contains(account_id) {
            return Ok(true);
        }
        if lock(&self.file_no_cas).contains(account_id) {
            return Ok(false);
        }
        let state = self.file_state(account_id).await?;
        match self.probe_if_in_state(account_id, &state).await {
            Err(err) if err.method_error_type() == Some(method_error::STATE_MISMATCH) => {
                lock(&self.file_cas).insert(account_id.to_owned());
                Ok(true)
            }
            Ok(()) => {
                tracing::warn!(account = %account_id, "server ignores ifInState; drive sync files are written unconditionally");
                lock(&self.file_no_cas).insert(account_id.to_owned());
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    /// 带一个与 `state` 不同、格式正常的 ifInState 发一次空的 FileNode/set, 不改动任何对象。
    pub(super) async fn probe_if_in_state(&self, account_id: &str, state: &str) -> SyncResult<()> {
        let probe = if state == "n" { "sae" } else { "n" };
        let mut extra = Map::new();
        extra.insert("ifInState".into(), Value::String(probe.into()));
        let mut req = Request::new();
        req.invoke(pim_set(
            DataType::FileNode,
            &self.server(account_id),
            &Creates::new(),
            &Updates::new(),
            &[],
            &extra,
        ));
        self.call(&req).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{fake_server, session_at, syncer_with_session};
    use super::*;

    // 网盘缓存追上服务器; 读与写之间别处改过网盘时报 2176, 由调用方重读重试。
    #[tokio::test]
    async fn test_catch_up_and_conditional_write() {
        let (base, fake) = fake_server(
            |name, args| {
                let out = match name {
                    "FileNode/get" if args["ids"] == json!([]) => json!({"state": "f1", "list": []}),
                    "FileNode/get" => json!({"state": "f1", "list": [
                        {"id": "n1", "parentId": null, "name": "x.json", "blobId": "b", "type": "application/json", "size": 2}]}),
                    "FileNode/query" => json!({"ids": ["n1"], "total": 1}),
                    "FileNode/set" => {
                        // 探测与真正的写入都回 stateMismatch: 支持条件写, 但网盘在这期间变了。
                        return ("error".into(), json!({"type": "stateMismatch"}));
                    }
                    other => panic!("unexpected {other}"),
                };
                (name.to_owned(), out)
            },
            axum::Router::new(),
        )
        .await;
        let (s, _dir) = syncer_with_session(
            session_at(
                &base,
                json!({"a": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:filenode": {}}}}),
            ),
            "",
        );
        assert_eq!(s.catch_up_files("a").await.unwrap(), "f1");
        let node = s.store.file_node_by_id("a", "n1").unwrap();
        assert_eq!(
            (node.name.as_str(), node.content_type.as_str()),
            ("x.json", "application/json")
        );

        let mut create = Creates::new();
        create.insert(
            "c".into(),
            json!({"name": "y.json", "parentId": null, "blobId": "b2", "type": "application/json"}),
        );
        let err = s
            .set_files_if_in_state("a", "f1", &create, &Updates::new())
            .await
            .unwrap_err();
        assert_eq!(err.code(), 2176);
        let sets: Vec<Value> = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == "FileNode/set")
            .map(|(_, a)| a.clone())
            .collect();
        assert_eq!(sets[0]["ifInState"], "n", "probe first");
        assert_eq!(sets[1]["ifInState"], "f1");
        // 缓存里的节点没有 @type: 按旧写法发送。
        assert_eq!(sets[1]["create"]["c"]["type"], "application/json");
    }
}
