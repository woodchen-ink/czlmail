//! 邮件原文的下载与导入, 以及按关键字的批量修改。

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::actions::{email_set, first_set_error};
use super::page::email_query;
use super::{SyncError, SyncResult, Syncer, keyword_value};
use crate::jmap::{
    Call, Comparator, DataType, GetResponse, ImportResponse, JmapError, QueryResponse, Request,
};

/// 导出整个文件夹时每轮取的邮件数, 还会按 maxObjectsInGet 再收窄。
const EXPORT_BATCH: usize = 500;

/// 导出时要的一封邮件: 原文的 blob 与起文件名用的主题、收件时间。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MessageRef {
    pub id: String,
    pub blob_id: String,
    pub subject: String,
    pub received_at: Option<Timestamp>,
}

/// 单封原始邮件读入内存的上限。
///
/// 查看源码与导出都要拿到完整 RFC 5322 原文。服务器的附件上限是 50 MB 量级,
/// 不设上限的话一封带大附件的邮件会整个载入内存再丢给前端渲染成文本。
const MAX_RAW_MESSAGE_BYTES: u64 = 64 << 20;

impl Syncer {
    /// 下载邮件原文 (message/rfc822)。
    pub async fn raw_message(&self, account_id: &str, blob_id: &str) -> SyncResult<Vec<u8>> {
        if blob_id.is_empty() {
            return Err(SyncError::NoBlobId);
        }
        // 超限时报错而不是静默截断 —— 截断的 .eml 导出后看起来像个正常文件,
        // 实际缺了附件尾部, 这种损坏最难被发现。
        let read = async {
            self.client
                .download(
                    &self.server(account_id),
                    blob_id,
                    Some(MAX_RAW_MESSAGE_BYTES),
                )
                .await?
                .bytes()
                .await
        };
        match read.await {
            Ok(data) => Ok(data),
            Err(JmapError::TooLarge { .. }) => {
                Err(SyncError::MessageTooLarge(MAX_RAW_MESSAGE_BYTES >> 20))
            }
            Err(source) => Err(SyncError::Blob {
                what: "download message",
                source,
            }),
        }
    }

    /// 文件夹在服务端的全部邮件 (按收件时间从旧到新), 供导出; 不依赖本地缓存 ——
    /// 本地只有最近一段邮件。导出期间有邮件进出时, 以每批取到的为准。
    pub async fn mailbox_message_refs(
        &self,
        account_id: &str,
        mailbox_id: &str,
    ) -> SyncResult<Vec<MessageRef>> {
        let sid = self.server(account_id);
        let batch = EXPORT_BATCH.min(self.max_objects_in_get.max(1));
        let mut out: Vec<MessageRef> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        loop {
            let mut req = Request::new();
            let q = req.invoke(
                email_query(
                    &sid,
                    Some(json!({"inMailbox": mailbox_id})),
                    out.len() as u64,
                    batch as u64,
                    false,
                )
                .sort([Comparator::asc("receivedAt")]),
            );
            let g = req.invoke(
                Call::get(DataType::Email, &sid)
                    .ids_ref(q.ids())
                    .properties(["id", "blobId", "subject", "receivedAt"]),
            );
            let resp = self.call(&req).await?;
            let ids: QueryResponse = resp
                .get(&q)
                .map_err(|_| SyncError::Unhandled("unexpected response to Email/query"))?;
            if ids.ids.is_empty() {
                break;
            }
            let got: GetResponse<MessageRef> = resp
                .get(&g)
                .map_err(|_| SyncError::Unhandled("unexpected response to Email/get"))?;
            // 按 query 的顺序排, Email/get 不保证顺序。
            let mut by_id: std::collections::HashMap<String, MessageRef> =
                got.list.into_iter().map(|m| (m.id.clone(), m)).collect();
            // 一直取到服务器给不出新的为止, 不按"这一批不满"收尾: 服务器单次查询的上限可以比 batch 小
            // (RFC 8620 允许它把 limit 收窄), 那样第一批就不满, 后面的邮件会被悄悄漏掉。
            // 一批里一封新的都没有 (服务器不认 position) 时也停下, 免得原地打转。
            let mut fresh = false;
            for id in ids.ids {
                fresh |= seen.insert(id.clone());
                // 查询与取回之间被删掉的跳过, 但位置仍要前进。
                out.push(by_id.remove(&id).unwrap_or(MessageRef {
                    id,
                    ..Default::default()
                }));
            }
            if !fresh {
                break;
            }
        }
        out.retain(|m| !m.blob_id.is_empty());
        Ok(out)
    }

    /// 把一封 RFC 5322 原文导入到指定邮箱。
    ///
    /// 走 Email/import 而不是 Email/set: import 让服务器按原文解析出完整结构,
    /// 保留原始的头部、编码与附件; set 需要客户端自己拆 MIME, 必然丢信息。
    pub async fn import_message(
        &self,
        account_id: &str,
        mailbox_id: &str,
        raw: Vec<u8>,
        received_at: Option<Timestamp>,
    ) -> SyncResult<()> {
        let up = self
            .upload(account_id, "message/rfc822", raw, "upload message")
            .await?;

        // 导入的是历史邮件, 默认标记已读, 否则一次导入几百封会让未读数暴涨。
        let mut item = json!({
            "blobId": up.blob_id,
            "mailboxIds": {mailbox_id: true},
            "keywords": {"$seen": true},
        });
        if let (Some(t), Some(obj)) = (received_at, item.as_object_mut()) {
            obj.insert("receivedAt".into(), Value::String(t.to_string()));
        }
        let mut emails = Map::new();
        emails.insert("imp".into(), item);
        let mut req = Request::new();
        let h = req.invoke(Call::email_import(&self.server(account_id), emails));
        let resp = self.call(&req).await?;
        let res: ImportResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/import"))?;
        first_set_error(&res.not_created)
    }

    /// 设置或清除任意关键字 (即标签)。
    pub async fn set_keyword(
        &self,
        account_id: &str,
        email_ids: &[String],
        keyword: &str,
        set: bool,
    ) -> SyncResult<()> {
        if keyword.is_empty() {
            return Err(SyncError::EmptyKeyword);
        }
        self.patch_keyword(account_id, email_ids, keyword, set)
            .await
    }

    /// 在一次请求里设或清几个关键字 (值为 true 设上, false 清除), 别的关键字不动。
    /// 待办旗标的「完成」要同时去掉 $flagged、打上 $completed, 分两次请求中途失败会两个都有或都没有。
    pub async fn set_keywords(
        &self,
        account_id: &str,
        email_ids: &[String],
        keywords: &BTreeMap<String, bool>,
    ) -> SyncResult<()> {
        if email_ids.is_empty() || keywords.is_empty() {
            return Ok(());
        }
        let mut patch = Map::new();
        for (k, on) in keywords {
            if k.is_empty() {
                return Err(SyncError::EmptyKeyword);
            }
            patch.insert(format!("keywords/{k}"), keyword_value(*on));
        }
        let patch = Value::Object(patch);
        let set = email_set(&self.server(account_id), email_ids, |_| patch.clone());
        self.apply_set(account_id, set).await
    }

    /// 把邮件移入目标邮箱并同时设置垃圾标记。
    ///
    /// $junk / $notjunk 是给服务器反垃圾学习用的信号 (RFC 8621 注册的关键字),
    /// 只移动文件夹不打标记, 服务器的过滤器学不到这次纠正。两者必须在同一个
    /// patch 里完成, 否则中途失败会留下"在垃圾箱里却标着不是垃圾"的矛盾状态。
    pub async fn mark_junk(
        &self,
        account_id: &str,
        email_ids: &[String],
        target_mailbox_id: &str,
        junk: bool,
    ) -> SyncResult<()> {
        if email_ids.is_empty() {
            return Ok(());
        }
        if target_mailbox_id.is_empty() {
            return Err(SyncError::NoTargetMailbox);
        }
        let (set, clear) = if junk {
            ("$junk", "$notjunk")
        } else {
            ("$notjunk", "$junk")
        };
        let patch = json!({
            "mailboxIds": {target_mailbox_id: true},
            format!("keywords/{set}"): true,
            format!("keywords/{clear}"): null,
        });
        let call = email_set(&self.server(account_id), email_ids, |_| patch.clone());
        self.apply_set(account_id, call).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use serde_json::json;

    use super::super::testing::{fake_server, session_at, syncer_with_session};

    // 导入的原文以 message/rfc822 上传。
    #[tokio::test]
    async fn test_import_message_uploads_rfc822() {
        let seen = Arc::new(Mutex::new(String::new()));
        let record = seen.clone();
        let upload = Router::new().route(
            "/upload/{a}/",
            post(move |headers: HeaderMap| {
                let record = record.clone();
                async move {
                    *record.lock().unwrap() = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    // 上传之后的请求不在本测试范围内
                    StatusCode::BAD_REQUEST
                }
            }),
        );
        let (base, _) = fake_server(|_, _| (String::new(), json!({})), upload).await;
        let (s, _dir) = syncer_with_session(session_at(&base, json!({})), "");
        let _ = s
            .import_message("a", "m", b"Subject: x\r\n\r\nx\r\n".to_vec(), None)
            .await;
        assert_eq!(seen.lock().unwrap().as_str(), "message/rfc822");
    }

    #[tokio::test]
    async fn test_empty_keyword_rejected() {
        let (s, _dir) = syncer_with_session(session_at("http://127.0.0.1:1", json!({})), "");
        let err = s
            .set_keyword("a", &["m".into()], "", true)
            .await
            .unwrap_err();
        assert_eq!(err.code(), 1132);
        let err = s.mark_junk("a", &["m".into()], "", true).await.unwrap_err();
        assert_eq!(err.code(), 1110);
    }
}
