//! 导出整个笔记库到一个新目录。

use std::{
    collections::HashMap,
    fs::{DirBuilder, OpenOptions},
    io::Write,
    path::Path,
};

use super::{
    Entry, NoteError, NoteResult, Service,
    conflict::attachment_bytes,
    error::storage,
    model::{MAX_ATTACHMENT, valid_name},
};

impl Service {
    /// 导出本机原稿的快照; 远端附件取不到时失败, 不声称是完整备份。`target` 必须还不存在。
    pub async fn export(&self, vault: &str, target: &Path) -> NoteResult<()> {
        let (account, r, entries) = {
            let g = self.lock();
            if !g.config.enabled {
                return Err(NoteError::Disabled);
            }
            let Some(v) = g.vaults.get(vault) else {
                return Err(NoteError::NotFound);
            };
            let entries: HashMap<String, Entry> = g
                .entries
                .iter()
                .filter(|(_, e)| e.vault_id == vault && !g.effectively_deleted(e))
                .map(|(id, e)| (id.clone(), e.clone()))
                .collect();
            (v.account_id.clone(), g.remote.clone(), entries)
        };
        private_dir().create(target).map_err(storage)?;
        for e in entries.values() {
            let mut parts = vec![e.name.as_str()];
            let mut parent = e.parent_id.as_str();
            let mut depth = 0;
            while !parent.is_empty() {
                if depth > 128 {
                    return Err(NoteError::Invalid);
                }
                let Some(p) = entries.get(parent) else {
                    return Err(NoteError::Invalid);
                };
                parts.push(&p.name);
                parent = &p.parent_id;
                depth += 1;
            }
            parts.reverse();
            if !parts.iter().all(|part| valid_name(part)) {
                return Err(NoteError::Invalid);
            }
            // 每段都是合法文件名 (没有分隔符与点段), 拼起来不会跑出目标目录。
            let destination = parts
                .iter()
                .fold(target.to_path_buf(), |p, part| p.join(part));
            if !destination.starts_with(target) {
                return Err(NoteError::Invalid);
            }
            if e.directory {
                private_dir()
                    .recursive(true)
                    .create(&destination)
                    .map_err(storage)?;
                continue;
            }
            if let Some(dir) = destination.parent() {
                private_dir().recursive(true).create(dir).map_err(storage)?;
            }
            let data = if !e.attachment {
                e.content.as_bytes().to_vec()
            } else if !e.blob_key.is_empty() {
                attachment_bytes(&self.root, e)?
            } else if let (Some(r), Some(base)) = (&r, &e.base) {
                r.download(&account, &base.blob_id, MAX_ATTACHMENT).await?
            } else {
                return Err(NoteError::Unavailable);
            };
            private_file()
                .write(true)
                .create_new(true)
                .open(&destination)
                .and_then(|mut f| f.write_all(&data))
                .map_err(storage)?;
        }
        Ok(())
    }
}

/// 导出的目录只有本人可读 (同 Go 的 0700): 笔记可能含私密内容。Windows 上沿用默认权限。
fn private_dir() -> DirBuilder {
    let b = DirBuilder::new();
    #[cfg(unix)]
    let b = {
        let mut b = b;
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b
    };
    b
}

/// 导出的文件只有本人可读写 (同 Go 的 0600)。
fn private_file() -> OpenOptions {
    let o = OpenOptions::new();
    #[cfg(unix)]
    let o = {
        let mut o = o;
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o
    };
    o
}

#[cfg(test)]
mod tests {
    use crate::notes::{
        ImportedFile,
        testing::{Device, FakeRemote, must_create, vault_id},
    };

    /// 导出写出目录结构、正文与附件原始字节, 回收站里的不导出, 目标目录已存在时拒绝。
    #[tokio::test]
    async fn export_writes_tree() {
        let s = Device::bound(FakeRemote::new()).await;
        let v = vault_id(&s);
        let folder = must_create(&s, &v, "", "工作", "", true);
        must_create(&s, &v, &folder.id, "计划", "# plan", false);
        let gone = must_create(&s, &v, "", "gone", "x", false);
        s.trash(&v, &gone.id, gone.revision, false).unwrap();
        s.import(
            &v,
            &[ImportedFile {
                path: "pic.png".into(),
                data: b"\x89PNG\r\n\x1a\nbytes".to_vec(),
            }],
        )
        .unwrap();
        let out = tempfile::tempdir().unwrap();
        let target = out.path().join("export");
        s.export(&v, &target).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("工作").join("计划.md")).unwrap(),
            "# plan"
        );
        assert_eq!(
            std::fs::read(target.join("pic.png")).unwrap(),
            b"\x89PNG\r\n\x1a\nbytes"
        );
        assert!(!target.join("gone.md").exists());
        assert!(
            s.export(&v, &target).await.is_err(),
            "existing target overwritten"
        );
    }
}
