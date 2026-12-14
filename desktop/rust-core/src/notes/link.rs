//! 笔记里的相对链接 (Go 版 path.go)。

use super::{
    Entry, Inner, NoteError, NoteResult, Service,
    text::{clean, path_unescape},
};

impl Service {
    /// 找到库内相对路径指向的文档或附件, 含不会混淆的导入 wiki 名。
    pub fn resolve_link(&self, vault: &str, note_id: &str, relative: &str) -> NoteResult<Entry> {
        self.lock().resolve_link(vault, note_id, relative)
    }
}

impl Inner {
    /// 从不解析到库根之外, 百分号编码的点段也不行。
    pub(super) fn resolve_link(
        &self,
        vault: &str,
        note_id: &str,
        relative: &str,
    ) -> NoteResult<Entry> {
        let note = self.entry(vault, note_id)?;
        let relative = relative.split('#').next().unwrap_or_default();
        let decoded = path_unescape(relative).ok_or(NoteError::Invalid)?;
        if decoded.is_empty() || decoded.contains(['\\', '\0', ':']) || decoded.starts_with('/') {
            return Err(NoteError::Invalid);
        }
        let mut parent = note.parent_id.clone();
        let mut target: Option<&Entry> = None;
        for part in decoded.split('/') {
            if part == "." || part.is_empty() {
                continue;
            }
            if part == ".." {
                if parent.is_empty() {
                    return Err(NoteError::Invalid);
                }
                parent = self
                    .entries
                    .get(&parent)
                    .map(|p| p.parent_id.clone())
                    .unwrap_or_default();
                target = None;
                continue;
            }
            target = self.entries.values().find(|e| {
                e.vault_id == vault && e.parent_id == parent && e.name == part && !e.deleted
            });
            match target {
                Some(found) => parent = found.id.clone(),
                None => break,
            }
        }
        if let Some(found) = target {
            return Ok(found.clone());
        }
        // Obsidian 里已有的嵌入常只写文件名。只有唯一的文件名才解析。
        if !decoded.contains('/') {
            let mut unique: Option<&Entry> = None;
            for e in self.entries.values() {
                if e.vault_id != vault || e.deleted {
                    continue;
                }
                if e.name == decoded || !e.attachment && e.name == format!("{decoded}.md") {
                    if unique.is_some() {
                        return Err(NoteError::Conflict);
                    }
                    unique = Some(e);
                }
            }
            if let Some(found) = unique {
                return Ok(found.clone());
            }
        }
        // 相对库根的 Obsidian 链接可能不同于相对文档的标准链接。
        let mut parent = String::new();
        let mut target: Option<&Entry> = None;
        for part in clean(&decoded).split('/') {
            if part == ".." || part == "." || part.is_empty() {
                return Err(NoteError::Invalid);
            }
            target = self.entries.values().find(|e| {
                e.vault_id == vault
                    && e.parent_id == parent
                    && (e.name == part || e.name == format!("{part}.md"))
                    && !e.deleted
            });
            match target {
                Some(found) => parent = found.id.clone(),
                None => return Err(NoteError::NotFound),
            }
        }
        target.cloned().ok_or(NoteError::NotFound)
    }
}
