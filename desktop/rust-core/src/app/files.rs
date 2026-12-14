//! 网盘 (JMAP FileNode) 的写操作 (Go `api_files.go`): 新建、改名、移动、复制、删除、上传本地文件与文件夹。
//! 目录树元数据走本地缓存; 写一律走 FileNode/set, 新旧两种属性写法由同步器按服务器改写。

use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use serde_json::{Map, Value, json};

use super::{
    App, Args,
    args::reply,
    calendar_support::{Creates, FILE_NODE, Updates, object, set_pim},
};
use crate::{AppError, AppResult, gostrings, store::FileNode, syncer::Syncer};

/// 防止误拖一个巨大目录 (比如整个盘) 把网盘塞满。
const MAX_UPLOAD_ENTRIES: usize = 5000;
/// 复制目录时的最大层级。
const MAX_COPY_DEPTH: usize = 32;

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    let ids = |i: usize| -> AppResult<Vec<String>> {
        Ok(args.get::<Option<Vec<String>>>(i)?.unwrap_or_default())
    };
    Some(match method {
        "CreateFolder" => {
            async {
                app.create_folder(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "CreateTextFile" => {
            async {
                app.create_text_file(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "RenameFile" => {
            async {
                app.rename_file(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "MoveFiles" => {
            async {
                app.move_files(&args.get::<String>(0)?, &ids(1)?, &args.get::<String>(2)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "DeleteFiles" => {
            async {
                let account: String = args.get(0)?;
                app.set_files(&account, Creates::new(), Updates::new(), &ids(1)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "CopyFiles" => {
            async {
                app.copy_files(&args.get::<String>(0)?, &ids(1)?, &args.get::<String>(2)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "DuplicateFile" => {
            async {
                app.duplicate_file(&args.get::<String>(0)?, &args.get::<String>(1)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "UploadPaths" => {
            async {
                let paths: Vec<PathBuf> = ids(2)?.into_iter().map(PathBuf::from).collect();
                reply(
                    app.upload_paths(&args.get::<String>(0)?, &args.get::<String>(1)?, &paths)
                        .await?,
                )
            }
            .await
        }
        _ => return None,
    })
}

/// 名称不能为空、不能是 `.` / `..`、不能含路径分隔符。
pub(super) fn valid_file_name(name: &str) -> AppResult<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        tracing::debug!(name, "invalid file name");
        return Err(AppError::new(2122, "invalid name"));
    }
    Ok(())
}

/// 根目录的 parentId 是 null。
pub(super) fn nullable(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { json!(s) }
}

/// 同一目录里重名时加序号: 报告.docx → 报告 (2).docx。`used` 是已占用的小写名称。
pub(super) fn unique_name(name: &str, used: &mut HashSet<String>) -> String {
    let (stem, ext) = split_ext(name);
    let mut candidate = name.to_owned();
    let mut n = 2;
    while used.contains(&gostrings::to_lower(&candidate)) {
        candidate = format!("{stem} ({n}){ext}");
        n += 1;
    }
    used.insert(gostrings::to_lower(&candidate));
    candidate
}

/// Go `filepath.Ext`: 最后一个 `.` 起的部分 (在最后一个路径分隔符之后), 没有时为空。
pub(super) fn split_ext(name: &str) -> (&str, &str) {
    let base_start = name.rfind(['/', '\\']).map_or(0, |i| i + 1);
    match name[base_start..].rfind('.') {
        Some(i) => name.split_at(base_start + i),
        None => (name, ""),
    }
}

/// Go `humanSize`: 1 MB 起按 MB (一位小数), 以下按 KB (取整)。
pub(super) fn human_size(n: u64) -> String {
    const MB: u64 = 1 << 20;
    if n >= MB {
        // 文件大小远小于 2^53, 转成浮点不丢精度。
        let mb = n as f64 / MB as f64;
        return format!("{mb:.1} MB");
    }
    format!("{} KB", n / 1024)
}

/// 按扩展名定类型 (Go `attachmentType`): 服务器通常只能回 application/octet-stream,
/// 收件方据此无法预览, 甚至不知道该用什么程序打开。
pub(super) fn attachment_type(path: &Path, server_type: &str) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(gostrings::to_lower)
        .unwrap_or_default();
    // 待接: mail.attachmentType (Go 的 mime.TypeByExtension 还会查系统登记); 这里是常见类型的内置表。
    let by_ext = match ext.as_str() {
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "css" => "text/css; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "eml" => "message/rfc822",
        "gif" => "image/gif",
        "gz" => "application/gzip",
        "heic" => "image/heic",
        "htm" | "html" => "text/html; charset=utf-8",
        "ics" => "text/calendar",
        "jpeg" | "jpg" => "image/jpeg",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "md" => "text/markdown",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "odt" => "application/vnd.oasis.opendocument.text",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "rtf" => "application/rtf",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "txt" => "text/plain; charset=utf-8",
        "vcf" => "text/vcard",
        "wasm" => "application/wasm",
        "webp" => "image/webp",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xml" => "text/xml; charset=utf-8",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        _ => "",
    };
    if !by_ext.is_empty() {
        return normalize_type(by_ext);
    }
    if !server_type.is_empty() {
        return normalize_type(server_type);
    }
    "application/octet-stream".into()
}

fn normalize_type(t: &str) -> String {
    let t = gostrings::to_lower(t.trim());
    match t.split_once(';') {
        Some((head, _)) => head.trim().to_owned(),
        None => t,
    }
}

/// 路径的最后一段 (Go `filepath.Base`)。
pub(super) fn base_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn read_error(path: &Path, err: &std::io::Error) -> AppError {
    tracing::warn!(path = %path.display(), %err, "read local file");
    AppError::new(2074, format!("read {}", base_name(path)))
}

/// 超过服务器上传上限 (2075)。
pub(super) fn too_large(name: &str, size: u64, limit: u64) -> AppError {
    AppError::new(
        2075,
        format!(
            "{name} is {}, exceeds server limit of {}",
            human_size(size),
            human_size(limit)
        ),
    )
}

type UploadFuture<'a> = Pin<Box<dyn Future<Output = AppResult<usize>> + Send + 'a>>;

impl App {
    /// FileNode/set; 有删除时连同子项 (`onDestroyRemoveChildren`)。
    pub(super) async fn set_files(
        &self,
        account_id: &str,
        create: Creates,
        update: Updates,
        destroy: &[String],
    ) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        let mut extra = Map::new();
        if !destroy.is_empty() {
            extra.insert("onDestroyRemoveChildren".into(), Value::Bool(true));
        }
        set_pim(&s, account_id, FILE_NODE, &create, &update, destroy, &extra).await?;
        Ok(())
    }

    async fn create_folder(&self, account_id: &str, parent_id: &str, name: &str) -> AppResult<()> {
        let name = name.trim();
        valid_file_name(name)?;
        let mut create = Creates::new();
        create.insert(
            "dir".into(),
            json!({"parentId": nullable(parent_id), "name": name}),
        );
        self.set_files(account_id, create, Updates::new(), &[])
            .await
    }

    async fn rename_file(&self, account_id: &str, id: &str, name: &str) -> AppResult<()> {
        let name = name.trim();
        valid_file_name(name)?;
        let mut update = Updates::new();
        update.insert(id.to_owned(), object(json!({"name": name})));
        self.set_files(account_id, Creates::new(), update, &[])
            .await
    }

    /// 移动到另一个目录, parentId 为空表示根目录。
    async fn move_files(&self, account_id: &str, ids: &[String], parent_id: &str) -> AppResult<()> {
        if ids.iter().any(|id| id == parent_id) {
            return Err(AppError::new(2120, "cannot move a folder into itself"));
        }
        let update: Updates = ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    Map::from_iter([("parentId".to_owned(), nullable(parent_id))]),
                )
            })
            .collect();
        self.set_files(account_id, Creates::new(), update, &[])
            .await
    }

    /// 目标目录里一个不重名的名字。
    async fn free_name(&self, account_id: &str, parent_id: &str, name: &str) -> AppResult<String> {
        let (acc, parent) = (account_id.to_owned(), parent_id.to_owned());
        let siblings = self
            .with_store(move |st| Ok(st.file_nodes(&acc, &parent)?))
            .await?;
        let mut used: HashSet<String> = siblings
            .iter()
            .map(|n| gostrings::to_lower(&n.name))
            .collect();
        Ok(unique_name(name, &mut used))
    }

    /// 本机缓存里的一个节点, 没有时报 1007。
    pub(super) async fn file_node(&self, account_id: &str, id: &str) -> AppResult<FileNode> {
        let (acc, id) = (account_id.to_owned(), id.to_owned());
        self.with_store(move |st| Ok(st.file_node_by_id(&acc, &id)?))
            .await
    }

    /// 新建空白文本文件, 没有扩展名时补 .txt。
    async fn create_text_file(
        &self,
        account_id: &str,
        parent_id: &str,
        name: &str,
    ) -> AppResult<()> {
        let name = name.trim();
        valid_file_name(name)?;
        let mut name = name.to_owned();
        if split_ext(&name).1.is_empty() {
            name.push_str(".txt");
        }
        let name = self.free_name(account_id, parent_id, &name).await?;
        let s = self.pim_syncer(account_id).await?;
        let up = s.upload_blob(account_id, "text/plain", Vec::new()).await?;
        let mut create = Creates::new();
        create.insert(
            "f".into(),
            json!({"parentId": nullable(parent_id), "name": name, "blobId": up.blob_id, "type": "text/plain"}),
        );
        self.set_files(account_id, create, Updates::new(), &[])
            .await
    }

    /// 复制文件或目录到目标目录。文件内容共用同一个 blob, 不重新上传。
    async fn copy_files(&self, account_id: &str, ids: &[String], parent_id: &str) -> AppResult<()> {
        self.store()?;
        for id in ids {
            self.copy_node(account_id, id.clone(), parent_id.to_owned(), 0)
                .await?;
        }
        Ok(())
    }

    /// 在同一目录里创建副本。
    async fn duplicate_file(&self, account_id: &str, id: &str) -> AppResult<()> {
        let n = self.file_node(account_id, id).await?;
        self.copy_node(account_id, id.to_owned(), n.parent_id, 0)
            .await
    }

    fn copy_node<'a>(
        &'a self,
        account_id: &'a str,
        id: String,
        parent_id: String,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = AppResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_COPY_DEPTH {
                return Err(AppError::new(2124, "folder nesting too deep"));
            }
            let n = self.file_node(account_id, &id).await?;
            // 目录不能复制进它自己或它的子目录。
            let (acc, from, into) = (account_id.to_owned(), id.clone(), parent_id.clone());
            let inside = self
                .with_store(move |st| {
                    let mut p = into;
                    while !p.is_empty() {
                        if p == from {
                            return Ok(true);
                        }
                        match st.file_node_by_id(&acc, &p) {
                            Ok(parent) => p = parent.parent_id,
                            Err(_) => break,
                        }
                    }
                    Ok(false)
                })
                .await?;
            if inside {
                return Err(AppError::new(2120, "cannot copy a folder into itself"));
            }
            let name = self.free_name(account_id, &parent_id, &n.name).await?;
            let s = self.pim_syncer(account_id).await?;
            let mut obj = object(json!({"parentId": nullable(&parent_id), "name": name}));
            if !n.is_directory {
                obj.insert("blobId".into(), json!(n.blob_id));
                obj.insert("type".into(), json!(n.content_type));
            }
            let mut create = Creates::new();
            create.insert("c".into(), Value::Object(obj));
            let created = set_pim(
                &s,
                account_id,
                FILE_NODE,
                &create,
                &Updates::new(),
                &[],
                &Map::new(),
            )
            .await?;
            if !n.is_directory {
                return Ok(());
            }
            let new_parent = created.get("c").cloned().unwrap_or_default();
            let (acc, dir) = (account_id.to_owned(), id.clone());
            let children = self
                .with_store(move |st| Ok(st.file_nodes(&acc, &dir)?))
                .await?;
            for c in children {
                self.copy_node(account_id, c.id, new_parent.clone(), depth + 1)
                    .await?;
            }
            Ok(())
        })
    }

    /// 上传本地文件或整个文件夹 (递归) 到目录, 返回上传的文件数。用于从资源管理器拖入与「上传文件夹」。
    pub(super) async fn upload_paths(
        &self,
        account_id: &str,
        parent_id: &str,
        paths: &[PathBuf],
    ) -> AppResult<usize> {
        let mut count = 0;
        for p in paths {
            count += self
                .upload_path(account_id, parent_id.to_owned(), p.clone())
                .await?;
        }
        Ok(count)
    }

    fn upload_path<'a>(
        &'a self,
        account_id: &'a str,
        parent_id: String,
        path: PathBuf,
    ) -> UploadFuture<'a> {
        Box::pin(async move {
            let meta = tokio::fs::metadata(&path)
                .await
                .map_err(|err| read_error(&path, &err))?;
            let name = self
                .free_name(account_id, &parent_id, &base_name(&path))
                .await?;
            let s = self.pim_syncer(account_id).await?;

            if !meta.is_dir() {
                return self
                    .upload_one(&s, account_id, &parent_id, &path, &name, meta.len())
                    .await
                    .map(|()| 1);
            }

            let mut entries = Vec::new();
            let mut dir = tokio::fs::read_dir(&path)
                .await
                .map_err(|err| read_error(&path, &err))?;
            while let Some(e) = dir
                .next_entry()
                .await
                .map_err(|err| read_error(&path, &err))?
            {
                entries.push(e.path());
            }
            // Go 的 os.ReadDir 按文件名排序。
            entries.sort();
            if entries.len() > MAX_UPLOAD_ENTRIES {
                return Err(AppError::new(2123, format!("{name} has too many entries")));
            }
            let mut create = Creates::new();
            create.insert(
                "d".into(),
                json!({"parentId": nullable(&parent_id), "name": name}),
            );
            let created = set_pim(
                &s,
                account_id,
                FILE_NODE,
                &create,
                &Updates::new(),
                &[],
                &Map::new(),
            )
            .await?;
            let dir = created.get("d").cloned().unwrap_or_default();
            let mut count = 0;
            for e in entries {
                count += self.upload_path(account_id, dir.clone(), e).await?;
            }
            Ok(count)
        })
    }

    /// 上传一个本地文件并在目录里建节点。
    pub(super) async fn upload_one(
        &self,
        s: &Syncer,
        account_id: &str,
        parent_id: &str,
        path: &Path,
        name: &str,
        size: u64,
    ) -> AppResult<()> {
        let limit = s.max_upload_bytes();
        if limit > 0 && size > limit {
            return Err(too_large(name, size, limit));
        }
        let data = tokio::fs::read(path)
            .await
            .map_err(|err| read_error(path, &err))?;
        let up = s
            .upload_blob(account_id, &attachment_type(path, ""), data)
            .await?;
        let mut create = Creates::new();
        create.insert(
            "f".into(),
            json!({
                "parentId": nullable(parent_id), "name": name, "blobId": up.blob_id,
                "type": attachment_type(path, &up.content_type),
            }),
        );
        self.set_files(account_id, create, Updates::new(), &[])
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sizes_like_go() {
        let mut used = HashSet::from(["报告.docx".to_owned(), "报告 (2).docx".to_owned()]);
        assert_eq!(unique_name("报告.docx", &mut used), "报告 (3).docx");
        assert_eq!(unique_name("README", &mut used), "README");
        assert_eq!(unique_name("readme", &mut used), "readme (2)");
        assert_eq!(split_ext("a.tar.gz"), ("a.tar", ".gz"));
        assert_eq!(split_ext(".bashrc"), ("", ".bashrc"));
        assert_eq!(human_size(1536), "1 KB");
        assert_eq!(human_size(3 << 20), "3.0 MB");
        assert!(valid_file_name("a/b").is_err());
        assert!(valid_file_name("..").is_err());
        assert!(valid_file_name("ok.txt").is_ok());
        assert_eq!(nullable(""), Value::Null);
        assert_eq!(attachment_type(Path::new("x.PDF"), ""), "application/pdf");
        assert_eq!(attachment_type(Path::new("x.txt"), ""), "text/plain");
        assert_eq!(
            attachment_type(Path::new("x.unknown"), "Image/PNG; x=y"),
            "image/png"
        );
        assert_eq!(
            attachment_type(Path::new("x"), ""),
            "application/octet-stream"
        );
    }
}
