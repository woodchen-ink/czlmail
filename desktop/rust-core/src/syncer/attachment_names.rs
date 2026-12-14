//! 给升级前缓存的邮件补附件名。

use std::collections::HashMap;

use super::mail::{EMAIL_BODY_PROPERTIES, attachment_names};
use super::wire::WireEmail;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Call, DataType, GetResponse, Request};

/// 补附件名时一次请求的封数; 只取 id 与结构树, 每封几十字节。
const ATTACHMENT_NAMES_BATCH: usize = 200;

impl Syncer {
    /// 给升级前缓存、还没有附件名的带附件邮件补上附件名, 返回补过的封数。
    /// 新同步的邮件在元数据里就带着, 这里只补历史数据; 补完一封后它不再满足筛选条件, 所以每次启动跑一遍即可。
    /// 不写 state、不拿同步锁: 只改 attachment_names 一列, 与元数据同步写的是同一个值。
    pub async fn backfill_attachment_names(&self, account_id: &str) -> SyncResult<usize> {
        let mut total = 0;
        loop {
            let account = account_id.to_owned();
            let ids = self
                .read(move |st| {
                    st.emails_missing_attachment_names(&account, ATTACHMENT_NAMES_BATCH)
                })
                .await?;
            if ids.is_empty() {
                return Ok(total);
            }
            let mut req = Request::new();
            let h = req.invoke(
                Call::get(DataType::Email, &self.server(account_id))
                    .ids(ids.clone())
                    .properties(["id", "bodyStructure"])
                    .arg("bodyProperties", EMAIL_BODY_PROPERTIES.to_vec()),
            );
            let resp = self.call(&req).await?;
            let got: GetResponse<WireEmail> = resp.get(&h).map_err(SyncError::Request)?;
            let names: HashMap<String, Vec<String>> = got
                .list
                .iter()
                .map(|e| (e.id.clone(), attachment_names(e.body_structure.as_ref())))
                .collect();
            // 服务器没返回的 (已删除) 写空数组, 否则每批都会重新查到它们, 循环停不下来。
            let account = account_id.to_owned();
            let n = ids.len();
            self.writing(move |st| st.set_attachment_names(&account, &ids, &names))
                .await?;
            total += n;
        }
    }
}
