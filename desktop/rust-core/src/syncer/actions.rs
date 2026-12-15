//! 邮件操作一律走服务端的 Email/set, 不在本地先改。
//!
//! 本地先改再同步会引入一致性问题: 服务端可能拒绝 (权限不足、邮件已被别处删除),
//! 此时本地已经改过, 要么回滚要么留着一条与服务器不一致的记录。而 Email/set 成功后
//! 服务端会推 StateChange, 增量同步随即把结果带回来 —— 路径唯一, 没有两份真相。
//!
//! 代价是操作反馈要等一个来回。界面可以做乐观更新, 但那属于展示层的事, 本层不参与。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{SyncError, SyncResult, Syncer, keyword_value};
use crate::jmap::{Call, DataType, Request, SetError, SetResponse};
use crate::store::EmailPlacement;

/// 对每封邮件套同一种补丁的 Email/set。
pub(super) fn email_set(account: &str, ids: &[String], patch: impl Fn(&str) -> Value) -> Call {
    let mut call = Call::set(DataType::Email, account);
    for id in ids {
        call = call.update(id, patch(id));
    }
    call
}

/// /set 里第一个被拒的项 (按 id 排序), 没有时为 Ok。
pub(super) fn first_set_error(m: &BTreeMap<String, SetError>) -> SyncResult<()> {
    match m.iter().next() {
        Some((id, err)) => Err(SyncError::SetRejected {
            id: id.clone(),
            error: err.clone(),
        }),
        None => Ok(()),
    }
}

impl Syncer {
    /// 设置或清除已读标志。
    pub async fn mark_read(
        &self,
        account_id: &str,
        email_ids: &[String],
        read: bool,
    ) -> SyncResult<()> {
        self.patch_keyword(account_id, email_ids, "$seen", read)
            .await
    }

    /// 设置或清除星标。
    pub async fn mark_flagged(
        &self,
        account_id: &str,
        email_ids: &[String],
        flagged: bool,
    ) -> SyncResult<()> {
        self.patch_keyword(account_id, email_ids, "$flagged", flagged)
            .await
    }

    /// 用 JSON 补丁只改一个关键字。
    ///
    /// 走补丁而不是整体重写 keywords: 后者会把本次请求之后、服务端处理之前
    /// 由其它客户端加上的标签覆盖掉。JMAP 的补丁用 null 表示删除该键。
    pub(super) async fn patch_keyword(
        &self,
        account_id: &str,
        email_ids: &[String],
        keyword: &str,
        set: bool,
    ) -> SyncResult<()> {
        if email_ids.is_empty() {
            return Ok(());
        }
        let mut patch = Map::new();
        patch.insert(format!("keywords/{keyword}"), keyword_value(set));
        let patch = Value::Object(patch);
        let call = email_set(&self.server(account_id), email_ids, |_| patch.clone());
        self.apply_set(account_id, call).await
    }

    /// 把邮件移到目标邮箱。
    ///
    /// JMAP 里"移动"就是整体替换 mailboxIds —— 邮件与邮箱是多对多关系, 没有单独的
    /// move 操作。这里用整体替换而非补丁, 因为移动的语义本就是"只在目标邮箱里"。
    pub async fn move_emails(
        &self,
        account_id: &str,
        email_ids: &[String],
        target_mailbox_id: &str,
    ) -> SyncResult<()> {
        if email_ids.is_empty() {
            return Ok(());
        }
        if target_mailbox_id.is_empty() {
            return Err(SyncError::NoTargetMailbox);
        }
        let patch = json!({"mailboxIds": {target_mailbox_id: true}});
        let call = email_set(&self.server(account_id), email_ids, |_| patch.clone());
        self.apply_set(account_id, call).await
    }

    /// 把邮件放回 places 记下的文件夹, 并还原垃圾邮件标记, 用于撤销移动类操作。
    ///
    /// 与移动一样整体替换 mailboxIds; 关键字只动 $junk / $notjunk, 其余 (已读、星标、标签)
    /// 在撤销前后可能已被用户改过, 不能拿旧值覆盖。没有文件夹的条目跳过 ——
    /// JMAP 不允许邮件不属于任何邮箱。
    pub async fn restore(&self, account_id: &str, places: &[EmailPlacement]) -> SyncResult<()> {
        let updates = restore_updates(places);
        if updates.is_empty() {
            return Ok(());
        }
        let mut call = Call::set(DataType::Email, &self.server(account_id));
        for (id, patch) in updates {
            call = call.update(&id, patch);
        }
        self.apply_set(account_id, call).await
    }

    /// 彻底销毁邮件。
    ///
    /// 调用方应当先把邮件移入回收站, 只在用户从回收站里再次删除时才调用本方法 ——
    /// JMAP 的 destroy 不可撤销, 服务端不保留副本。
    pub async fn delete(&self, account_id: &str, email_ids: &[String]) -> SyncResult<()> {
        if email_ids.is_empty() {
            return Ok(());
        }
        let call = Call::set(DataType::Email, &self.server(account_id)).destroy(email_ids.to_vec());
        self.apply_set(account_id, call).await
    }

    /// 执行 Email/set 并把逐条失败提升为错误, 成功后同步邮件。
    pub(super) async fn apply_set(&self, account_id: &str, set: Call) -> SyncResult<()> {
        self.set_emails(set).await?;
        // 服务端已接受变更并会推送 StateChange, 但推送到达有延迟。
        // 主动同步一次邮件 (不含 PIM), 让界面刷新时读到的就是结果。
        self.sync_mail(account_id).await
    }

    /// 执行 Email/set, 不同步。
    ///
    /// Email/set 的部分失败不体现在方法错误里: 整个调用返回成功, 失败的条目落在
    /// notUpdated / notDestroyed 里。不检查这两个字段, 一次被服务端拒绝的删除
    /// 在界面上会表现为"操作成功但邮件还在"。返回的结果在部分失败时也交回 (批量操作要数成功了几条)。
    pub(super) async fn set_emails(&self, set: Call) -> SyncResult<SetResponse> {
        self.set_emails_partial(set)
            .await
            .and_then(|(res, err)| match err {
                Some(err) => Err(err),
                None => Ok(res),
            })
    }

    /// 同 [`Syncer::set_emails`], 部分失败时连同结果一起交回。
    pub(super) async fn set_emails_partial(
        &self,
        set: Call,
    ) -> SyncResult<(SetResponse, Option<SyncError>)> {
        let mut req = Request::new();
        let h = req.invoke(set);
        let resp = self.call(&req).await?;
        let res: SetResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/set"))?;
        let err = first_set_error(&res.not_updated)
            .and_then(|()| first_set_error(&res.not_destroyed))
            .and_then(|()| first_set_error(&res.not_created))
            .err();
        Ok((res, err))
    }
}

/// [`Syncer::restore`] 的 Email/set update 部分。
fn restore_updates(places: &[EmailPlacement]) -> BTreeMap<String, Value> {
    let mut updates = BTreeMap::new();
    for p in places {
        if p.id.is_empty() || p.mailbox_ids.is_empty() {
            continue;
        }
        let boxes: Map<String, Value> = p
            .mailbox_ids
            .iter()
            .map(|b| (b.clone(), Value::Bool(true)))
            .collect();
        let mut patch = Map::new();
        patch.insert("keywords/$junk".into(), keyword_value(p.junk));
        patch.insert("keywords/$notjunk".into(), keyword_value(p.not_junk));
        patch.insert("mailboxIds".into(), Value::Object(boxes));
        updates.insert(p.id.clone(), Value::Object(patch));
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    // 撤销把文件夹整体换回原来的一组, 垃圾邮件标记按原值设置或清除 (JSON 里是 null),
    // 其余关键字不碰; 没有文件夹的条目跳过。
    #[test]
    fn test_restore_updates() {
        let got = restore_updates(&[
            EmailPlacement {
                id: "a".into(),
                mailbox_ids: vec!["inbox".into(), "work".into()],
                not_junk: true,
                ..EmailPlacement::default()
            },
            EmailPlacement {
                id: "b".into(),
                mailbox_ids: vec!["junk".into()],
                junk: true,
                ..EmailPlacement::default()
            },
            EmailPlacement {
                id: "c".into(),
                ..EmailPlacement::default()
            },
        ]);
        let want = r#"{"a":{"keywords/$junk":null,"keywords/$notjunk":true,"mailboxIds":{"inbox":true,"work":true}},"b":{"keywords/$junk":true,"keywords/$notjunk":null,"mailboxIds":{"junk":true}}}"#;
        assert_eq!(serde_json::to_string(&got).unwrap(), want);
    }

    #[test]
    fn test_first_set_error() {
        assert!(first_set_error(&BTreeMap::new()).is_ok());
        let err: SetError =
            serde_json::from_str(r#"{"type":"forbidden","description":"read-only"}"#).unwrap();
        let m = BTreeMap::from([("e3".to_owned(), err)]);
        let got = first_set_error(&m).unwrap_err();
        assert_eq!(got.code(), 1103);
        assert_eq!(got.to_string(), "set rejected for e3: forbidden: read-only");
    }
}
