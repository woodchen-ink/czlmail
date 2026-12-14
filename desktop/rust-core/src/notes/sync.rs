//! 同步: 先拉后推。拉取把远端每个节点与本地条目核对; 推送按 目录 → 附件 → 笔记 的顺序上传,
//! 每轮最多 12 条。单条失败记在那一条上 (failure.rs), 只有整个账号的问题才终止这一轮。
//! 网络请求从不持有编辑锁。

use std::{collections::HashMap, future::Future, time::Duration};

use super::{
    Entry, Node, NoteError, NoteResult, Remote, Service, Snapshot, Vault,
    failure::{FAIL_TEMPORARY, backoff_ms, classify, clear_failure, fail, fatal},
    ids::{digest_text, new_id, now_ms},
    model::{MAX_TEXT, stamp},
    text::{equal_fold, extension},
};

/// 一轮的上限: 大批迁移分批记下进度, 不让一轮跑几分钟。
const PUSH_BATCH: usize = 12;

/// 刚改过的条目多半还在输入; 它本身不构成立刻再跑一轮的理由。
const RECENT_EDIT_MS: i64 = 3_000;

/// 单次拉取的期限。
const PULL_TIMEOUT: Duration = Duration::from_secs(120);
/// 单条推送的期限: 正文很小, 附件可能几十 MB 走慢速上行。
const PUSH_TIMEOUT: Duration = Duration::from_secs(120);
const PUSH_ATTACHMENT_TIMEOUT: Duration = Duration::from_secs(480);

/// 账号一直在变时多久后再来看。
const RACE_RETRY_MS: i64 = 5_000;

/// 一轮同步的小结, 给调度器。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Round {
    /// 这一轮上传了几条。
    pub pushed: usize,
    /// 这一轮有进展且还有可上传的, 可以紧接着再跑一轮。
    pub more: bool,
    /// 退避中的条目最早到期的时间 (Unix 毫秒); 没有在等的为 0。
    pub retry_at: i64,
}

/// 同步自己对账号文件的看法, 在轮与轮之间保留, 由 Changes 推进。
/// `settled` 表示里面每个节点都已与本地条目核对过。
#[derive(Debug, Clone, Default)]
pub(super) struct RemoteView {
    state: String,
    nodes: HashMap<String, Node>,
    settled: bool,
}

impl RemoteView {
    /// 换上一份完整列表。
    fn replace(&mut self, snap: &Snapshot) {
        if snap.state != self.state {
            self.settled = false;
        }
        self.state = snap.state.clone();
        self.nodes = snap
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.clone()))
            .collect();
    }
}

/// 合并两个可选的期限。
fn earliest(a: i64, b: i64) -> i64 {
    if a == 0 || b != 0 && b < a { b } else { a }
}

/// 超时按暂时不可用处理 (Go 版的传输层把超时的请求报成 ErrUnavailable)。
async fn bounded<T>(limit: Duration, work: impl Future<Output = NoteResult<T>>) -> NoteResult<T> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(NoteError::Unavailable))
}

/// 只认这个库里的节点, 并拒绝远端的环。
fn descendant(nodes: &HashMap<String, Node>, id: &str, root: &str) -> bool {
    let mut id = id;
    for _ in 0..128 {
        if id.is_empty() {
            return false;
        }
        let Some(n) = nodes.get(id) else {
            return false;
        };
        if n.parent_id == root {
            return true;
        }
        id = &n.parent_id;
    }
    false
}

/// 比较真实的元数据与不可变的内容版本, 从不比时钟。
fn same_node(a: Option<&Node>, b: Option<&Node>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.id == b.id
                && a.parent_id == b.parent_id
                && a.name == b.name
                && a.blob_id == b.blob_id
                && a.directory == b.directory
        }
        _ => false,
    }
}

/// 认出本机自己那次响应丢失的请求的结果。
fn own_write(e: &Entry, n: &Node, is_text: bool, content: &str) -> bool {
    let Some(i) = &e.intent else {
        return false;
    };
    if i.name != n.name || i.parent_id != n.parent_id || i.directory != n.directory {
        return false;
    }
    !is_text || !e.intent_hash.is_empty() && digest_text(content) == e.intent_hash
}

impl Service {
    /// 跑一轮, 已有一轮在跑时不跑。
    pub async fn sync(&self) -> NoteResult<()> {
        self.sync_round(false).await.1
    }

    /// 手动同步: 等正在跑的那一轮结束, 忘掉失败记录全部再试, 一直跑到没有进展。
    pub async fn sync_now(&self) -> NoteResult<()> {
        let mut views = self.sync.lock().await;
        // 等那一轮结束后再清, 否则它刚记下的会漏掉。
        self.retry_all()?;
        for _ in 0..20 {
            let (round, result) = self.sync_locked(&mut views).await;
            if result.is_err() || round.pushed == 0 {
                return result;
            }
        }
        Ok(())
    }

    /// 先核对远端变化, 再上传排队的本地改动。`wait` 时先等正在跑的那一轮。
    /// 出错时也返回这一轮的小结: 调度器照样按 `retry_at` 安排下一次。
    pub async fn sync_round(&self, wait: bool) -> (Round, NoteResult<()>) {
        let mut views = if wait {
            self.sync.lock().await
        } else {
            match self.sync.try_lock() {
                Ok(views) => views,
                Err(_) => return (Round::default(), Ok(())),
            }
        };
        self.sync_locked(&mut views).await
    }

    /// 一轮; 调用方持有同步锁。
    async fn sync_locked(
        &self,
        views: &mut HashMap<String, RemoteView>,
    ) -> (Round, NoteResult<()>) {
        let (enabled, remote, vaults) = {
            let g = self.lock();
            let vaults: Vec<Vault> = g.vaults.values().cloned().collect();
            (g.config.enabled, g.remote.clone(), vaults)
        };
        if !enabled {
            return (Round::default(), Err(NoteError::Disabled));
        }
        let Some(r) = remote else {
            return (Round::default(), Err(NoteError::Unavailable));
        };
        let mut total = Round::default();
        let mut first: Option<NoteError> = None;
        for mut v in vaults {
            let (round, result) = self.sync_vault(r.as_ref(), &v, views).await;
            total.pushed += round.pushed;
            total.more = total.more || round.more;
            total.retry_at = earliest(total.retry_at, round.retry_at);
            let raced = matches!(result, Err(NoteError::StateChanged));
            let err = match result {
                Err(err) if !raced => Some(err),
                _ => None,
            };
            if raced {
                // 账号里别的文件在这一轮里一直在变; 过一会儿再看即可。
                total.retry_at = earliest(total.retry_at, now_ms() + RACE_RETRY_MS);
            }
            let mut g = self.lock();
            let before = v.error.clone();
            match err {
                Some(err) => {
                    v.error = err.to_string();
                    first.get_or_insert(err);
                }
                None => {
                    v.error.clear();
                    if !raced {
                        v.synced_at = now_ms();
                    }
                }
            }
            if g.put("vault", &v.id, &v).is_ok() {
                g.vaults.insert(v.id.clone(), v.clone());
            }
            if before != v.error || round.pushed > 0 {
                g.notify();
            }
        }
        match first {
            Some(err) => (total, Err(err)),
            None => (total, Ok(())),
        }
    }

    /// 先拉远端状态 (含删除), 再考虑本地上传。
    async fn sync_vault(
        &self,
        r: &dyn Remote,
        v: &Vault,
        views: &mut HashMap<String, RemoteView>,
    ) -> (Round, NoteResult<()>) {
        let view = views.entry(v.id.clone()).or_default();
        if let Err(err) = self.refresh(r, v, view).await {
            return (Round::default(), Err(err));
        }
        if !view.nodes.contains_key(&v.root_id) {
            views.remove(&v.id);
            return (Round::default(), Err(NoteError::NotFound));
        }
        if !view.settled
            && let Err(err) = self.pull_all(r, v, view).await
        {
            return (Round::default(), Err(err));
        }
        let (mut round, result) = self.push_all(r, v, view).await;
        let g = self.lock();
        let now = now_ms();
        for e in g.entries.values() {
            if e.vault_id != v.id || !g.queued(e) {
                continue;
            }
            if e.sync_retry_at > now {
                round.retry_at = earliest(round.retry_at, e.sync_retry_at);
            } else if e.sync_error.is_empty() && round.pushed > 0 {
                // 刚改过的已有笔记还在输入: 它走编辑的防抖回来, 不走这里。新文件 (导入、新目录) 接着传。
                let typing = !e.remote_id.is_empty()
                    && !e.directory
                    && !e.attachment
                    && now - e.modified < RECENT_EDIT_MS;
                if !typing {
                    round.more = true;
                }
            }
        }
        for f in g.remote_fail.values() {
            // 只看还没到的期限: 已到期的这一轮刚重试过。
            if f.vault == v.id && f.kind == FAIL_TEMPORARY && f.retry_at > now {
                round.retry_at = earliest(round.retry_at, f.retry_at);
            }
        }
        (round, result)
    }

    /// 推进视图: 远端支持时增量, 否则整表列出。
    async fn refresh(&self, r: &dyn Remote, v: &Vault, view: &mut RemoteView) -> NoteResult<()> {
        if let Some(c) = r.changer()
            && !view.state.is_empty()
        {
            match c.changes(&v.account_id, &view.state).await {
                Ok(d) => {
                    for id in &d.destroyed {
                        view.nodes.remove(id);
                    }
                    let changed = !d.changed.is_empty() || !d.destroyed.is_empty();
                    for n in d.changed {
                        view.nodes.insert(n.id.clone(), n);
                    }
                    if d.state != view.state || changed {
                        view.settled = false;
                    }
                    view.state = d.state;
                    return Ok(());
                }
                Err(err) if fatal(&err) => return Err(err),
                Err(_) => {}
            }
        }
        let snap = r.snapshot(&v.account_id).await?;
        view.replace(&snap);
        Ok(())
    }

    /// 把库里每个远端节点与本地条目核对。失败的节点记进 remote_fail 并跳过;
    /// 连着两次暂时性失败说明连接没了, 结束这一轮。
    async fn pull_all(&self, r: &dyn Remote, v: &Vault, view: &mut RemoteView) -> NoteResult<()> {
        let remote = &view.nodes;
        let mut pending: HashMap<String, Node> = remote
            .values()
            .filter(|n| descendant(remote, &n.id, &v.root_id))
            .map(|n| (n.id.clone(), n.clone()))
            .collect();
        let mut settled = true;
        let mut streak = 0;
        let now = now_ms();
        // 先父后子, 每个远端节点都得到稳定的本地对应。
        while !pending.is_empty() {
            let mut progressed = false;
            let ids: Vec<String> = pending.keys().cloned().collect();
            for id in ids {
                let (parent, failed) = {
                    let g = self.lock();
                    if !g.config.enabled {
                        return Err(NoteError::Disabled);
                    }
                    let Some(n) = pending.get(&id) else {
                        continue;
                    };
                    (
                        g.local_parent(v, &n.parent_id),
                        g.remote_fail.get(&id).cloned(),
                    )
                };
                let Some(parent) = parent else {
                    continue;
                };
                let Some(n) = pending.remove(&id) else {
                    continue;
                };
                progressed = true;
                if let Some(f) = &failed
                    && same_node(Some(&f.node), Some(&n))
                    && (f.kind != FAIL_TEMPORARY || f.retry_at > now)
                {
                    settled = false;
                    continue;
                }
                match bounded(PULL_TIMEOUT, self.pull(r, v, &n, &parent, remote)).await {
                    Ok(()) => {
                        streak = 0;
                        if failed.is_some() {
                            let mut g = self.lock();
                            g.remote_fail.remove(&id);
                            g.notify();
                        }
                    }
                    Err(err) => {
                        if fatal(&err) {
                            return Err(err);
                        }
                        settled = false;
                        if self.pull_failed(v, &n, &err) == FAIL_TEMPORARY {
                            streak += 1;
                            if streak >= 2 {
                                return Err(err);
                            }
                        } else {
                            streak = 0;
                        }
                    }
                }
            }
            if !progressed {
                // 剩下的挂在拉不下来的节点下面, 随父节点一起重试。
                settled = false;
                break;
            }
        }
        {
            let mut g = self.lock();
            // 下载失败的文件之后在远端被删或移出, 就不再是问题。
            g.remote_fail
                .retain(|id, f| f.vault != v.id || descendant(remote, id, &v.root_id));
            let ids: Vec<String> = g
                .entries
                .values()
                .filter(|e| e.vault_id == v.id)
                .map(|e| e.id.clone())
                .collect();
            for id in ids {
                let Some(mut e) = g.entries.get(&id).cloned() else {
                    continue;
                };
                if !e.remote_id.is_empty() && !remote.contains_key(&e.remote_id) {
                    e.remote = None;
                    if e.status == "synced" {
                        e.deleted = true;
                        e.status = "remote_deleted".into();
                    } else if e.status != "remote_deleted" {
                        e.status = "conflict".into();
                    }
                    clear_failure(&mut e);
                    stamp(&mut e);
                    g.save_entry(e.clone())?;
                }
                // 记录创建时间之前就同步过的条目, 从服务器补一次。
                if let Some(n) = remote.get(&e.remote_id)
                    && e.created == 0
                    && n.created > 0
                {
                    e.created = n.created;
                    g.save_entry(e)?;
                }
            }
        }
        view.settled = settled;
        Ok(())
    }

    /// 记下核对不了的远端节点, 返回失败类别。
    fn pull_failed(&self, v: &Vault, n: &Node, err: &NoteError) -> &'static str {
        let mut g = self.lock();
        let (kind, detail) = classify(err);
        let f = g.remote_fail.entry(n.id.clone()).or_default();
        f.vault = v.id.clone();
        f.node = n.clone();
        f.kind = kind.into();
        f.detail = detail;
        f.attempts += 1;
        f.retry_at = now_ms() + backoff_ms(f.attempts);
        g.notify();
        kind
    }

    /// 按依赖顺序上传排队的条目: 目录, 然后附件, 然后笔记。
    async fn push_all(
        &self,
        r: &dyn Remote,
        v: &Vault,
        view: &mut RemoteView,
    ) -> (Round, NoteResult<()>) {
        let ids = {
            let g = self.lock();
            let now = now_ms();
            let mut queued: Vec<&Entry> = g
                .entries
                .values()
                .filter(|e| e.vault_id == v.id && g.queued(e) && e.sync_retry_at <= now)
                .collect();
            queued.sort_by(|a, b| {
                b.directory
                    .cmp(&a.directory)
                    .then_with(|| b.attachment.cmp(&a.attachment))
                    .then_with(|| a.modified.cmp(&b.modified))
            });
            queued.into_iter().map(|e| e.id.clone()).collect::<Vec<_>>()
        };
        let mut round = Round::default();
        let (mut sent, mut streak) = (0, 0);
        for id in ids {
            // 只有真正到了服务器的才计入这一批。
            if sent >= PUSH_BATCH {
                break;
            }
            match self.push(r, v, view, &id).await {
                Ok(pushed) => {
                    if pushed {
                        sent += 1;
                        round.pushed += 1;
                        streak = 0;
                    }
                }
                Err(err) if fatal(&err) => return (round, Err(err)),
                Err(NoteError::Conflict) => {
                    // 远端对象本身变了; 由下一次拉取决定是采用还是冲突。
                    view.settled = false;
                }
                Err(NoteError::StateChanged) => {
                    // 重试几次账号都一直在变。这一条没毛病: 稍后再来, 不记失败。
                    round.retry_at = earliest(round.retry_at, now_ms() + RACE_RETRY_MS);
                }
                Err(err) => {
                    sent += 1;
                    {
                        let mut g = self.lock();
                        if let Some(mut e) = g.entries.get(&id).cloned() {
                            fail(&mut e, &err);
                            if let Err(save) = g.save_entry(e) {
                                return (round, Err(save));
                            }
                        }
                    }
                    if classify(&err).0 != FAIL_TEMPORARY {
                        streak = 0;
                    } else {
                        streak += 1;
                        if streak >= 2 {
                            return (round, Err(err));
                        }
                    }
                }
            }
        }
        (round, Ok(()))
    }

    /// 上传一条。state 竞争 (读与写之间账号里别的文件变了) 在这里对着刷新后的视图重试, 不上报。
    /// 要等别的东西时返回 `Ok(false)`。
    async fn push(
        &self,
        r: &dyn Remote,
        v: &Vault,
        view: &mut RemoteView,
        id: &str,
    ) -> NoteResult<bool> {
        let attachment = self.lock().entries.get(id).is_some_and(|e| e.attachment);
        let limit = if attachment {
            PUSH_ATTACHMENT_TIMEOUT
        } else {
            PUSH_TIMEOUT
        };
        bounded(limit, async {
            let mut attempt = 0;
            loop {
                match self.push_once(r, v, view, id).await {
                    Err(NoteError::StateChanged) if attempt < 3 => {
                        self.refresh(r, v, view).await?;
                        attempt += 1;
                    }
                    other => return other,
                }
            }
        })
        .await
    }

    /// 重新核对当前的远端对象, 以看到的 state 为写入前提。
    async fn push_once(
        &self,
        r: &dyn Remote,
        v: &Vault,
        view: &mut RemoteView,
        id: &str,
    ) -> NoteResult<bool> {
        let (e, mut parent) = {
            let mut g = self.lock();
            if !g.config.enabled {
                return Err(NoteError::Disabled);
            }
            let Some(mut e) = g.entries.get(id).cloned() else {
                return Ok(false);
            };
            if e.status != "pending" {
                return Ok(false);
            }
            let mut parent = v.root_id.clone();
            // 进回收站的条目去回收站目录, 不管它本地的父目录在哪。
            if !e.parent_id.is_empty() && !e.deleted {
                let remote_parent = g
                    .entries
                    .get(&e.parent_id)
                    .map(|p| p.remote_id.clone())
                    .unwrap_or_default();
                if remote_parent.is_empty() {
                    return Ok(false);
                }
                parent = remote_parent;
            }
            if !e.directory && !e.attachment {
                // 笔记只等马上就要自己上传的附件; 失败、冲突或远端已删的附件从不挡着笔记。
                let waiting = g
                    .entries
                    .values()
                    .any(|a| a.vault_id == v.id && a.attachment && g.advancing(a));
                if waiting {
                    return Ok(false);
                }
            }
            if e.remote_id.is_empty() {
                // 从不在远端同名文件上新建: 下一次拉取把两者配对, 响应丢失的新建也是这样找到自己建的对象。
                for n in view.nodes.values() {
                    if n.parent_id != parent || !equal_fold(&n.name, &e.name) {
                        continue;
                    }
                    // 这个名字可能还被本机一个改名或进回收站还没传上去的条目占着。它在路上就等;
                    // 卡住了就在这里也说出来, 不默默地一直等。
                    let stuck = g.entries.values().find(|holder| {
                        holder.vault_id == v.id
                            && holder.remote_id == n.id
                            && !g.advancing(holder)
                            && !(g.queued(holder) && holder.sync_error == FAIL_TEMPORARY)
                    });
                    if let Some(holder) = stuck {
                        return Err(NoteError::Rejected(format!(
                            "the name is still taken on the server by {:?}, which has not synchronized",
                            holder.name
                        )));
                    }
                    view.settled = false;
                    return Ok(false);
                }
                if e.uncertain {
                    // 刚跑完的拉取没看到这个文件, 说明先前那次请求没有生效。
                    e.uncertain = false;
                    e.intent = None;
                    e.intent_hash.clear();
                    g.save_entry(e.clone())?;
                    if g.local_only_trash(&e) {
                        return Ok(false);
                    }
                }
            }
            (e, parent)
        };
        let snap = match r.inspector() {
            Some(inspector) => {
                let snap = inspector.inspect(&v.account_id, &e.remote_id).await?;
                if (e.deleted || e.remote_id.is_empty()) && snap.state != view.state {
                    // 回收站目录与"还没有同名文件"的检查都来自视图, 写入必须正好以视图的 state 为前提。
                    return Err(NoteError::StateChanged);
                }
                snap
            }
            None => {
                let snap = r.snapshot(&v.account_id).await?;
                view.replace(&snap);
                snap
            }
        };
        if e.deleted {
            let trash = view
                .nodes
                .values()
                .find(|n| n.parent_id == v.root_id && n.name == ".czl-trash" && n.directory)
                .map(|n| n.id.clone());
            let Some(trash) = trash else {
                let folder = Node {
                    name: ".czl-trash".into(),
                    parent_id: v.root_id.clone(),
                    directory: true,
                    ..Node::default()
                };
                r.set(&v.account_id, &snap.state, "", folder).await?;
                // 这次写入让 state 变了; 带着刷新后的视图回来。
                return Err(NoteError::StateChanged);
            };
            parent = trash;
        }
        let current = snap.nodes.iter().rev().find(|n| n.id == e.remote_id);
        if !e.remote_id.is_empty() && !same_node(e.base.as_ref(), current) {
            return Err(NoteError::Conflict);
        }
        let is_text = !e.directory && !e.attachment;
        // 内容没变的改名、移动、进回收站沿用服务器上已有的 blob。
        let reuse = !e.remote_id.is_empty()
            && e.base.as_ref().is_some_and(|b| !b.blob_id.is_empty())
            && (e.attachment || !e.base_hash.is_empty() && digest_text(&e.content) == e.base_hash);
        let mut blob = String::new();
        if !e.directory && !reuse {
            let data = if e.attachment {
                super::conflict::attachment_bytes(&self.root, &e)?
            } else {
                e.content.as_bytes().to_vec()
            };
            blob = r.upload(&v.account_id, &data).await?;
        }
        let mut n = Node {
            id: e.remote_id.clone(),
            parent_id: parent,
            name: e.name.clone(),
            directory: e.directory,
            blob_id: blob,
            kind: e.kind.clone(),
            ..Node::default()
        };
        if e.deleted {
            n.name = format!("{}--{}", e.id, e.name);
        }
        {
            let mut g = self.lock();
            if !g.config.enabled {
                return Err(NoteError::Disabled);
            }
            let Some(mut latest) = g.entries.get(id).cloned() else {
                return Ok(false);
            };
            if latest.revision != e.revision {
                return Ok(false);
            }
            // 先存下要发出的内容: 响应丢了时, 下一次拉取按名字、位置与正文认出结果, 不当成别人的改动。
            latest.intent = Some(n.clone());
            latest.intent_hash = if is_text {
                digest_text(&e.content)
            } else {
                String::new()
            };
            latest.uncertain = e.remote_id.is_empty();
            g.save_entry(latest)?;
        }
        let result = r.set(&v.account_id, &snap.state, &e.remote_id, n).await;
        let mut g = self.lock();
        let mut latest = g.entries.get(id).cloned().unwrap_or_default();
        let mut result = match result {
            Ok(result) => result,
            Err(err) => {
                if err != NoteError::Uncertain {
                    latest.uncertain = false;
                    latest.intent = None;
                    latest.intent_hash.clear();
                    g.save_entry(latest)?;
                }
                return Err(err);
            }
        };
        if reuse
            && result.blob_id.is_empty()
            && let Some(base) = &e.base
        {
            result.blob_id = base.blob_id.clone();
            result.size = base.size;
        }
        latest.remote_id = result.id.clone();
        latest.base = Some(result.clone());
        if is_text {
            latest.base_hash = digest_text(&e.content);
        }
        latest.intent = None;
        latest.intent_hash.clear();
        latest.remote = Some(result.clone());
        latest.uncertain = false;
        clear_failure(&mut latest);
        if latest.revision == e.revision {
            latest.status = "synced".into();
        }
        view.nodes.insert(result.id.clone(), result);
        g.save_entry(latest)?;
        Ok(true)
    }

    /// 在锁外取改过的正文, 装进去之前再核对一次本地版本。
    async fn pull(
        &self,
        r: &dyn Remote,
        v: &Vault,
        n: &Node,
        parent: &str,
        nodes: &HashMap<String, Node>,
    ) -> NoteResult<()> {
        let mut deleted = false;
        let mut cursor = n.id.as_str();
        for _ in 0..128 {
            let Some(node) = nodes.get(cursor).filter(|_| !cursor.is_empty()) else {
                break;
            };
            if node.name == ".czl-trash" {
                deleted = true;
                break;
            }
            cursor = &node.parent_id;
        }
        let (found_entry, revision) = {
            let g = self.lock();
            let found = g
                .entries
                .values()
                .find(|c| c.vault_id == v.id && c.remote_id == n.id)
                .cloned();
            if let Some(e) = &found
                && (e.deleted == deleted || e.status == "pending")
                && (same_node(e.base.as_ref(), Some(n))
                    || e.status == "conflict" && same_node(e.remote.as_ref(), Some(n)))
            {
                return Ok(());
            }
            let revision = found.as_ref().map_or(0, |e| e.revision);
            (found, revision)
        };
        let is_text = !n.directory && extension(&n.name).eq_ignore_ascii_case(".md");
        let content = if is_text {
            let data = r.download(&v.account_id, &n.blob_id, MAX_TEXT).await?;
            String::from_utf8_lossy(&data).into_owned()
        } else {
            String::new()
        };
        let mut g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        let mut found = found_entry.is_some();
        let mut e;
        if let Some(previous) = found_entry {
            let Some(current) = g.entries.get(&previous.id).cloned() else {
                return Ok(());
            };
            if current.revision != revision {
                return Ok(());
            }
            e = current;
            if e.status == "pending" && own_write(&e, n, is_text, &content) {
                e.base = Some(n.clone());
                e.remote = Some(n.clone());
                if is_text {
                    e.base_hash = e.intent_hash.clone();
                }
                e.uncertain = false;
                e.intent = None;
                e.intent_hash.clear();
                let wanted = if e.deleted {
                    format!("{}--{}", e.id, e.name)
                } else {
                    e.name.clone()
                };
                if e.deleted == deleted
                    && n.name == wanted
                    && (deleted || e.parent_id == parent)
                    && (!is_text || e.content == content)
                {
                    // 那次写入之后本地什么都没改: 它就是完成了。
                    e.size = n.size;
                    e.status = "synced".into();
                    clear_failure(&mut e);
                }
                return g.save_entry(e);
            }
        } else {
            e = Entry {
                id: new_id()?,
                vault_id: v.id.clone(),
                remote_id: n.id.clone(),
                status: "synced".into(),
                ..Entry::default()
            };
            let candidates: Vec<Entry> = g
                .entries
                .values()
                .filter(|local| {
                    local.vault_id == v.id
                        && local.remote_id.is_empty()
                        && local.parent_id == parent
                        && equal_fold(&local.name, &n.name)
                })
                .cloned()
                .collect();
            for mut local in candidates {
                // 上传之前就进了本机回收站的东西不是一个活着的远端文件的对应; 配对会把那个文件藏进本机回收站。
                if !local.uncertain && g.effectively_deleted(&local) {
                    continue;
                }
                let lost = local.uncertain;
                if lost {
                    // 响应丢失的新建: 正文就是发出的那份时, 这个远端文件就是它的结果。
                    // blob id 认不出来, 服务器挂上节点时会换掉它。
                    let hash = std::mem::take(&mut local.intent_hash);
                    local.uncertain = false;
                    local.intent = None;
                    if is_text
                        && !local.directory
                        && !local.attachment
                        && !hash.is_empty()
                        && digest_text(&content) == hash
                    {
                        e = local;
                        e.remote_id = n.id.clone();
                        e.base = Some(n.clone());
                        e.remote = Some(n.clone());
                        e.base_hash = hash;
                        if e.content == content && e.deleted == deleted {
                            e.status = "synced".into();
                        }
                        found = true;
                        break;
                    }
                }
                // 两边在见面之前建了同一个路径, 比如新设备第一次同步前打开了今天的日记。
                // 本机的新建从没发出过, 没有什么不确定的。
                if local.directory && n.directory {
                    // 目录没有内容: 采用远端的, 本地子项保留父 id。
                    e = local;
                    e.status = "synced".into();
                } else if lost
                    && local.attachment
                    && !n.directory
                    && !is_text
                    && local.name == n.name
                    && local.size == n.size
                {
                    // 本机发出的附件; 名字带随机后缀, 名字与大小就够了。
                    e = local;
                    e.status = "synced".into();
                } else if is_text && !local.directory && !local.attachment {
                    // 文字相同, 或者没动过的模板: 采用远端不会丢掉用户的任何东西。
                    // 否则保持 pending, 下面变成冲突; 两边都还能读到。
                    let adopt = local.content == content || local.generated && local.revision == 1;
                    e = local;
                    if adopt {
                        e.status = "synced".into();
                    }
                } else {
                    // 附件没法合并, 目录也不能变成文件: 两个都留着, 本机的改名 ("name 2")。
                    let mut aside = local;
                    aside.name = g.free_name(&v.id, parent, &aside.name, aside.directory);
                    stamp(&mut aside);
                    g.save_entry(aside)?;
                    continue;
                }
                e.remote_id = n.id.clone();
                found = true;
                break;
            }
        }
        // 服务器在 blob 挂上 FileNode 之后可能改写上传的 blob id。
        // 下载到的正文恰好是确认过的基线时, 保住本地较新的草稿。
        if found
            && e.status == "pending"
            && is_text
            && !e.base_hash.is_empty()
            && digest_text(&content) == e.base_hash
            && e.deleted == deleted
            && e.base
                .as_ref()
                .is_some_and(|b| b.name == n.name && b.parent_id == n.parent_id)
        {
            e.base = Some(n.clone());
            e.remote = Some(n.clone());
            return g.save_entry(e);
        }
        if found
            && e.status != "synced"
            && !(is_text
                && e.content == content
                && e.parent_id == parent
                && e.name == n.name
                && e.deleted == deleted)
        {
            e.remote = Some(n.clone());
            e.remote_content = content;
            e.status = "conflict".into();
            clear_failure(&mut e);
            stamp(&mut e);
            return g.save_entry(e);
        }
        if deleted && !e.deleted {
            e.original_parent = e.parent_id.clone();
        }
        e.parent_id = parent.into();
        if !deleted || e.name.is_empty() {
            e.name = n.name.clone();
        }
        e.directory = n.directory;
        e.attachment = !n.directory && !is_text;
        e.kind = n.kind.clone();
        e.size = n.size;
        if e.attachment && e.base.as_ref().is_some_and(|b| b.blob_id != n.blob_id) {
            e.blob_key.clear();
        }
        e.content = content;
        if is_text {
            e.base_hash = digest_text(&e.content);
        }
        e.base = Some(n.clone());
        e.remote = Some(n.clone());
        e.remote_content.clear();
        e.status = "synced".into();
        clear_failure(&mut e);
        e.deleted = deleted;
        if e.created == 0 {
            e.created = n.created;
        }
        stamp(&mut e);
        // 装进来的版本是在别处写的; 显示它写下的时间, 不是到达的时间。
        if n.modified > 0 {
            e.modified = n.modified;
        }
        g.save_entry(e)
    }
}

impl super::Inner {
    /// 自动轮次不需要帮助就会上传的条目: 在排队、没失败过、没卡在建不出来的目录下面。
    pub(super) fn advancing(&self, e: &Entry) -> bool {
        let mut e = e;
        for _ in 0..64 {
            if !self.queued(e) || !e.sync_error.is_empty() {
                return false;
            }
            if e.parent_id.is_empty() {
                return true;
            }
            let Some(parent) = self.entries.get(&e.parent_id) else {
                return false;
            };
            if !parent.remote_id.is_empty() {
                return true;
            }
            e = parent;
        }
        false
    }

    /// 把远端的根与父节点映射到本地。
    fn local_parent(&self, v: &Vault, remote_id: &str) -> Option<String> {
        if remote_id == v.root_id {
            return Some(String::new());
        }
        self.entries
            .values()
            .find(|e| e.vault_id == v.id && e.remote_id == remote_id)
            .map(|e| e.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use crate::notes::{
        Edit, ImportedFile,
        testing::{Device, FakeRemote, child_names, keys, must_sync, vault_id},
    };

    /// TestBothCreatedSamePath: 新设备在第一次同步前建了远端已有的路径 (今天的日记与目录、
    /// 一篇笔记、一个附件)。同步不能卡住, 用户写的东西一样都不能丢。
    #[tokio::test]
    async fn both_created_same_path() {
        let r = FakeRemote::new();
        let a = Device::bound(r.clone()).await;
        let av = vault_id(&a);
        let folders = vec!["journal".to_string(), "11".to_string()];
        let (diary, _) = a.ensure_note(&av, &folders, "today", "# template").unwrap();
        a.update(Edit {
            vault_id: av.clone(),
            id: diary.id.clone(),
            expected_revision: diary.revision,
            content: "A diary".into(),
            ..Edit::default()
        })
        .unwrap();
        a.create(
            Edit {
                vault_id: av.clone(),
                name: "same".into(),
                content: "A text".into(),
                ..Edit::default()
            },
            false,
        )
        .unwrap();
        a.import(
            &av,
            &[ImportedFile {
                path: "pic.png".into(),
                data: b"A image".to_vec(),
            }],
        )
        .unwrap();
        must_sync(&a).await;

        let b = Device::bound(r.clone()).await;
        let bv = vault_id(&b);
        b.ensure_note(&bv, &folders, "today", "# template").unwrap();
        b.create(
            Edit {
                vault_id: bv.clone(),
                name: "same".into(),
                content: "B text".into(),
                ..Edit::default()
            },
            false,
        )
        .unwrap();
        b.import(
            &bv,
            &[ImportedFile {
                path: "pic.png".into(),
                data: b"B image".to_vec(),
            }],
        )
        .unwrap();
        must_sync(&b).await; // 撞名卡住同步时这里报 Uncertain

        let root = child_names(&b, &bv, "");
        assert_eq!(
            keys(&root),
            ["journal", "pic 2.png", "pic.png", "same.md"],
            "root after merge"
        );
        // 目录合并; 没动过的模板让位给远端的日记。
        let months = child_names(&b, &bv, &root["journal"].id);
        let days = child_names(&b, &bv, &months["11"].id);
        assert!(
            months.len() == 1 && days.len() == 1,
            "journal tree: {:?} {:?}",
            keys(&months),
            keys(&days)
        );
        let d = &days["today.md"];
        assert!(
            d.status == "synced" && d.content == "A diary",
            "diary: {d:?}"
        );
        // 两边不同的文字是冲突, 两个版本都能读到。
        let n = &root["same.md"];
        assert!(
            n.status == "conflict" && n.content == "B text" && n.remote_content == "A text",
            "same.md: {n:?}"
        );

        // 改名后的本机附件到了另一台设备。
        must_sync(&a).await;
        let got = keys(&child_names(&a, &av, ""));
        assert!(got.len() == 4 && got[1] == "pic 2.png", "A root: {got:?}");
    }

    /// TestEditedJournalCollision: 用户在新设备上已经写过的日记从不被替换。
    #[tokio::test]
    async fn edited_journal_collision() {
        let r = FakeRemote::new();
        let a = Device::bound(r.clone()).await;
        let av = vault_id(&a);
        a.ensure_note(&av, &[], "today", "# template").unwrap();
        must_sync(&a).await;

        let b = Device::bound(r.clone()).await;
        let bv = vault_id(&b);
        let (local, _) = b.ensure_note(&bv, &[], "today", "# template").unwrap();
        b.update(Edit {
            vault_id: bv.clone(),
            id: local.id.clone(),
            expected_revision: local.revision,
            content: "# template\nB wrote this".into(),
            ..Edit::default()
        })
        .unwrap();
        must_sync(&b).await;
        let n = &child_names(&b, &bv, "")["today.md"];
        assert!(
            n.status == "conflict"
                && n.content == "# template\nB wrote this"
                && n.remote_content == "# template",
            "edited journal: {n:?}"
        );
    }
}
