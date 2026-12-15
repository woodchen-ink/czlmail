//! 移动前的检查 (Go 版 move.go)。

use super::{Entry, Inner, NoteError, NoteResult};

impl Inner {
    /// 只看子孙的同步状态, 从不看正文或引用。父 id 稳定, 移动的目录整棵子树跟着走。
    pub(super) fn safe_move(&self, root: &Entry) -> NoteResult<()> {
        if !root.directory {
            return Ok(());
        }
        for e in self.entries.values() {
            if e.vault_id != root.vault_id || e.status != "conflict" && !e.uncertain {
                continue;
            }
            let mut id = e.parent_id.as_str();
            for _ in 0..=64 {
                if id.is_empty() {
                    break;
                }
                if id == root.id {
                    return Err(NoteError::Conflict);
                }
                match self.entries.get(id) {
                    Some(ancestor) if ancestor.vault_id == root.vault_id => {
                        id = &ancestor.parent_id
                    }
                    _ => break,
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::notes::{
        Edit, NoteError,
        testing::{Device, FakeRemote, must_create, must_read, must_sync, vault_id},
    };

    fn moved(vault: &str, id: &str, revision: i64, parent: &str, name: &str) -> Edit {
        Edit {
            vault_id: vault.into(),
            id: id.into(),
            expected_revision: revision,
            parent_id: parent.into(),
            name: name.into(),
            ..Edit::default()
        }
    }

    /// TestMoveNonEmptyDirectory: 子孙的 id 与父链在同步前后都保持。
    #[tokio::test]
    async fn move_non_empty_directory() {
        let r = FakeRemote::new();
        let s = Device::bound(r.clone()).await;
        let v = vault_id(&s);
        let a = must_create(&s, &v, "", "A", "", true);
        let b = must_create(&s, &v, "", "B", "", true);
        let child = must_create(&s, &v, &a.id, "child", "", true);
        let n = must_create(&s, &v, &child.id, "plain", "plain text", false);
        must_sync(&s).await;
        let a = must_read(&s, &v, &a.id);
        let m = s
            .move_entry(moved(&v, &a.id, a.revision, &b.id, &a.name))
            .unwrap();
        assert_eq!(m.parent_id, b.id, "root did not move");
        let got = must_read(&s, &v, &n.id);
        assert!(
            got.parent_id == child.id && got.content == n.content,
            "descendant identity or content changed"
        );
        must_sync(&s).await;
        let peer = Device::bound(r.clone()).await;
        must_sync(&peer).await;
        let pv = vault_id(&peer);
        let roots = peer.list(&pv, "", "", false).unwrap();
        assert!(
            roots.len() == 1 && roots[0].name == "B",
            "unexpected peer roots: {roots:?}"
        );
        let children = peer.list(&pv, &roots[0].id, "", false).unwrap();
        assert!(
            children.len() == 1 && children[0].name == "A",
            "missing moved subtree: {children:?}"
        );
        let m = must_read(&s, &v, &m.id);
        s.move_entry(moved(&v, &m.id, m.revision, "", &m.name))
            .expect("move back to root");
    }

    /// TestMovePreservesReferenceContent: 带链接也能移动, 不改写任何文档。
    #[tokio::test]
    async fn move_preserves_reference_content() {
        for content in [
            "![image](assets/image.png)",
            "![[image.png]]",
            "[image]: assets/image.png",
            "[website](https://example.com)",
        ] {
            let s = Device::bound(FakeRemote::new()).await;
            let v = vault_id(&s);
            let a = must_create(&s, &v, "", "A", "", true);
            let b = must_create(&s, &v, "", "B", "", true);
            let n = must_create(&s, &v, &a.id, "linked", content, false);
            let m = s.move_entry(moved(&v, &a.id, a.revision, &b.id, &a.name));
            assert!(
                m.is_ok_and(|m| m.parent_id == b.id),
                "{content}: linked directory move failed"
            );
            let got = must_read(&s, &v, &n.id);
            assert!(
                got.content == content && got.parent_id == a.id && got.revision == n.revision,
                "{content}: move rewrote descendant content or identity"
            );
            let note = s
                .move_entry(moved(&v, &n.id, n.revision, &b.id, &n.name))
                .unwrap();
            assert!(
                note.content == content && note.parent_id == b.id,
                "{content}: linked note move failed"
            );
        }
    }

    /// TestMoveIncomingEncodedReference: 有别处引用 (百分号编码) 也照样移动, 不改写引用方。
    #[tokio::test]
    async fn move_incoming_encoded_reference() {
        let s = Device::bound(FakeRemote::new()).await;
        let v = vault_id(&s);
        let a = must_create(&s, &v, "", "A", "", true);
        let b = must_create(&s, &v, "", "B", "", true);
        must_create(&s, &v, &a.id, "space name", "plain", false);
        let incoming = must_create(&s, &v, "", "incoming", "[open](space%20name.md)", false);
        let m = s
            .move_entry(moved(&v, &a.id, a.revision, &b.id, &a.name))
            .unwrap();
        assert_eq!(m.parent_id, b.id, "incoming reference blocked move");
        let got = must_read(&s, &v, &incoming.id);
        assert!(
            got.content == incoming.content && got.revision == incoming.revision,
            "incoming reference was rewritten"
        );
    }

    /// TestMoveSelfReferenceCanBeRenamed: 普通与 wiki 的自引用保持原样。
    #[tokio::test]
    async fn move_self_reference_can_be_renamed() {
        for content in ["[self](A.md)", "[[A]]", "[self]: A.md"] {
            let s = Device::bound(FakeRemote::new()).await;
            let v = vault_id(&s);
            let n = must_create(&s, &v, "", "A", content, false);
            let got = s
                .move_entry(moved(&v, &n.id, n.revision, "", "B.md"))
                .unwrap();
            assert!(
                got.name == "B.md" && got.content == content,
                "{content}: self-reference rename failed"
            );
        }
    }

    /// TestMoveRejectsStaleCyclesAndDeletedAncestors: 不只靠目录树检查的边界。
    #[tokio::test]
    async fn move_rejects_stale_cycles_and_deleted_ancestors() {
        let s = Device::bound(FakeRemote::new()).await;
        let v = vault_id(&s);
        let a = must_create(&s, &v, "", "A", "", true);
        let child = must_create(&s, &v, &a.id, "child", "", true);
        let stale = s.move_entry(moved(&v, &a.id, a.revision - 1, "", &a.name));
        assert_eq!(stale, Err(NoteError::Revision), "stale revision accepted");
        let cycle = s.move_entry(moved(&v, &a.id, a.revision, &child.id, &a.name));
        assert_eq!(cycle, Err(NoteError::Invalid), "cycle accepted");
        s.trash(&v, &a.id, a.revision, false).unwrap();
        let under_trash = s.move_entry(moved(&v, &child.id, child.revision, "", &child.name));
        assert_eq!(
            under_trash,
            Err(NoteError::Conflict),
            "deleted ancestor accepted"
        );
    }
}
