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
        // 快照前后核对 state、新建 Notes 带 ifInState, 都以整个网盘的版本号为准: 读与写之间账号里别的文件变了
        // (刚登录时设置、模板的同步正在写网盘) 也会撞上。这不是冲突, 稍等重读再试几次 (同笔记的上传)。
        let mut attempt: u32 = 0;
        let root = loop {
            match self.find_or_create_root(r.as_ref(), account, root_id).await {
                Err(NoteError::StateChanged) if attempt < 3 => {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(100 * u64::from(attempt)))
                        .await;
                }
                other => break other?,
            }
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

    /// 找到笔记库的根目录; `root_id` 为空时没有就在网盘根下新建 `Notes`。找不到指定的目录时返回空节点。
    async fn find_or_create_root(
        &self,
        r: &dyn super::Remote,
        account: &str,
        root_id: &str,
    ) -> NoteResult<Node> {
        let snap = r.snapshot(account).await?;
        let found = snap.nodes.iter().find(|n| {
            !root_id.is_empty() && n.id == root_id
                || root_id.is_empty() && n.parent_id.is_empty() && n.name == "Notes"
        });
        match found {
            Some(n) => Ok(n.clone()),
            None if root_id.is_empty() => {
                let folder = Node {
                    name: "Notes".into(),
                    directory: true,
                    ..Node::default()
                };
                r.set(account, &snap.state, "", folder).await
            }
            None => Ok(Node::default()),
        }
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

#[cfg(test)]
mod tests {
    use crate::notes::{
        Edit, ImportedFile, NoteError,
        testing::{Device, FakeRemote, must_sync, vault_id},
    };

    /// TestListIncludesAttachments: 目录树与 MCP 列表不能藏起已同步的二进制文件。
    #[tokio::test]
    async fn list_includes_attachments() {
        let r = FakeRemote::new();
        let s = Device::bound(r.clone()).await;
        let vault = vault_id(&s);
        let file = |path: &str, data: &[u8]| ImportedFile {
            path: path.into(),
            data: data.to_vec(),
        };
        s.import(
            &vault,
            &[
                file("attachments/image.png", b"image bytes"),
                file("attachments/file.pdf", b"%PDF-1.7\n"),
                file("attachments/video.mp4", b"video bytes"),
                file("note.md", b"# Note"),
            ],
        )
        .unwrap();
        must_sync(&s).await;
        let second = Device::bound(r.clone()).await;
        second.sync().await.unwrap();
        let v = vault_id(&second);
        let roots = second.list(&v, "", "", false).unwrap();
        let parent = roots
            .iter()
            .find(|e| e.name == "attachments")
            .map(|e| e.id.clone())
            .expect("attachment directory missing");
        let files = second.list(&v, &parent, "", false).unwrap();
        assert_eq!(files.len(), 3, "want 3 attachments");
        for e in &files {
            assert!(e.attachment, "file misclassified: {}", e.name);
        }
        let matches = second.list(&v, "", "file.pdf", false).unwrap();
        assert_eq!(matches.len(), 1, "attachment search");
    }

    /// TestSearchSnippetAndUniqueName: 搜索上下文、目录路径与自动命名。
    #[tokio::test]
    async fn search_snippet_and_unique_name() {
        let s = Device::bound(FakeRemote::new()).await;
        let vault = vault_id(&s);
        let edit = |parent: &str, name: &str, unique: bool, content: &str| Edit {
            vault_id: vault.clone(),
            parent_id: parent.into(),
            name: name.into(),
            unique,
            content: content.into(),
            ..Edit::default()
        };
        let folder = s.create(edit("", "工作", false, ""), true).unwrap();
        let first = s
            .create(
                edit(
                    &folder.id,
                    "未命名",
                    true,
                    "开头\n\n这里记录 HMRC 参考税号 1234",
                ),
                false,
            )
            .unwrap();
        let second = s
            .create(edit(&folder.id, "未命名", true, ""), false)
            .unwrap();
        assert_eq!(
            (first.name.as_str(), second.name.as_str()),
            ("未命名.md", "未命名 2.md")
        );
        assert_eq!(
            s.create(edit(&folder.id, "未命名", false, ""), false),
            Err(NoteError::Invalid),
            "non-unique create must still reject a taken name"
        );
        let matches = s.list(&vault, "", "hmrc", false).unwrap();
        assert_eq!(matches.len(), 1, "search");
        assert_eq!(matches[0].path, "工作");
        assert_eq!(matches[0].snippet, "开头 这里记录 HMRC 参考税号 1234");
        assert_eq!(s.read(&vault, &first.id).unwrap().path, "工作", "read path");
    }
}
