//! 整个文件夹的批量操作: 标记为已读、清空。
//!
//! 都在服务端按 Email/query 分批取 id 再 Email/set, 不依赖本地缓存 ——
//! 本地只有最近一段邮件, 按本地 id 操作会漏掉窗口之外的。
//! 每批处理完的邮件不再满足查询条件, 所以每次都从 position 0 取。

use serde_json::{Value, json};

use super::actions::email_set;
use super::page::email_query;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Call, DataType, QueryResponse, Request};

/// 单次 Email/set 的条数上限。
const BULK_BATCH: usize = 500;

impl Syncer {
    /// 把文件夹里全部未读邮件标为已读, 返回处理的封数。
    pub async fn mark_mailbox_read(&self, account_id: &str, mailbox_id: &str) -> SyncResult<u64> {
        let sid = self.server(account_id);
        let filter = json!({"inMailbox": mailbox_id, "notKeyword": "$seen"});
        let (n, err) = self
            .bulk_mailbox(&sid, filter, |ids| {
                email_set(&sid, ids, |_| json!({"keywords/$seen": true}))
            })
            .await;
        self.finish_bulk(account_id, n, err).await.map(|()| n)
    }

    /// 彻底删除文件夹里的全部邮件 (与 Bulwark 相同, 不经回收站), 返回删除的封数。
    pub async fn empty_mailbox(&self, account_id: &str, mailbox_id: &str) -> SyncResult<u64> {
        let sid = self.server(account_id);
        let filter = json!({"inMailbox": mailbox_id});
        let (n, err) = self
            .bulk_mailbox(&sid, filter, |ids| {
                Call::set(DataType::Email, &sid).destroy(ids.to_vec())
            })
            .await;
        self.finish_bulk(account_id, n, err).await.map(|()| n)
    }

    /// 反复取满足 filter 的前一批 id 交给 build 生成的 Email/set, 直到取空。
    /// 某批一条都没处理成功 (权限不足等) 时停止, 避免在同一批 id 上死循环。
    /// 返回处理的封数与遇到的错误 (出错前已处理的照样计数)。
    async fn bulk_mailbox(
        &self,
        sid: &str,
        filter: Value,
        build: impl Fn(&[String]) -> Call,
    ) -> (u64, Option<SyncError>) {
        let batch = BULK_BATCH.min(self.max_objects_in_get);
        let mut total = 0;
        loop {
            let mut req = Request::new();
            let h = req.invoke(email_query(
                sid,
                Some(filter.clone()),
                0,
                batch as u64,
                false,
            ));
            let resp = match self.call(&req).await {
                Ok(resp) => resp,
                Err(err) => return (total, Some(err)),
            };
            let q: QueryResponse = match resp.get(&h) {
                Ok(q) => q,
                Err(_) => {
                    return (
                        total,
                        Some(SyncError::Unhandled("unexpected response to Email/query")),
                    );
                }
            };
            if q.ids.is_empty() {
                return (total, None);
            }

            let (done, err) = match self.set_emails_partial(build(&q.ids)).await {
                Ok((res, err)) => ((res.updated.len() + res.destroyed.len()) as u64, err),
                Err(err) => (0, Some(err)),
            };
            total += done;
            if err.is_some() {
                return (total, err);
            }
            if done == 0 || q.ids.len() < batch {
                return (total, None);
            }
        }
    }

    /// 处理过邮件时同步一次, 同步失败不掩盖操作本身的错误。
    async fn finish_bulk(
        &self,
        account_id: &str,
        n: u64,
        err: Option<SyncError>,
    ) -> SyncResult<()> {
        let mut err = err;
        if n > 0
            && let Err(serr) = self.sync_mail(account_id).await
            && err.is_none()
        {
            err = Some(serr);
        }
        match err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}
