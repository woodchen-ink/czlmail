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
    let d = match attempts {
        ..=1 => Duration::from_secs(5),
        2 => Duration::from_secs(30),
        3 => Duration::from_secs(120),
        _ => Duration::from_secs(600),
    };
    // 全量测试并行跑时一轮同步可能就要好几秒, 5 秒的退避会在断言「退避中不重试」之前到期;
    // 测试里拉长, 断言只看退避有没有记下与是否生效, 不依赖机器快慢。
    if cfg!(test) { d * 60 } else { d }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::notes::{
        Edit, Round,
        testing::{
            Device, FakeRemote, FlakyRemote, IncrementalRemote, must_create, must_read, must_sync,
            must_update, rounds, vault_id,
        },
    };

    fn rename(vault: &str, id: &str, revision: i64, name: &str) -> Edit {
        Edit {
            vault_id: vault.into(),
            id: id.into(),
            expected_revision: revision,
            name: name.into(),
            ..Edit::default()
        }
    }

    /// 服务器拒绝的写入钉在那一条上: 库里其余的照常上传, 这条列为问题, 在有变化前不再重试。
    #[tokio::test]
    async fn rejected_entry_does_not_block_others() {
        let (s, r, v) = Device::flaky().await;
        r.knobs().reject_name = "bad.md".into();
        let bad = must_create(&s, &v, "", "bad", "x", false);
        let good = must_create(&s, &v, "", "good", "y", false);
        rounds(&s, 4)
            .await
            .expect("a rejected entry failed the whole pass");
        assert_eq!(
            must_read(&s, &v, &good.id).status,
            "synced",
            "good note blocked"
        );
        let got = must_read(&s, &v, &bad.id);
        assert!(
            got.status == "pending"
                && got.sync_error == FAIL_REJECTED
                && got.sync_detail.contains("invalidProperties"),
            "failure not recorded: {got:?}"
        );
        assert_eq!(
            r.knobs().sets.get("bad.md"),
            Some(&1),
            "refused write retried"
        );
        let problems = s.problems(&v).unwrap();
        assert!(
            problems.len() == 1 && problems[0].id == bad.id && problems[0].kind == FAIL_REJECTED,
            "problems: {problems:?}"
        );
        let vaults = s.vaults().unwrap();
        assert!(
            vaults[0].error.is_empty() && vaults[0].problems == 1,
            "vault: {:?}",
            vaults[0]
        );
        // 修改笔记或点重试会让它重新排队。
        r.knobs().reject_name.clear();
        s.retry(&v, &bad.id).unwrap();
        let _ = rounds(&s, 2).await;
        let got = must_read(&s, &v, &bad.id);
        assert!(
            got.status == "synced" && got.sync_error.is_empty(),
            "retry did not recover: {got:?}"
        );
        let problems = s.problems(&v).unwrap();
        assert!(problems.is_empty(), "stale problems: {problems:?}");
    }

    /// 响应丢失、其实没到服务器的新建, 就再发一次。
    #[tokio::test]
    async fn lost_create_not_applied() {
        let (s, r, v) = Device::flaky().await;
        // 两篇笔记的修改时间可能相同, 先推哪篇不固定: 把丢失的写入对准 "n"。
        {
            let mut k = r.knobs();
            k.set_err = Some(NoteError::Uncertain);
            k.set_err_name = "n.md".into();
        }
        let e = must_create(&s, &v, "", "n", "x", false);
        let later = must_create(&s, &v, "", "later", "y", false);
        let _ = rounds(&s, 1).await;
        assert_eq!(
            must_read(&s, &v, &later.id).status,
            "synced",
            "lost create blocked a later note"
        );
        let got = must_read(&s, &v, &e.id);
        assert!(got.uncertain, "expected an unverified create: {got:?}");
        s.retry_all().unwrap(); // 跳过退避
        let _ = rounds(&s, 2).await;
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.status == "synced" && !got.uncertain && !got.remote_id.is_empty(),
            "not recovered: {got:?}"
        );
        let names = r.fake.names();
        assert_eq!(names.get("n.md"), Some(&1), "remote copies: {names:?}");
    }

    /// 生效了的新建按正文认领 (服务器换了 blob 名也一样), 之后输入的文字保留并上传, 不报冲突。
    #[tokio::test]
    async fn lost_create_applied() {
        let (s, r, v) = Device::flaky().await;
        {
            let mut k = r.knobs();
            k.set_err = Some(NoteError::Uncertain);
            k.apply_lost = true;
        }
        let e = must_create(&s, &v, "", "n", "sent", false);
        let _ = rounds(&s, 1).await;
        assert!(
            must_read(&s, &v, &e.id).uncertain,
            "expected an unverified create"
        );
        must_update(&s, &v, &e.id, "typed later");
        let _ = rounds(&s, 3).await;
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.status == "synced" && !got.uncertain && got.content == "typed later",
            "not adopted: {got:?}"
        );
        let names = r.fake.names();
        assert_eq!(names.get("n.md"), Some(&1), "duplicate created: {names:?}");
    }

    /// 更新也一样: 本机自己丢了响应的写入不是别人的改动。
    #[tokio::test]
    async fn lost_update_applied() {
        let (s, r, v) = Device::flaky().await;
        let e = must_create(&s, &v, "", "n", "one", false);
        let _ = rounds(&s, 2).await;
        let cur = must_update(&s, &v, &e.id, "two");
        {
            let mut k = r.knobs();
            k.set_err = Some(NoteError::Uncertain);
            k.apply_lost = true;
        }
        let _ = rounds(&s, 1).await;
        s.update(Edit {
            vault_id: v.clone(),
            id: e.id.clone(),
            expected_revision: cur.revision,
            content: "three".into(),
            ..Edit::default()
        })
        .unwrap();
        let _ = rounds(&s, 3).await;
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.status == "synced" && got.content == "three",
            "own write became {}: {got:?}",
            got.status
        );
    }

    /// 不会再上传的附件 (这里是远端已删) 不挡任何笔记。
    #[tokio::test]
    async fn stuck_attachment_does_not_block_notes() {
        let (s, r, v) = Device::flaky().await;
        let n = must_create(&s, &v, "", "n", "x", false);
        let att = s
            .add_attachment(&v, &n.id, n.revision, "a.png", b"img")
            .unwrap();
        let _ = rounds(&s, 4).await;
        let a = must_read(&s, &v, &att.entry.id);
        r.fake.destroy(&a.remote_id);
        let _ = rounds(&s, 2).await;
        let a = must_read(&s, &v, &att.entry.id);
        assert_eq!(a.status, "remote_deleted", "attachment");
        must_update(&s, &v, &n.id, "edited");
        let (round, result) = s.sync_round(false).await;
        assert!(
            result.is_ok() && round.pushed == 1,
            "round {round:?} {result:?}"
        );
        assert_eq!(
            must_read(&s, &v, &n.id).status,
            "synced",
            "note still pending"
        );
    }

    /// 读与写之间账号里别的文件变了, 在这一轮里重试。
    #[tokio::test]
    async fn state_race_is_not_a_conflict() {
        let (s, r, v) = Device::flaky().await;
        let e = must_create(&s, &v, "", "n", "x", false);
        r.knobs().set_err = Some(NoteError::StateChanged);
        rounds(&s, 1).await.unwrap();
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.status == "synced" && got.sync_error.is_empty(),
            "race surfaced: {got:?}"
        );
        let vaults = s.vaults().unwrap();
        assert!(
            vaults[0].error.is_empty(),
            "vault error {:?}",
            vaults[0].error
        );
    }

    /// 暂时性失败退避, 起初不进问题清单; 连续出现 (连接没了) 时结束这一轮, 不把其余的标成失败。
    #[tokio::test]
    async fn temporary_failure_backs_off() {
        let (s, r, v) = Device::flaky().await;
        let ids: Vec<String> = ["a", "b", "c"]
            .iter()
            .map(|name| must_create(&s, &v, "", name, "x", false).id)
            .collect();
        r.knobs().upload_err = Some(NoteError::Unavailable);
        let (round, result) = s.sync_round(false).await;
        assert_eq!(
            result,
            Err(NoteError::Unavailable),
            "expected the pass to stop"
        );
        assert_ne!(round.retry_at, 0, "no retry scheduled");
        let mut failed = 0;
        for id in &ids {
            let e = must_read(&s, &v, id);
            if e.sync_error == FAIL_TEMPORARY {
                failed += 1;
                assert!(
                    e.sync_attempts == 1 && e.sync_retry_at != 0,
                    "backoff not recorded: {e:?}"
                );
            }
        }
        assert_eq!(
            failed, 2,
            "{failed} entries marked, want the two that were tried"
        );
        let problems = s.problems(&v).unwrap();
        assert!(
            problems.is_empty(),
            "a first hiccup was reported: {problems:?}"
        );
        r.knobs().upload_err = None;
        // 退避中的不动, 没试过的那条上传。
        let _ = rounds(&s, 1).await;
        let synced = ids
            .iter()
            .filter(|id| must_read(&s, &v, id).status == "synced")
            .count();
        assert_eq!(synced, 1, "{synced} synced before the backoff ended");
        s.retry_all().unwrap();
        let _ = rounds(&s, 1).await;
        for id in &ids {
            let e = must_read(&s, &v, id);
            assert!(
                e.status == "synced" && e.sync_error.is_empty(),
                "not recovered: {e:?}"
            );
        }
    }

    /// 建不出来的目录下的子项默默等着, 不报问题; 没有进展的一轮不要求紧接着再跑。
    #[tokio::test]
    async fn children_wait_for_failed_folder() {
        let (s, r, v) = Device::flaky().await;
        r.knobs().reject_name = "box".into();
        let folder = must_create(&s, &v, "", "box", "", true);
        let child = must_create(&s, &v, &folder.id, "inside", "x", false);
        let other = must_create(&s, &v, "", "other", "y", false);
        let _ = rounds(&s, 2).await;
        assert_eq!(
            must_read(&s, &v, &other.id).status,
            "synced",
            "unrelated note blocked"
        );
        let got = must_read(&s, &v, &child.id);
        assert!(
            got.status == "pending" && got.sync_error.is_empty(),
            "child: {got:?}"
        );
        let problems = s.problems(&v).unwrap();
        assert!(
            problems.len() == 1 && problems[0].id == folder.id,
            "problems: {problems:?}"
        );
        let (round, result) = s.sync_round(false).await;
        assert!(
            result.is_ok() && !round.more && round.pushed == 0,
            "idle pass asked for more: {round:?} {result:?}"
        );
    }

    /// 上传之前就进回收站的笔记只留在本机; 恢复后上传。
    #[tokio::test]
    async fn trashed_before_upload_stays_local() {
        let (s, r, v) = Device::flaky().await;
        let e = must_create(&s, &v, "", "draft", "x", false);
        s.trash(&v, &e.id, e.revision, false).unwrap();
        let (round, result) = s.sync_round(false).await;
        assert!(
            result.is_ok() && round.pushed == 0 && !round.more,
            "round {round:?} {result:?}"
        );
        let names = r.fake.names();
        assert_eq!(names.len(), 1, "something was uploaded: {names:?}");
        let trash = s.list(&v, "", "", true).unwrap();
        assert_eq!(trash.len(), 1, "local trash: {trash:?}");
        let cur = must_read(&s, &v, &e.id);
        s.trash(&v, &e.id, cur.revision, true).unwrap();
        let _ = rounds(&s, 1).await;
        assert_eq!(must_read(&s, &v, &e.id).status, "synced", "restored note");
    }

    /// 内容没变的改名或进回收站不重新上传正文。
    #[tokio::test]
    async fn rename_keeps_remote_blob() {
        let (s, r, v) = Device::flaky().await;
        let e = must_create(&s, &v, "", "n", "body", false);
        let _ = rounds(&s, 1).await;
        let uploads = r.knobs().uploads;
        let cur = must_read(&s, &v, &e.id);
        let blob = cur
            .base
            .as_ref()
            .map(|b| b.blob_id.clone())
            .unwrap_or_default();
        s.move_entry(rename(&v, &e.id, cur.revision, "renamed.md"))
            .unwrap();
        let _ = rounds(&s, 1).await;
        let cur = must_read(&s, &v, &e.id);
        assert!(
            cur.status == "synced"
                && r.knobs().uploads == uploads
                && cur.base.as_ref().is_some_and(|b| b.blob_id == blob),
            "rename re-uploaded: uploads {uploads}->{}, {:?}",
            r.knobs().uploads,
            cur.base
        );
        s.trash(&v, &e.id, cur.revision, false).unwrap();
        let _ = rounds(&s, 2).await;
        assert_eq!(r.knobs().uploads, uploads, "trash re-uploaded the text");
        let names = r.fake.names();
        assert_eq!(
            names.get(&format!("{}--renamed.md", e.id)),
            Some(&1),
            "not in remote trash: {names:?}"
        );
    }

    /// 一个下载不下来的远端文件被报出来; 其余的照样到达。
    #[tokio::test]
    async fn pull_failure_is_isolated() {
        let r = FlakyRemote::new(FakeRemote::new());
        let a = Device::bound(r.fake.clone()).await;
        let av = vault_id(&a);
        must_create(&a, &av, "", "broken", "cannot fetch", false);
        must_create(&a, &av, "", "fine", "ok", false);
        must_sync(&a).await;
        let b = Device::bound(r.fake.clone()).await;
        b.set_remote(Some(r.clone()));
        let bv = vault_id(&b);
        r.knobs().download_fail = "cannot fetch".into();
        rounds(&b, 1)
            .await
            .expect("one bad download failed the pass");
        let list = b.list(&bv, "", "", false).unwrap();
        assert!(
            list.len() == 1 && list[0].name == "fine.md",
            "pulled: {list:?}"
        );
        b.retry_all().unwrap();
        let _ = rounds(&b, 1).await;
        r.knobs().download_fail.clear();
        b.retry_all().unwrap();
        let _ = rounds(&b, 1).await;
        let list = b.list(&bv, "", "", false).unwrap();
        assert_eq!(list.len(), 2, "after recovery: {list:?}");
        let problems = b.problems(&bv).unwrap();
        assert!(problems.is_empty(), "stale problems: {problems:?}");
    }

    /// 打在被拉取替换掉的版本上的文字变成两边都在的冲突。
    #[tokio::test]
    async fn stash_turns_stale_input_into_conflict() {
        let r = FakeRemote::new();
        let a = Device::bound(r.clone()).await;
        let b = Device::bound(r.clone()).await;
        let (av, bv) = (vault_id(&a), vault_id(&b));
        let note = must_create(&a, &av, "", "n", "first", false);
        must_sync(&a).await;
        must_sync(&b).await;
        let list = b.list(&bv, "", "", false).unwrap();
        let stale = must_read(&b, &bv, &list[0].id);
        must_update(&a, &av, &note.id, "from A");
        must_sync(&a).await;
        must_sync(&b).await;
        let typed = Edit {
            vault_id: bv.clone(),
            id: stale.id.clone(),
            expected_revision: stale.revision,
            content: "typed on B".into(),
            ..Edit::default()
        };
        assert_eq!(
            b.update(typed.clone()),
            Err(NoteError::Revision),
            "stale save"
        );
        let got = b.stash(typed).unwrap();
        assert!(
            got.status == "conflict"
                && got.content == "typed on B"
                && got.remote_content == "from A",
            "stash: {got:?}"
        );
        must_sync(&b).await;
        let got = must_read(&b, &bv, &stale.id);
        assert!(
            got.status == "conflict" && got.content == "typed on B",
            "sync disturbed the conflict: {got:?}"
        );
        let d = b.compare(&bv, &stale.id).await.unwrap();
        b.resolve(&bv, &stale.id, got.revision, &d.remote_version, "local", "")
            .await
            .unwrap();
        must_sync(&b).await;
        must_sync(&a).await;
        let an = must_read(&a, &av, &note.id);
        assert_eq!(an.content, "typed on B", "resolution did not reach A");
    }

    /// 有 Changes 时账号只整表列一次; 之后只问变了什么, 别的设备的改动照样到达。
    #[tokio::test]
    async fn incremental_rounds() {
        let base = FlakyRemote::new(FakeRemote::new());
        let a = Device::bound(base.fake.clone()).await;
        let av = vault_id(&a);
        let b = Device::bound(base.fake.clone()).await;
        b.set_remote(Some(Arc::new(IncrementalRemote(base.clone()))));
        let bv = vault_id(&b);
        let note = must_create(&a, &av, "", "n", "one", false);
        must_sync(&a).await;
        let _ = rounds(&b, 3).await;
        assert_eq!(base.knobs().snapshots, 1, "full listings, want 1");
        let list = b.list(&bv, "", "", false).unwrap();
        assert_eq!(list.len(), 1, "initial pull: {list:?}");
        must_update(&a, &av, &note.id, "two");
        must_create(&a, &av, "", "second", "new", false);
        must_sync(&a).await;
        let _ = rounds(&b, 1).await;
        assert_eq!(
            must_read(&b, &bv, &list[0].id).content,
            "two",
            "update not pulled"
        );
        let now = b.list(&bv, "", "", false).unwrap();
        assert_eq!(now.len(), 2, "new note not pulled: {now:?}");
        // 本地的改动上传, 远端的删除也能发现, 仍不整表列出。
        let mine = must_create(&b, &bv, "", "mine", "b", false);
        let _ = rounds(&b, 1).await;
        assert_eq!(must_read(&b, &bv, &mine.id).status, "synced", "upload");
        let an = must_read(&a, &av, &note.id);
        base.fake.destroy(&an.remote_id);
        let _ = rounds(&b, 1).await;
        let got = must_read(&b, &bv, &list[0].id);
        assert!(got.deleted, "remote deletion missed: {got:?}");
        assert_eq!(
            base.knobs().snapshots,
            1,
            "full listings after incremental passes"
        );
    }

    /// 按真实传输层的形态 (Inspect + 增量视图) 进回收站: 回收站目录按需新建, 条目在同一轮里放进去。
    #[tokio::test]
    async fn trash_with_inspector() {
        let base = FlakyRemote::new(FakeRemote::new());
        let s = Device::bound(base.fake.clone()).await;
        s.set_remote(Some(Arc::new(IncrementalRemote(base.clone()))));
        let v = vault_id(&s);
        let e = must_create(&s, &v, "", "gone", "x", false);
        let _ = rounds(&s, 1).await;
        let cur = must_read(&s, &v, &e.id);
        s.trash(&v, &e.id, cur.revision, false).unwrap();
        rounds(&s, 1).await.unwrap();
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.status == "synced" && got.sync_error.is_empty(),
            "trash not uploaded: {got:?}"
        );
        let names = base.fake.names();
        assert!(
            names.get(".czl-trash") == Some(&1)
                && names.get(&format!("{}--gone.md", e.id)) == Some(&1),
            "remote: {names:?}"
        );
        let _ = rounds(&s, 2).await;
        let got = must_read(&s, &v, &e.id);
        assert!(
            got.deleted && got.status == "synced",
            "later passes disturbed it: {got:?}"
        );
    }

    /// 上传前就进回收站的笔记不能吞掉同名的活着的远端笔记: 远端那篇作为独立的条目到达, 名字还能再用。
    #[tokio::test]
    async fn local_trash_does_not_pair_with_remote() {
        let r = FakeRemote::new();
        let a = Device::bound(r.clone()).await;
        let b = Device::bound(r.clone()).await;
        let (av, bv) = (vault_id(&a), vault_id(&b));
        let mine = must_create(&b, &bv, "", "day", "B draft", false);
        b.trash(&bv, &mine.id, mine.revision, false).unwrap();
        must_create(&a, &av, "", "day", "from A", false);
        must_sync(&a).await;
        must_sync(&b).await;
        let list = b.list(&bv, "", "", false).unwrap();
        assert!(
            list.len() == 1 && list[0].id != mine.id && list[0].status == "synced",
            "remote note hidden: {list:?}"
        );
        assert_eq!(must_read(&b, &bv, &list[0].id).content, "from A");
        let got = must_read(&b, &bv, &mine.id);
        assert!(
            got.status != "conflict" && got.remote_id.is_empty() && got.content == "B draft",
            "trashed draft was paired: {got:?}"
        );
        let problems = b.problems(&bv).unwrap();
        assert!(problems.is_empty(), "problems: {problems:?}");
    }

    /// 下载失败的文件随后在远端被删: 忘掉它, 不留幽灵问题, 也不留过去的重试期限让调度器空转。
    #[tokio::test]
    async fn stale_pull_failure_is_dropped() {
        let r = FlakyRemote::new(FakeRemote::new());
        let a = Device::bound(r.fake.clone()).await;
        let av = vault_id(&a);
        let broken = must_create(&a, &av, "", "broken", "cannot fetch", false);
        must_sync(&a).await;
        let b = Device::bound(r.fake.clone()).await;
        b.set_remote(Some(r.clone()));
        r.knobs().download_fail = "cannot fetch".into();
        let _ = rounds(&b, 1).await;
        r.fake.destroy(&must_read(&a, &av, &broken.id).remote_id);
        let (round, result) = b.sync_round(false).await;
        assert!(
            result.is_ok() && round.retry_at == 0,
            "stale failure still schedules retries: {round:?} {result:?}"
        );
        let left = b.lock().remote_fail.len();
        assert_eq!(left, 0, "stale failures kept");
    }

    /// 新笔记用了一个改名卡住的条目还占着的名字: 报出来, 不默默等; 库里其余的照常走。
    #[tokio::test]
    async fn name_held_by_stuck_entry_is_reported() {
        let (s, r, v) = Device::flaky().await;
        let old = must_create(&s, &v, "", "foo", "old", false);
        let _ = rounds(&s, 1).await;
        let cur = must_read(&s, &v, &old.id);
        s.move_entry(rename(&v, &old.id, cur.revision, "bar.md"))
            .unwrap();
        r.knobs().reject_name = "bar.md".into();
        let fresh = must_create(&s, &v, "", "foo", "new", false);
        let other = must_create(&s, &v, "", "other", "x", false);
        let _ = rounds(&s, 3).await;
        assert_eq!(
            must_read(&s, &v, &other.id).status,
            "synced",
            "unrelated note blocked"
        );
        let problems = s.problems(&v).unwrap();
        let ids: Vec<&str> = problems.iter().map(|p| p.id.as_str()).collect();
        assert!(
            ids.contains(&old.id.as_str())
                && ids.contains(&fresh.id.as_str())
                && problems.len() == 2,
            "problems: {problems:?}"
        );
        // 改名一旦传上去, 新笔记跟着上传。
        r.knobs().reject_name.clear();
        s.sync_now().await.unwrap();
        let got = must_read(&s, &v, &fresh.id);
        assert_eq!(got.status, "synced", "new note still pending: {got:?}");
        let names = r.fake.names();
        assert!(
            names.get("foo.md") == Some(&1) && names.get("bar.md") == Some(&1),
            "remote: {names:?}"
        );
    }

    /// 手动同步重试失败的, 并把超过一轮的批量一直传完。
    #[tokio::test]
    async fn sync_now_finishes_the_queue() {
        let (s, _r, v) = Device::flaky().await;
        for i in 0..30 {
            must_create(&s, &v, "", &format!("n{i:02}"), "x", false);
        }
        s.sync_now().await.unwrap();
        for e in s.list(&v, "", "", false).unwrap() {
            assert_eq!(e.status, "synced", "{} left {}", e.name, e.status);
        }
        // 后台一轮在导入之后也接着跑, 不等一分钟。
        for i in 0..20 {
            must_create(&s, &v, "", &format!("m{i:02}"), "x", false);
        }
        let (round, result) = s.sync_round(false).await;
        assert!(
            result.is_ok()
                && round
                    == Round {
                        pushed: 12,
                        more: true,
                        retry_at: round.retry_at
                    },
            "round {round:?} {result:?}"
        );
    }
}
