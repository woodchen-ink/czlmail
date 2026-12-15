//! 日历、通讯录、文件对象的写入。

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::filenode_schema::{Creates, Updates, adapt_file_node_write, rejects_file_schema};
use super::pim::{PIM_KINDS, kind_named, uri_for};
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Call, DataType, Request, SetResponse};

/// T/set: create / update / destroy 为空时省略, extra 合入额外参数。
pub(super) fn pim_set(
    jmap_type: DataType,
    account: &str,
    create: &Creates,
    update: &Updates,
    destroy: &[String],
    extra: &Map<String, Value>,
) -> Call {
    let mut call = Call::set(jmap_type, account);
    for (key, obj) in create {
        call = call.create(key, obj.clone());
    }
    for (id, patch) in update {
        call = call.update(id, Value::Object(patch.clone()));
    }
    if !destroy.is_empty() {
        call = call.destroy(destroy.to_vec());
    }
    for (k, v) in extra {
        call = call.arg(k, v.clone());
    }
    call
}

/// /set 新建对象的服务器 id (创建 id → 服务器 id)。
pub(super) fn created_ids(set: &SetResponse) -> BTreeMap<String, String> {
    set.created
        .iter()
        .filter_map(|(key, obj)| {
            obj.get("id")
                .and_then(Value::as_str)
                .map(|id| (key.clone(), id.to_owned()))
        })
        .collect()
}

impl Syncer {
    /// 对日历、通讯录、文件对象执行一次 /set, 成功后立即增量同步该类型,
    /// 让界面不必等推送就能看到结果。返回新建对象的服务端 id (若有)。
    ///
    /// 与邮件一样不做本地乐观写入: 服务端会补全 uid、updated 等字段, 以它的结果为准。
    pub async fn set_pim(
        &self,
        account_id: &str,
        type_name: &str,
        create: &Creates,
        update: &Updates,
        destroy: &[String],
        extra: &Map<String, Value>,
    ) -> SyncResult<BTreeMap<String, String>> {
        self.require(account_id, uri_for(type_name))?;
        let jmap_type = kind_named(type_name)
            .map(|k| k.jmap_type)
            .or_else(|| DataType::from_name(type_name))
            .ok_or(SyncError::Unhandled("unknown object type"))?;
        let sid = self.server(account_id);
        let send = |c: &Creates, u: &Updates| {
            let call = pim_set(jmap_type, &sid, c, u, destroy, extra);
            async move {
                let mut req = Request::new();
                let h = req.invoke(call);
                let resp = self.call(&req).await?;
                resp.get::<SetResponse>(&h)
                    .map_err(|_| SyncError::Unhandled("unexpected response to /set"))
            }
        };
        let set = if jmap_type == DataType::FileNode {
            // 调用方按旧写法组织对象, 这里按服务器改写; 写法猜错被拒时换另一种重试一次 (被拒的写入不改变服务器状态)。
            let typed = self.file_schema_typed(account_id).await;
            let (c, u) = adapt_file_node_write(typed, create, update);
            let mut set = send(&c, &u).await?;
            if rejects_file_schema(set.first_error().map(|(_, e)| e)) {
                let (c, u) = adapt_file_node_write(!typed, create, update);
                if let Ok(retry) = send(&c, &u).await
                    && retry.is_complete()
                {
                    self.remember_file_schema(account_id, !typed);
                    set = retry;
                }
            }
            set
        } else {
            send(create, update).await?
        };
        if let Some((_, err)) = set.first_error() {
            return Err(SyncError::Rejected {
                what: format!("{type_name}/set"),
                error: err.clone(),
            });
        }
        let created = created_ids(&set);
        self.resync_pim(account_id, type_name).await;
        Ok(created)
    }

    /// 立即同步某账号的某个 PIM 类型并通知界面。
    pub async fn resync_pim(&self, account_id: &str, type_name: &str) {
        for k in PIM_KINDS.iter().filter(|k| k.type_name == type_name) {
            let result = {
                let _guard = self.mu.lock().await;
                self.sync_pim_kind(account_id, *k).await
            };
            if let Err(err) = result {
                tracing::warn!(account = %account_id, r#type = type_name, error = %err, "resync pim");
                return;
            }
            self.notify_pim(account_id, type_name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{session_with, syncer_with_session};
    use super::*;
    use serde_json::json;

    // 不支持的能力在发请求前就以 2280 拒绝 (假客户端连不上任何服务器, 真发出去会是别的错误)。
    #[tokio::test]
    async fn test_unsupported_writes_send_nothing() {
        let (s, _dir) = syncer_with_session(
            session_with(
                json!({"g": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}}),
            ),
            "",
        );
        let mut create = Creates::new();
        create.insert("x".into(), json!({}));
        for typ in ["CalendarEvent", "ContactCard", "FileNode"] {
            let err = s
                .set_pim("g", typ, &create, &Updates::new(), &[], &Map::new())
                .await
                .unwrap_err();
            assert_eq!(err.code(), 2280, "{typ}: {err}");
        }
    }

    #[test]
    fn test_pim_set_omits_empty_parts() {
        let call = pim_set(
            DataType::FileNode,
            "a",
            &Creates::new(),
            &Updates::new(),
            &[],
            &Map::from_iter([("ifInState".to_owned(), json!("n"))]),
        );
        assert_eq!(
            Value::Object(call.args().clone()),
            json!({"accountId": "a", "ifInState": "n"})
        );
    }
}
