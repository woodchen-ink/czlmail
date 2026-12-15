//! 回收站的可见性: 删除标记打在子树的根上, 子孙由祖先推出。

use super::{Entry, Inner};

impl Inner {
    /// 每棵删除的子树在回收站里只显示一项可恢复的根, 不把子孙摊平列出。
    pub(super) fn trash_root(&self, e: &Entry) -> bool {
        let mut e = e;
        for _ in 0..128 {
            if e.parent_id.is_empty() {
                break;
            }
            let Some(parent) = self.entries.get(&e.parent_id) else {
                return false;
            };
            if parent.name == ".czl-trash" {
                return true;
            }
            if parent.deleted {
                return false;
            }
            e = parent;
        }
        true
    }

    /// 由祖先上的标记推出是否可见。
    pub(super) fn effectively_deleted(&self, e: &Entry) -> bool {
        let mut e = e;
        for _ in 0..128 {
            if e.deleted || e.name == ".czl-trash" {
                return true;
            }
            if e.parent_id.is_empty() {
                return false;
            }
            match self.entries.get(&e.parent_id) {
                Some(parent) if parent.vault_id == e.vault_id => e = parent,
                _ => return true,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::notes::{
        Edit, NoteError,
        testing::{Device, FakeRemote, must_create, must_read, must_sync, vault_id},
    };

    /// TestDirectoryTrashKeepsSubtree: 一个标记隐藏并恢复整棵子树, 不删任何字节。
    #[tokio::test]
    async fn directory_trash_keeps_subtree() {
        let r = FakeRemote::new();
        let s = Device::bound(r.clone()).await;
        let v = vault_id(&s);
        let folder = must_create(&s, &v, "", "Parent", "", true);
        let nested = must_create(&s, &v, &folder.id, "Child", "", true);
        let note = must_create(&s, &v, &nested.id, "Original", "do not lose", false);
        must_sync(&s).await;
        let folder = must_read(&s, &v, &folder.id);
        s.trash(&v, &folder.id, folder.revision, false).unwrap();
        let items = s.list(&v, "", "lose", false).unwrap();
        assert!(items.is_empty(), "trashed subtree visible {items:?}");
        let child = must_read(&s, &v, &note.id);
        assert!(
            child.deleted && child.content == "do not lose",
            "subtree content lost"
        );
        let edited = s.update(Edit {
            vault_id: v.clone(),
            id: child.id.clone(),
            expected_revision: child.revision,
            content: "bad".into(),
            ..Edit::default()
        });
        assert_eq!(edited, Err(NoteError::Invalid), "trashed child edited");
        must_sync(&s).await;
        let other = Device::bound(r.clone()).await;
        let other_vault = vault_id(&other);
        must_sync(&other).await;
        let visible = other.list(&other_vault, "", "lose", false).unwrap();
        assert!(visible.is_empty(), "other device exposes deleted subtree");
        let folder = must_read(&s, &v, &folder.id);
        s.trash(&v, &folder.id, folder.revision, true).unwrap();
        must_sync(&s).await;
        must_sync(&other).await;
        let child = must_read(&s, &v, &note.id);
        assert!(
            !child.deleted && child.content == "do not lose",
            "restore lost subtree"
        );
        let visible = other.list(&other_vault, "", "lose", false).unwrap();
        assert_eq!(
            visible.len(),
            1,
            "other device failed to restore {visible:?}"
        );
    }
}
