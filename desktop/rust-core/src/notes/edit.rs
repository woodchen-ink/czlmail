//! 本地编辑: 列出、读取、新建、比较并交换的更新、移动与回收站。全部先落本机, 上传由同步负责。

use serde::Serialize;

use super::{
    Edit, Entry, Inner, Node, NoteError, NoteResult, Service, Vault,
    failure::clear_failure,
    ids::{digest, new_id},
    model::{MAX_TEXT, stamp, valid_name},
    search::match_snippet,
    text::{equal_fold, lower},
};

/// Go 版对 `struct{Edit; Directory bool}` 求摘要, 字段名就是 Go 的字段名。
#[derive(Serialize)]
struct CreateRequest<'a> {
    #[serde(rename = "Edit")]
    edit: &'a Edit,
    #[serde(rename = "Directory")]
    directory: bool,
}

impl Service {
    /// 列出已配置的笔记库, 不新建也不连接任何东西。
    pub fn vaults(&self) -> NoteResult<Vec<Vault>> {
        let g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        let mut out: Vec<Vault> = g
            .vaults
            .values()
            .map(|v| Vault {
                problems: g.problem_count(&v.id),
                ..v.clone()
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 把账号绑定到已有的目录; `root_id` 为空时明确地新建或沿用根目录下的 `Notes`。
    pub async fn bind(&self, account: &str, root_id: &str) -> NoteResult<Vault> {
        let r = {
            let g = self.lock();
            if !g.config.enabled {
                return Err(NoteError::Disabled);
            }
            g.remote.clone()
        };
        let Some(r) = r.filter(|_| !account.is_empty()) else {
            return Err(NoteError::Unavailable);
        };
        let snap = r.snapshot(account).await?;
        let found = snap.nodes.iter().find(|n| {
            !root_id.is_empty() && n.id == root_id
                || root_id.is_empty() && n.parent_id.is_empty() && n.name == "Notes"
        });
        let root = match found {
            Some(n) => n.clone(),
            None if root_id.is_empty() => {
                let folder = Node {
                    name: "Notes".into(),
                    directory: true,
                    ..Node::default()
                };
                r.set(account, &snap.state, "", folder).await?
            }
            None => Node::default(),
        };
        if root.id.is_empty()
            || !root.directory
            || root.name != "Notes"
            || !root.parent_id.is_empty()
        {
            return Err(NoteError::Invalid);
        }
        let mut g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if let Some(v) = g.vaults.values().find(|v| v.account_id == account) {
            if v.root_id == root.id {
                return Ok(v.clone());
            }
            return Err(NoteError::Invalid);
        }
        let v = Vault {
            id: new_id()?,
            account_id: account.into(),
            root_id: root.id,
            name: root.name,
            ..Vault::default()
        };
        g.put("vault", &v.id, &v)?;
        g.vaults.insert(v.id.clone(), v.clone());
        g.notify();
        Ok(v)
    }

    /// 一个库里排好序的元数据, 或按字面子串的搜索结果。
    pub fn list(
        &self,
        vault: &str,
        parent: &str,
        query: &str,
        trash: bool,
    ) -> NoteResult<Vec<Entry>> {
        let g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if !g.vaults.contains_key(vault) {
            return Err(NoteError::NotFound);
        }
        let query = lower(query.trim());
        let mut out = Vec::new();
        for e in g.entries.values() {
            if e.vault_id != vault
                || e.name == ".czl-trash"
                || (trash && (!e.deleted || !g.trash_root(e)))
                || (!trash && g.effectively_deleted(e))
            {
                continue;
            }
            if query.is_empty() && e.parent_id != parent && !trash {
                continue;
            }
            if !query.is_empty() && !lower(&format!("{}\n{}", e.name, e.content)).contains(&query) {
                continue;
            }
            let snippet = if query.is_empty() {
                String::new()
            } else {
                match_snippet(&e.content, &query)
            };
            let mut e = e.clone();
            e.content.clear();
            e.remote_content.clear();
            e.snippet = snippet;
            if !query.is_empty() || trash {
                e.path = g.folder_path(&e);
            }
            out.push(e);
        }
        out.sort_by(|a, b| {
            // 搜索结果像邮件搜索一样, 最近改过的在前。
            if !query.is_empty() {
                return b.modified.cmp(&a.modified);
            }
            b.directory
                .cmp(&a.directory)
                .then_with(|| lower(&a.name).cmp(&lower(&b.name)))
        });
        Ok(out)
    }

    /// 返回本机最新的版本, 不只是服务器上次的版本。
    pub fn read(&self, vault: &str, id: &str) -> NoteResult<Entry> {
        let g = self.lock();
        let mut e = g.entry(vault, id)?;
        e.deleted = g.effectively_deleted(&e);
        e.path = g.folder_path(&e);
        // 下载不下来的较新远端版本报在它所属的笔记上。
        if !e.remote_id.is_empty()
            && e.sync_error.is_empty()
            && let Some(f) = g.remote_fail.get(&e.remote_id)
        {
            e.sync_error = f.kind.clone();
            e.sync_detail = f.detail.clone();
            e.sync_attempts = f.attempts;
        }
        Ok(e)
    }

    /// 在任何上传之前持久地接下一篇 Markdown 或一个目录。
    pub fn create(&self, input: Edit, directory: bool) -> NoteResult<Entry> {
        let mut g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if !g.vaults.contains_key(&input.vault_id) {
            return Err(NoteError::NotFound);
        }
        let hash = digest(&CreateRequest {
            edit: &input,
            directory,
        });
        if let Some(e) = g.retry(&input.idempotency_key, &hash)? {
            return Ok(e);
        }
        let mut name = input.name.clone();
        if !directory && !lower(&name).ends_with(".md") {
            name.push_str(".md");
        }
        if !valid_name(&name) || input.content.len() > MAX_TEXT {
            return Err(NoteError::Invalid);
        }
        g.parent(&input.vault_id, &input.parent_id, "")?;
        if input.unique {
            name = g.free_name(&input.vault_id, &input.parent_id, &name, directory);
        }
        g.unique(&input.vault_id, &input.parent_id, &name, "")?;
        let mut e = Entry {
            id: new_id()?,
            vault_id: input.vault_id.clone(),
            parent_id: input.parent_id.clone(),
            name,
            directory,
            content: input.content.clone(),
            status: "pending".into(),
            kind: "text/markdown".into(),
            ..Entry::default()
        };
        stamp(&mut e);
        g.commit(e.clone(), &input.idempotency_key, &hash)?;
        Ok(e)
    }

    /// 本地的比较并交换; 过时的界面或 MCP 缓冲不能覆盖它。
    pub fn update(&self, input: Edit) -> NoteResult<Entry> {
        let mut g = self.lock();
        let mut e = g.entry(&input.vault_id, &input.id)?;
        let hash = digest(&input);
        if let Some(old) = g.retry(&input.idempotency_key, &hash)? {
            return Ok(old);
        }
        if e.revision != input.expected_revision {
            return Err(NoteError::Revision);
        }
        if e.directory
            || e.attachment
            || g.effectively_deleted(&e)
            || input.content.len() > MAX_TEXT
        {
            return Err(NoteError::Invalid);
        }
        if e.content == input.content {
            return Ok(e);
        }
        e.content = input.content;
        if e.status != "conflict" {
            e.status = "pending".into();
        }
        clear_failure(&mut e);
        stamp(&mut e);
        g.commit(e.clone(), &input.idempotency_key, &hash)?;
        Ok(e)
    }

    /// 保住打在已被替换的版本上的文字, 通常是输入时别的设备的新版到了。这篇变成冲突:
    /// 本机 = 输入的内容, 远端 = 到达的版本, 照常比较解决。
    /// 只有当前内容就是远端版本的笔记能这样表示。
    pub fn stash(&self, input: Edit) -> NoteResult<Entry> {
        let mut g = self.lock();
        let mut e = g.entry(&input.vault_id, &input.id)?;
        if e.directory
            || e.attachment
            || g.effectively_deleted(&e)
            || input.content.len() > MAX_TEXT
        {
            return Err(NoteError::Invalid);
        }
        if e.content == input.content {
            return Ok(e);
        }
        match e.status.as_str() {
            "synced" => {
                let Some(base) = e.base.clone() else {
                    return Err(NoteError::Revision);
                };
                e.remote = Some(base);
                e.remote_content = std::mem::take(&mut e.content);
            }
            // 远端一侧已经留着; 只有本机一侧往前走。
            "conflict" => {}
            _ => return Err(NoteError::Revision),
        }
        e.content = input.content;
        e.status = "conflict".into();
        clear_failure(&mut e);
        stamp(&mut e);
        g.commit(e.clone(), "", "")?;
        Ok(e)
    }

    /// 只改元数据; Markdown 链接与别的笔记里的引用都不动。版本、目录、名字与同步状态照样检查。
    pub fn move_entry(&self, input: Edit) -> NoteResult<Entry> {
        let mut g = self.lock();
        let mut e = g.entry(&input.vault_id, &input.id)?;
        if e.revision != input.expected_revision {
            return Err(NoteError::Revision);
        }
        if g.effectively_deleted(&e) || e.status == "conflict" || e.uncertain {
            return Err(NoteError::Conflict);
        }
        if !valid_name(&input.name) {
            return Err(NoteError::Invalid);
        }
        g.parent(&input.vault_id, &input.parent_id, &e.id)?;
        g.unique(&input.vault_id, &input.parent_id, &input.name, &e.id)?;
        g.safe_move(&e)?;
        e.name = input.name.clone();
        e.parent_id = input.parent_id.clone();
        e.status = "pending".into();
        clear_failure(&mut e);
        stamp(&mut e);
        g.commit(e.clone(), &input.idempotency_key, &digest(&input))?;
        Ok(e)
    }

    /// 把一项移进保留在远端的回收站目录 (或从中恢复); 附件原样保留。
    pub fn trash(&self, vault: &str, id: &str, revision: i64, restore: bool) -> NoteResult<Entry> {
        let mut g = self.lock();
        let mut e = g.entry(vault, id)?;
        if e.revision != revision {
            return Err(NoteError::Revision);
        }
        if e.status == "conflict" || e.uncertain {
            return Err(NoteError::Conflict);
        }
        if restore {
            if !e.deleted {
                return Ok(e);
            }
            g.parent(vault, &e.original_parent, &e.id)?;
            g.unique(vault, &e.original_parent, &e.name, &e.id)?;
            e.parent_id = e.original_parent.clone();
            e.deleted = false;
        } else {
            if e.deleted {
                return Ok(e);
            }
            e.original_parent = e.parent_id.clone();
            e.deleted = true;
        }
        e.status = "pending".into();
        clear_failure(&mut e);
        stamp(&mut e);
        g.commit(e.clone(), "", "")?;
        Ok(e)
    }
}

impl Inner {
    /// 持锁检查模块、笔记库与对象的边界。
    pub(super) fn entry(&self, vault: &str, id: &str) -> NoteResult<Entry> {
        if !self.config.enabled {
            return Err(NoteError::Disabled);
        }
        match self.entries.get(id) {
            Some(e) if e.vault_id == vault => Ok(e.clone()),
            _ => Err(NoteError::NotFound),
        }
    }

    /// 父目录必须是同一库里活着的目录, 且不成环。
    pub(super) fn parent(&self, vault: &str, parent: &str, id: &str) -> NoteResult<()> {
        let mut parent = parent.to_string();
        let mut depth = 0;
        while !parent.is_empty() {
            if depth > 64 || parent == id {
                return Err(NoteError::Invalid);
            }
            let e = self.entry(vault, &parent).map_err(|_| NoteError::Invalid)?;
            if !e.directory || self.effectively_deleted(&e) {
                return Err(NoteError::Invalid);
            }
            parent = e.parent_id;
            depth += 1;
        }
        Ok(())
    }

    /// 拒绝不分大小写的重名, 不悄悄改名已有文件。
    pub(super) fn unique(&self, vault: &str, parent: &str, name: &str, id: &str) -> NoteResult<()> {
        let taken = self.entries.values().any(|e| {
            e.id != id
                && e.vault_id == vault
                && e.parent_id == parent
                && equal_fold(&e.name, name)
                && !e.deleted
        });
        if taken {
            Err(NoteError::Invalid)
        } else {
            Ok(())
        }
    }
}
