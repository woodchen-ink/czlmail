//! 导入与附件: 原始字节先按内容寻址存进库目录, 再接受任何引用。

use std::{fs::OpenOptions, io::Write, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use super::{
    Entry, Inner, NoteError, NoteResult, Service,
    conflict::attachment_bytes,
    error::storage,
    ids::{hex, new_id},
    model::{MAX_ATTACHMENT, MAX_TEXT, stamp, valid_name},
    sniff::detect_content_type,
    text::{base, clean, dir, equal_fold, extension, path_escape},
};

/// 原始字节与库内的相对目标路径, 从不是本机的源路径。
/// `data` 在 JSON 里与 Go 的 `[]byte` 一样是标准 base64。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportedFile {
    pub path: String,
    #[serde(serialize_with = "encode_base64", deserialize_with = "decode_base64")]
    pub data: Vec<u8>,
}

fn encode_base64<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&STANDARD.encode(data))
}

fn decode_base64<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let text = Option::<String>::deserialize(d)?.unwrap_or_default();
    STANDARD.decode(text).map_err(serde::de::Error::custom)
}

/// 记录复制与跳过的文件数, 不声称远端已经提交。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported: i64,
    pub skipped: i64,
    pub saved_locally: bool,
}

/// 附件落到本机后给出的 Markdown 片段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentResult {
    pub entry: Entry,
    pub relative_path: String,
    pub markdown: String,
}

/// 原子地写入按内容寻址的附件, 已有同样内容时直接复用。
pub(super) fn store_blob(root: &Path, data: &[u8]) -> NoteResult<String> {
    if data.len() > MAX_ATTACHMENT {
        return Err(NoteError::Invalid);
    }
    let key = hex(&Sha256::digest(data));
    let dir = root.join("blobs");
    std::fs::create_dir_all(&dir).map_err(storage)?;
    let target = dir.join(&key);
    if target.exists() {
        return Ok(key);
    }
    let temp = dir.join(format!(".blob-{}", new_id()?));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut f| {
            f.write_all(data)?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, &target));
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(storage(err));
    }
    Ok(key)
}

/// 只放行不会执行的图片格式内联显示。
fn safe_image(kind: &str) -> bool {
    matches!(
        kind,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
    )
}

impl Inner {
    /// 确保路径的每一段都是这个库里活着的目录。
    fn import_directory(&mut self, vault: &str, relative: &str) -> NoteResult<String> {
        let mut parent = String::new();
        if relative == "." || relative.is_empty() {
            return Ok(parent);
        }
        for part in relative.split('/') {
            if !valid_name(part) || part == ".czl-trash" {
                return Err(NoteError::Invalid);
            }
            let existing = self.entries.values().find(|e| {
                e.vault_id == vault
                    && e.parent_id == parent
                    && equal_fold(&e.name, part)
                    && !e.deleted
            });
            let found = match existing {
                Some(e) if !e.directory => return Err(NoteError::Invalid),
                Some(e) => e.id.clone(),
                None => {
                    let mut e = Entry {
                        id: new_id()?,
                        vault_id: vault.into(),
                        parent_id: parent.clone(),
                        name: part.into(),
                        directory: true,
                        status: "pending".into(),
                        ..Entry::default()
                    };
                    stamp(&mut e);
                    let id = e.id.clone();
                    self.commit(e, "", "")?;
                    id
                }
            };
            parent = found;
        }
        Ok(parent)
    }
}

impl Service {
    /// 把原始字节复制进私有的库; 原样重试不会重复文件。
    pub fn import(&self, vault: &str, files: &[ImportedFile]) -> NoteResult<ImportResult> {
        let (result, outcome) = self.import_counted(vault, files);
        outcome.map(|()| result)
    }

    /// 同 [`Service::import`], 中途失败时也给出已经导入与跳过的数目 (Go 版 `Import` 出错时照样返回计数,
    /// 导入整个文件夹时据此累计)。
    pub fn import_counted(
        &self,
        vault: &str,
        files: &[ImportedFile],
    ) -> (ImportResult, NoteResult<()>) {
        let mut result = ImportResult {
            saved_locally: true,
            ..ImportResult::default()
        };
        let outcome = self.import_into(vault, files, &mut result);
        (result, outcome)
    }

    fn import_into(
        &self,
        vault: &str,
        files: &[ImportedFile],
        result: &mut ImportResult,
    ) -> NoteResult<()> {
        let mut g = self.lock();
        if !g.config.enabled {
            return Err(NoteError::Disabled);
        }
        if !g.vaults.contains_key(vault) {
            return Err(NoteError::NotFound);
        }
        if files.len() > 100 {
            return Err(NoteError::Invalid);
        }
        for file in files {
            let relative = file.path.as_str();
            if relative.contains('\\') || relative.starts_with('/') || clean(relative) != relative {
                return Err(NoteError::Invalid);
            }
            for part in relative.split('/') {
                if !valid_name(part)
                    || part.starts_with(".obsidian")
                    || part == ".git"
                    || part == ".czl-trash"
                {
                    return Err(NoteError::Invalid);
                }
            }
            let parent = g.import_directory(vault, &dir(relative))?;
            let name = base(relative);
            let is_md = extension(name).eq_ignore_ascii_case(".md");
            let text = std::str::from_utf8(&file.data);
            if file.data.len() > MAX_ATTACHMENT
                || is_md && (file.data.len() > MAX_TEXT || text.is_err())
            {
                return Err(NoteError::Invalid);
            }
            let mut e = Entry {
                id: new_id()?,
                vault_id: vault.into(),
                parent_id: parent.clone(),
                name: name.into(),
                attachment: !is_md,
                status: "pending".into(),
                size: i64::try_from(file.data.len()).unwrap_or(i64::MAX),
                kind: detect_content_type(&file.data).into(),
                ..Entry::default()
            };
            if is_md {
                e.content = text.unwrap_or_default().into();
                e.kind = "text/markdown".into();
            } else {
                e.blob_key = store_blob(&self.root, &file.data)?;
            }
            let mut duplicate = false;
            for old in g.entries.values() {
                if old.vault_id == vault
                    && old.parent_id == parent
                    && equal_fold(&old.name, name)
                    && !old.deleted
                {
                    if old.content == e.content && old.blob_key == e.blob_key {
                        duplicate = true;
                        break;
                    }
                    return Err(NoteError::Conflict);
                }
            }
            if duplicate {
                result.skipped += 1;
                continue;
            }
            stamp(&mut e);
            g.commit(e, "", "")?;
            result.imported += 1;
        }
        Ok(())
    }

    /// 新建一个不重名的附件, 不悄悄插进正在编辑的缓冲。
    pub fn add_attachment(
        &self,
        vault: &str,
        id: &str,
        revision: i64,
        name: &str,
        data: &[u8],
    ) -> NoteResult<AttachmentResult> {
        let mut g = self.lock();
        let note = g.entry(vault, id)?;
        if note.revision != revision {
            return Err(NoteError::Revision);
        }
        if g.effectively_deleted(&note) || note.directory || note.attachment || !valid_name(name) {
            return Err(NoteError::Invalid);
        }
        let mut assets = String::new();
        for e in g.entries.values() {
            if e.vault_id == vault
                && e.parent_id == note.parent_id
                && e.name == "assets"
                && !e.deleted
            {
                if !e.directory {
                    return Err(NoteError::Invalid);
                }
                assets = e.id.clone();
            }
        }
        if assets.is_empty() {
            let mut folder = Entry {
                id: new_id()?,
                vault_id: vault.into(),
                parent_id: note.parent_id.clone(),
                name: "assets".into(),
                directory: true,
                status: "pending".into(),
                ..Entry::default()
            };
            stamp(&mut folder);
            assets = folder.id.clone();
            g.commit(folder, "", "")?;
        }
        let key = store_blob(&self.root, data)?;
        let ext = extension(name);
        let stem = &name[..name.len() - ext.len()];
        let suffix = new_id()?;
        let name = format!("{stem}-{}{ext}", &suffix[..8]);
        let mut e = Entry {
            id: new_id()?,
            vault_id: vault.into(),
            parent_id: assets,
            name: name.clone(),
            attachment: true,
            blob_key: key,
            kind: detect_content_type(data).into(),
            size: i64::try_from(data.len()).unwrap_or(i64::MAX),
            status: "pending".into(),
            ..Entry::default()
        };
        stamp(&mut e);
        g.commit(e.clone(), "", "")?;
        let relative = format!("assets/{name}");
        let encoded = format!("assets/{}", path_escape(&name));
        let label = name.replace('[', "\\[").replace(']', "\\]");
        let mut fragment = format!("[{label}]({encoded})");
        if safe_image(&e.kind) {
            fragment.insert(0, '!');
        }
        Ok(AttachmentResult {
            entry: e,
            relative_path: relative,
            markdown: fragment,
        })
    }

    /// 只在这个库里解析 Markdown 相对路径指向的资源; 本机没有时从远端取一次并存下。
    pub async fn attachment(
        &self,
        vault: &str,
        note_id: &str,
        relative: &str,
    ) -> NoteResult<(Vec<u8>, String)> {
        let (target, account, r) = {
            let g = self.lock();
            let target = g.resolve_link(vault, note_id, relative)?;
            let account = g
                .vaults
                .get(vault)
                .map(|v| v.account_id.clone())
                .unwrap_or_default();
            (target, account, g.remote.clone())
        };
        if target.id.is_empty() || target.directory {
            return Err(NoteError::NotFound);
        }
        if !target.blob_key.is_empty() {
            let data = attachment_bytes(&self.root, &target)?;
            return Ok((data, target.kind));
        }
        let (Some(base), Some(r)) = (&target.base, r) else {
            return Err(NoteError::Unavailable);
        };
        let data = r.download(&account, &base.blob_id, MAX_ATTACHMENT).await?;
        let mut g = self.lock();
        let mut current = g.entries.get(&target.id).cloned().unwrap_or_default();
        if current.revision != target.revision {
            return Err(NoteError::Revision);
        }
        current.blob_key = store_blob(&self.root, &data)?;
        g.save_entry(current)?;
        Ok((data, target.kind))
    }
}
