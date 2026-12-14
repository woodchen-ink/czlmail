//! 删除本地有、服务器上已不存在的邮件。

use std::collections::HashSet;

use super::page::email_query;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{QueryResponse, Request};
use crate::store;

/// 每次 Email/query 取回的 id 数。只取 id, 单页几十 KB。
const RECONCILE_PAGE: u64 = 5000;

impl Syncer {
    /// 删除本地有、服务器上已不存在的邮件, 返回删掉的封数。
    ///
    /// 平时靠 Email/changes 的 destroyed 列表同步删除; 但离线太久、服务器已回收旧 state
    /// (cannotCalculateChanges) 时只能重新引导, 引导只拉最新一批, 这期间在别处删掉的邮件
    /// 永远不会出现在任何增量里, 必须拿服务器的完整 id 集合对账。
    /// 服务器 id 没有取全 (翻页中途出错或数量对不上) 时不删任何东西。
    pub async fn reconcile_emails(&self, account_id: &str) -> SyncResult<usize> {
        let sid = self.server(account_id);
        let mut server = HashSet::new();
        let mut position = 0u64;
        let total = loop {
            let mut req = Request::new();
            let h = req.invoke(email_query(&sid, None, position, RECONCILE_PAGE, true));
            let resp = self.call(&req).await?;
            let got: QueryResponse = resp
                .get(&h)
                .map_err(|_| SyncError::Unhandled("unexpected response to Email/query"))?;
            let total = got.total.unwrap_or(0);
            position += got.ids.len() as u64;
            let empty = got.ids.is_empty();
            server.extend(got.ids);
            if empty || position >= total {
                break total;
            }
        };
        if (server.len() as u64) < total {
            tracing::warn!(account = %account_id, got = server.len(), total, "reconcile skipped: incomplete server id list");
            return Ok(0);
        }

        let account = account_id.to_owned();
        let local = self.read(move |st| st.local_email_ids(&account)).await?;
        let gone: Vec<String> = local
            .into_iter()
            .filter(|id| !server.contains(id))
            .collect();
        if gone.is_empty() {
            return Ok(0);
        }
        let n = gone.len();
        let account = account_id.to_owned();
        self.write(move |tx| store::delete_emails(tx, &account, &gone))
            .await?;
        tracing::info!(account = %account_id, removed = n, "reconciled emails deleted on server");
        Ok(n)
    }
}
