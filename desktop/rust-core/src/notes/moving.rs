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
