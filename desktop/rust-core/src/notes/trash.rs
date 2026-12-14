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
