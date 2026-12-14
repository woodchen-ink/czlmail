//! 与某位联系人的往来邮件, 向服务端补齐。

use serde_json::{Value, json};

use super::mail::newest_first;
use super::page::email_query;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{QueryResponse, Request};
use crate::store::Direction;

impl Syncer {
    /// 让服务端按 `Store::emails_with` 的同一条件 (地址 + 方向) 取第 [position, position+limit) 封,
    /// 本地没有的补元数据进缓存; 返回服务端的总数。不写 state、不拿同步锁。
    /// 服务端的 from/to 条件是子串匹配, 可能多取几封, 本地查询按完整地址再筛一遍。
    pub async fn fill_correspondence_page(
        &self,
        account_id: &str,
        addresses: &[String],
        direction: Direction,
        position: u64,
        limit: u64,
    ) -> SyncResult<u64> {
        let mut conds: Vec<Value> = Vec::new();
        for raw in addresses {
            let addr = raw.trim();
            if addr.is_empty() {
                continue;
            }
            if direction != Direction::To {
                conds.push(json!({"from": addr}));
            }
            if direction != Direction::From {
                conds.push(json!({"to": addr}));
                conds.push(json!({"cc": addr}));
                conds.push(json!({"bcc": addr}));
            }
        }
        if conds.is_empty() {
            return Ok(0);
        }
        let filter = json!({"operator": "OR", "conditions": conds});
        let mut req = Request::new();
        let h = req.invoke(
            email_query(
                &self.server(account_id),
                Some(filter),
                position,
                limit,
                true,
            )
            .sort(newest_first()),
        );
        let resp = self.call(&req).await?;
        let q: QueryResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/query"))?;
        self.cache_missing(account_id, &q.ids).await?;
        Ok(q.total.unwrap_or(0))
    }
}
