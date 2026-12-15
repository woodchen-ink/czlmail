//! 网盘文件节点。`raw_json` 存服务器原文, 用来判断服务器的 FileNode 写法。

use rusqlite::{Connection, OptionalExtension, Params, Transaction, params};
use serde::Serialize;

use crate::gostrings::to_lower;

use super::{
    Store, StoreError, StoreResult,
    pim_objects::{MyRights, decode_rights, encode_rights},
    sql_util::escape_like,
};

/// 文件或目录。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNode {
    pub account_id: String,
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub is_directory: bool,
    pub content_type: String,
    pub blob_id: String,
    pub size: i64,
    pub created: i64,
    pub modified: i64,
    pub role: String,
    pub my_rights: MyRights,
}

/// 写入文件节点, 每个节点连同它的服务器原文。
pub fn upsert_file_nodes(
    tx: &Transaction<'_>,
    account_id: &str,
    nodes: &[(FileNode, String)],
) -> StoreResult<()> {
    let mut stmt = tx
        .prepare(
            "INSERT INTO file_nodes (account_id, id, parent_id, name, type, blob_id, size, created_at, modified_at,
                                     my_rights, raw_json, content_type, role)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (account_id, id) DO UPDATE SET
                parent_id = excluded.parent_id, name = excluded.name, type = excluded.type,
                blob_id = excluded.blob_id, size = excluded.size, created_at = excluded.created_at,
                modified_at = excluded.modified_at, my_rights = excluded.my_rights, raw_json = excluded.raw_json,
                content_type = excluded.content_type, role = excluded.role",
        )
        .map_err(StoreError::query)?;
    for (n, raw) in nodes {
        // 根目录下的节点 parent_id 落 NULL, 查询按 IS NULL 取根。
        let parent = (!n.parent_id.is_empty()).then_some(n.parent_id.as_str());
        let kind = if n.is_directory { "directory" } else { "file" };
        stmt.execute(params![
            account_id,
            n.id,
            parent,
            n.name,
            kind,
            n.blob_id,
            n.size,
            n.created,
            n.modified,
            encode_rights(&n.my_rights)?,
            raw,
            n.content_type,
            n.role,
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

const FILE_NODE_COLUMNS: &str =
    "account_id, id, COALESCE(parent_id, ''), name, type, blob_id, size,
    created_at, modified_at, content_type, role, my_rights";

fn scan_file_nodes(db: &Connection, sql: &str, args: impl Params) -> StoreResult<Vec<FileNode>> {
    let mut stmt = db.prepare(sql).map_err(StoreError::query)?;
    let rows = stmt
        .query_map(args, |row| {
            Ok(FileNode {
                account_id: row.get(0)?,
                id: row.get(1)?,
                parent_id: row.get(2)?,
                name: row.get(3)?,
                is_directory: row.get::<_, String>(4)? == "directory",
                blob_id: row.get(5)?,
                size: row.get(6)?,
                created: row.get(7)?,
                modified: row.get(8)?,
                content_type: row.get(9)?,
                role: row.get(10)?,
                my_rights: decode_rights(&row.get::<_, String>(11)?),
            })
        })
        .map_err(StoreError::query)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::query)
}

impl Store {
    /// 列出某目录的直接子节点, `parent_id` 为空表示根目录。目录在前。
    pub fn file_nodes(&self, account_id: &str, parent_id: &str) -> StoreResult<Vec<FileNode>> {
        self.read(|db| {
            if parent_id.is_empty() {
                scan_file_nodes(
                    db,
                    &format!(
                        "SELECT {FILE_NODE_COLUMNS} FROM file_nodes WHERE account_id = ? AND parent_id IS NULL
                         ORDER BY type = 'file', name COLLATE NOCASE"
                    ),
                    params![account_id],
                )
            } else {
                scan_file_nodes(
                    db,
                    &format!(
                        "SELECT {FILE_NODE_COLUMNS} FROM file_nodes WHERE account_id = ? AND parent_id = ?
                         ORDER BY type = 'file', name COLLATE NOCASE"
                    ),
                    params![account_id, parent_id],
                )
            }
        })
    }

    /// 读单个节点, 没有时返回 [`StoreError::NotFound`]。
    pub fn file_node_by_id(&self, account_id: &str, id: &str) -> StoreResult<FileNode> {
        let list = self.read(|db| {
            scan_file_nodes(
                db,
                &format!(
                    "SELECT {FILE_NODE_COLUMNS} FROM file_nodes WHERE account_id = ? AND id = ?"
                ),
                params![account_id, id],
            )
        })?;
        list.into_iter().next().ok_or(StoreError::NotFound)
    }

    /// 按父目录与名称找节点, 用于模板同步文件这类固定路径。没有时返回 [`StoreError::NotFound`]。
    pub fn file_node_by_name(
        &self,
        account_id: &str,
        parent_id: &str,
        name: &str,
    ) -> StoreResult<FileNode> {
        let list = self.read(|db| {
            if parent_id.is_empty() {
                scan_file_nodes(
                    db,
                    &format!(
                        "SELECT {FILE_NODE_COLUMNS} FROM file_nodes WHERE account_id = ? AND name = ? AND parent_id IS NULL"
                    ),
                    params![account_id, name],
                )
            } else {
                scan_file_nodes(
                    db,
                    &format!(
                        "SELECT {FILE_NODE_COLUMNS} FROM file_nodes WHERE account_id = ? AND name = ? AND parent_id = ?"
                    ),
                    params![account_id, name, parent_id],
                )
            }
        })?;
        list.into_iter().next().ok_or(StoreError::NotFound)
    }

    /// 该账号任意一个文件节点的服务器原文, 用来判断服务器的 FileNode 写法; 没有缓存时返回空串。
    pub fn file_node_raw_sample(&self, account_id: &str) -> StoreResult<String> {
        self.read(|db| {
            let raw: Option<String> = db
                .query_row(
                    "SELECT raw_json FROM file_nodes WHERE account_id = ? AND raw_json <> '' LIMIT 1",
                    params![account_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(raw.unwrap_or_default())
        })
    }

    /// 按名称检索文件。
    pub fn search_file_nodes(
        &self,
        account_id: &str,
        query: &str,
        limit: i64,
    ) -> StoreResult<Vec<FileNode>> {
        let like = format!("%{}%", escape_like(&to_lower(query)));
        self.read(|db| {
            scan_file_nodes(
                db,
                &format!(
                    r"SELECT {FILE_NODE_COLUMNS} FROM file_nodes
                      WHERE account_id = ? AND LOWER(name) LIKE ? ESCAPE '\'
                      ORDER BY type = 'file', name COLLATE NOCASE LIMIT ?"
                ),
                params![account_id, like, limit],
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{FileNode, upsert_file_nodes};
    use crate::store::{StoreError, testing};

    fn node(id: &str, parent: &str, name: &str, dir: bool) -> (FileNode, String) {
        (
            FileNode {
                id: id.to_owned(),
                parent_id: parent.to_owned(),
                name: name.to_owned(),
                is_directory: dir,
                ..FileNode::default()
            },
            format!(r#"{{"id":"{id}"}}"#),
        )
    }

    #[test]
    fn tree_queries() {
        let (store, _dir) = testing::open();
        assert_eq!(store.file_node_raw_sample("a").unwrap(), "");
        store
            .write(|tx| {
                upsert_file_nodes(
                    tx,
                    "a",
                    &[
                        node("f1", "", "b.txt", false),
                        node("d1", "", "Z dir", true),
                        node("f2", "d1", "email-templates.json", false),
                    ],
                )
            })
            .unwrap();

        let root: Vec<String> = store
            .file_nodes("a", "")
            .unwrap()
            .into_iter()
            .map(|n| n.id)
            .collect();
        // 目录在前。
        assert_eq!(root, ["d1", "f1"]);
        assert_eq!(store.file_nodes("a", "d1").unwrap().len(), 1);
        assert_eq!(
            store
                .file_node_by_name("a", "d1", "email-templates.json")
                .unwrap()
                .id,
            "f2"
        );
        assert!(matches!(
            store.file_node_by_name("a", "", "email-templates.json"),
            Err(StoreError::NotFound)
        ));
        assert!(store.file_node_by_id("a", "d1").unwrap().is_directory);
        assert!(matches!(
            store.file_node_by_id("a", "nope"),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            store.search_file_nodes("a", "TEMPLATES", 10).unwrap().len(),
            1
        );
        assert!(!store.file_node_raw_sample("a").unwrap().is_empty());
    }
}
