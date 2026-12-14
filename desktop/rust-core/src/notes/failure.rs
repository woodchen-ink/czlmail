//! 单条同步失败: 记在那一条上 (分类、服务器原话、次数、退避), 不终止整轮。
//! 只有 temporary 会自动重试; 服务器明确拒绝的要等修改、手动重试或程序升级。

use std::{cmp::Ordering, time::Duration};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::{
    Entry, Inner, Node, NoteError, NoteResult, Service,
    error::storage,
    ids::{go_json, now_ms},
    text::lower,
};

/// `Entry.sync_error` 的取值。
pub const FAIL_TEMPORARY: &str = "temporary"; // 网络、超时、5xx、响应丢失
pub const FAIL_REJECTED: &str = "rejected"; // 服务器拒绝这次写入
pub const FAIL_FORBIDDEN: &str = "forbidden"; // 没有写权限
pub const FAIL_QUOTA: &str = "quota";
pub const FAIL_TOO_LARGE: &str = "too_large";
pub const FAIL_MISSING: &str = "missing"; // 本地附件文件不见了

/// 隐藏短暂的抖动: 暂时性失败连续出现这么多次才显示。
const VISIBLE_AFTER: i64 = 3;

/// 下载失败、本地还没有对应条目的远端文件。
#[derive(Debug, Clone, Default)]
pub(super) struct RemoteFailure {
    pub(super) vault: String,
    pub(super) node: Node,
    pub(super) kind: String,
    pub(super) detail: String,
    pub(super) attempts: i64,
    pub(super) retry_at: i64,
}

/// 没同步上的一条, 给同步按钮后面的清单。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub id: String,
    pub vault_id: String,
    pub name: String,
    pub path: String,
    pub kind: String,
    pub detail: String,
    pub attempts: i64,
    pub directory: bool,
    pub attachment: bool,
    /// 服务器上下载不下来的文件; 本地没有可以打开的东西。
    pub remote_only: bool,
}

/// 把错误归到失败类别, 另带服务器原话给详情显示。
pub(super) fn classify(err: &NoteError) -> (&'static str, String) {
    let kind = match err {
        NoteError::Rejected(_) | NoteError::Invalid => FAIL_REJECTED,
        NoteError::Forbidden => FAIL_FORBIDDEN,
        NoteError::Quota => FAIL_QUOTA,
        NoteError::TooLarge => FAIL_TOO_LARGE,
        NoteError::Storage => FAIL_MISSING,
        _ => FAIL_TEMPORARY,
    };
    (kind, err.to_string())
}

/// 暂时性失败的自动重试间隔。
pub(super) fn backoff(attempts: i64) -> Duration {
    match attempts {
        ..=1 => Duration::from_secs(5),
        2 => Duration::from_secs(30),
        3 => Duration::from_secs(120),
        _ => Duration::from_secs(600),
    }
}

pub(super) fn backoff_ms(attempts: i64) -> i64 {
    i64::try_from(backoff(attempts).as_millis()).unwrap_or(i64::MAX)
}

/// 结束整轮而不是记在某一条上的错误。(Go 版另认 ctx 取消; 这里取消就是丢弃 future。)
pub(super) fn fatal(err: &NoteError) -> bool {
    matches!(err, NoteError::Disabled)
}

/// 在 e 上记一次失败; 由调用方保存。
pub(super) fn fail(e: &mut Entry, err: &NoteError) {
    let (kind, detail) = classify(err);
    e.sync_error = kind.into();
    e.sync_detail = detail;
    e.sync_attempts += 1;
    e.sync_retry_at = 0;
    if kind == FAIL_TEMPORARY {
        e.sync_retry_at = now_ms() + backoff_ms(e.sync_attempts);
    }
}

/// 成功、修改或手动重试后忘掉上次的失败。
pub(super) fn clear_failure(e: &mut Entry) {
    e.sync_error.clear();
    e.sync_detail.clear();
    e.sync_attempts = 0;
    e.sync_retry_at = 0;
}

/// 自动轮次不再重试的失败。
pub(super) fn blocked(e: &Entry) -> bool {
    !e.sync_error.is_empty() && e.sync_error != FAIL_TEMPORARY
}

fn visible(f: &RemoteFailure) -> bool {
    f.kind != FAIL_TEMPORARY || f.attempts >= VISIBLE_AFTER
}

impl Inner {
    /// 在本机新建、还没上传就进了回收站: 只留在本机回收站, 不发给服务器; 恢复后照常新建。
    pub(super) fn local_only_trash(&self, e: &Entry) -> bool {
        e.remote_id.is_empty() && !e.uncertain && self.effectively_deleted(e)
    }

    /// 自动轮次现在或稍后是否该上传 e。
    pub(super) fn queued(&self, e: &Entry) -> bool {
        if e.status != "pending" || blocked(e) || self.local_only_trash(e) {
            return false;
        }
        e.deleted || !self.effectively_deleted(e)
    }

    /// 该告诉用户的问题, 没有时为空。
    fn problem_kind(&self, e: &Entry) -> String {
        if self.local_only_trash(e) {
            return String::new();
        }
        if e.status == "conflict" && !self.effectively_deleted(e) {
            return "conflict".into();
        }
        if blocked(e) || e.sync_error == FAIL_TEMPORARY && e.sync_attempts >= VISIBLE_AFTER {
            return e.sync_error.clone();
        }
        String::new()
    }

    /// 一个库的角标数。
    pub(super) fn problem_count(&self, vault: &str) -> i64 {
        let entries = self
            .entries
            .values()
            .filter(|e| e.vault_id == vault && !self.problem_kind(e).is_empty())
            .count();
        let remote = self
            .remote_fail
            .values()
            .filter(|f| f.vault == vault && visible(f))
            .count();
        i64::try_from(entries + remote).unwrap_or(i64::MAX)
    }
}

impl Service {
    /// 列出库里没同步上的全部条目, 严重的在前。
    pub fn problems(&self, vault: &str) -> NoteResult<Vec<Problem>> {
        let g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if !g.vaults.contains_key(vault) {
            return Err(NoteError::NotFound);
        }
        let mut out = Vec::new();
        for e in g.entries.values() {
            let kind = g.problem_kind(e);
            if e.vault_id != vault || kind.is_empty() {
                continue;
            }
            out.push(Problem {
                id: e.id.clone(),
                vault_id: vault.into(),
                name: e.name.clone(),
                path: g.folder_path(e),
                kind,
                detail: e.sync_detail.clone(),
                attempts: e.sync_attempts,
                directory: e.directory,
                attachment: e.attachment,
                remote_only: false,
            });
        }
        for f in g.remote_fail.values() {
            if f.vault != vault || !visible(f) {
                continue;
            }
            let mut p = Problem {
                vault_id: vault.into(),
                name: f.node.name.clone(),
                kind: f.kind.clone(),
                detail: f.detail.clone(),
                attempts: f.attempts,
                remote_only: true,
                ..Problem::default()
            };
            if let Some(e) = g
                .entries
                .values()
                .find(|e| e.vault_id == vault && e.remote_id == f.node.id)
            {
                p.id = e.id.clone();
                p.name = e.name.clone();
                p.path = g.folder_path(e);
                p.remote_only = false;
            }
            out.push(p);
        }
        out.sort_by(|a, b| {
            let (ta, tb) = (a.kind == FAIL_TEMPORARY, b.kind == FAIL_TEMPORARY);
            if ta != tb {
                return if tb {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            lower(&format!("{}/{}", a.path, a.name)).cmp(&lower(&format!("{}/{}", b.path, b.name)))
        });
        Ok(out)
    }

    /// 把一条失败的放回队列。
    pub fn retry(&self, vault: &str, id: &str) -> NoteResult<()> {
        let mut g = self.lock();
        let mut e = g.entry(vault, id)?;
        // 下载失败的较新远端版本按远端 id 记, 不在条目上。
        if !e.remote_id.is_empty() && g.remote_fail.remove(&e.remote_id).is_some() {
            g.notify();
        }
        if e.sync_error.is_empty() {
            return Ok(());
        }
        clear_failure(&mut e);
        g.save_entry(e)
    }

    /// 忘掉全部失败记录, 下一轮全部再试。手动同步与程序升级后首次启动用。
    pub fn retry_all(&self) -> NoteResult<()> {
        let mut g = self.lock();
        g.remote_fail.clear();
        let failed: Vec<Entry> = g
            .entries
            .values()
            .filter(|e| !e.sync_error.is_empty())
            .cloned()
            .collect();
        let changed = !failed.is_empty();
        for mut e in failed {
            clear_failure(&mut e);
            g.put("entry", &e.id, &e)?;
            g.entries.insert(e.id.clone(), e);
        }
        if changed {
            g.notify();
        }
        Ok(())
    }

    /// 第一次见到 tag (程序版本) 时执行一次 [`Service::retry_all`]: 新版本也许能发出旧版本发不出的。
    pub fn reset_failures_once(&self, tag: &str) -> NoteResult<()> {
        if tag.is_empty() {
            return Ok(());
        }
        let seen: Option<String> = {
            let g = self.lock();
            g.db.query_row(
                "SELECT value FROM records WHERE kind='meta' AND id='failureReset'",
                params![],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)
            .ok()
            .flatten()
        };
        if seen.is_some() && seen == go_json(tag).ok() {
            return Ok(());
        }
        self.retry_all()?;
        self.lock().put("meta", "failureReset", tag)
    }
}
