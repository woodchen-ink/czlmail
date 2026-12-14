//! 冲突的比较与解决。

use std::path::Path;

use super::{
    Diff, Entry, NoteError, NoteResult, Service,
    error::storage,
    ids::{digest, digest_text, new_id},
    model::{MAX_TEXT, stamp},
};

impl Service {
    /// 尽量读实时的远端元数据; 离线时返回缓存的结果并明确标为过时。
    pub async fn compare(&self, vault: &str, id: &str) -> NoteResult<Diff> {
        let (e, account, r) = {
            let g = self.lock();
            let e = g.entry(vault, id)?;
            let account = g
                .vaults
                .get(vault)
                .map(|v| v.account_id.clone())
                .unwrap_or_default();
            (e, account, g.remote.clone())
        };
        let mut d = Diff {
            remote: e.remote.clone(),
            remote_content: e.remote_content.clone(),
            stale: true,
            local: e,
            ..Diff::default()
        };
        if d.local.status == "synced" {
            d.remote = d.local.base.clone();
            d.remote_content = d.local.content.clone();
        }
        if let Some(r) = r
            && !d.local.remote_id.is_empty()
            && let Ok(snap) = r.snapshot(&account).await
        {
            d.remote_content.clear();
            d.stale = false;
            d.remote = snap.nodes.into_iter().find(|n| n.id == d.local.remote_id);
            if let Some(remote) = &d.remote
                && !d.local.directory
                && !d.local.attachment
            {
                let data = r.download(&account, &remote.blob_id, MAX_TEXT).await?;
                d.remote_content = String::from_utf8_lossy(&data).into_owned();
            }
        }
        d.remote_version = digest(&d.remote);
        Ok(d)
    }

    /// 两边都再保护一次: 改本机内容前先存一份恢复副本。
    /// `strategy`: remote / local / both / merged (merged 用 `content`)。
    pub async fn resolve(
        &self,
        vault: &str,
        id: &str,
        revision: i64,
        remote_version: &str,
        strategy: &str,
        content: &str,
    ) -> NoteResult<Entry> {
        let d = self.compare(vault, id).await?;
        if d.stale {
            return Err(NoteError::Unavailable);
        }
        if d.remote_version != remote_version {
            return Err(NoteError::Conflict);
        }
        let mut g = self.lock();
        let mut e = g.entry(vault, id)?;
        if e.revision != revision {
            return Err(NoteError::Revision);
        }
        if e.directory || e.attachment {
            return Err(NoteError::Invalid);
        }
        let mut recovery = e.clone();
        recovery.id = new_id()?;
        recovery.remote_id.clear();
        recovery.base = None;
        recovery.base_hash.clear();
        recovery.intent = None;
        recovery.remote = None;
        recovery.uncertain = false;
        recovery.name = format!("recovery-{}-{}", &recovery.id[..8], e.name);
        recovery.status = "pending".into();
        recovery.deleted = false;
        stamp(&mut recovery);
        if !matches!(strategy, "remote" | "local" | "both" | "merged") {
            return Err(NoteError::Invalid);
        }
        if strategy == "merged" && content.len() > MAX_TEXT {
            return Err(NoteError::Invalid);
        }
        // 先提交恢复副本: 解决到一半中断最多多出一份安全副本, 不会丢东西。
        g.commit(recovery, "", "")?;
        e.base_hash = digest_text(&d.remote_content);
        e.intent = None;
        if strategy == "remote" || strategy == "both" {
            match &d.remote {
                None => {
                    e.deleted = true;
                    e.status = "remote_deleted".into();
                }
                Some(remote) => {
                    e.content = d.remote_content.clone();
                    e.name = remote.name.clone();
                    e.status = "synced".into();
                    e.base = d.remote.clone();
                    e.remote = d.remote.clone();
                    e.remote_content.clear();
                }
            }
        } else {
            if d.remote.is_none() {
                e.remote_id.clear();
            }
            e.base = d.remote.clone();
            e.remote = d.remote.clone();
            e.status = "pending".into();
            if strategy == "merged" {
                e.content = content.into();
            }
        }
        e.uncertain = false;
        stamp(&mut e);
        g.commit(e.clone(), "", "")?;
        Ok(e)
    }
}

/// 只读库目录里按内容寻址的 blob。
pub(super) fn attachment_bytes(root: &Path, e: &Entry) -> NoteResult<Vec<u8>> {
    if e.blob_key.len() != 64
        || !e
            .blob_key
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(NoteError::Storage);
    }
    std::fs::read(root.join("blobs").join(&e.blob_key)).map_err(storage)
}
