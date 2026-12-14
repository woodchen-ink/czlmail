//! 给界面与 MCP 的数据结构。JSON 字段名与 Go 版的 json tag 相同, 记录也按这个格式存进 notes.db。

use serde::{Deserialize, Serialize};

use super::ids::now_ms;

pub const MAX_TEXT: usize = 4 << 20;
pub const MAX_ATTACHMENT: usize = 25 << 20;

fn is_zero(n: &i64) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 只存本机; 开启笔记不会顺带开启 MCP。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub enabled: bool,
    pub allow_read: bool,
    pub allow_write: bool,
}

/// 一个个人账号与远端一个已有目录的绑定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Vault {
    pub id: String,
    pub account_id: String,
    pub root_id: String,
    pub name: String,
    pub error: String,
    pub synced_at: i64,
    /// 需要用户处理的条目数; 只在返回的副本上填。
    pub problems: i64,
}

/// 持久的本地覆盖层。`base` 是上次核对时的远端元数据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub vault_id: String,
    pub parent_id: String,
    pub name: String,
    pub directory: bool,
    pub attachment: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub blob_key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: i64,
    pub revision: i64,
    pub modified: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub created: i64,
    pub status: String,
    pub remote_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Node>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<Node>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub remote_content: String,
    pub deleted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub original_parent: String,
    pub uncertain: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<Node>,
    /// 随 `intent` 发出的正文摘要: 响应丢失的写入按内容认领, 服务器会替换上传的 blob id。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub intent_hash: String,
    /// 上次尝试的失败类别 (没有失败为空), 见 failure.rs。`sync_detail` 只在详情里显示服务器原话。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sync_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sync_detail: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub sync_attempts: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub sync_retry_at: i64,
    /// 由模板生成 (今天的日记)。与 `revision == 1` 一起表示用户没动过, 别处新建的同名笔记可以替换它。
    #[serde(skip_serializing_if = "is_false")]
    pub generated: bool,
    /// `path` 与 `snippet` 只在返回的副本上填, 从不落库。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub snippet: String,
}

/// 远端元数据; 内容版本是不可变的 blob 标识。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Node {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub directory: bool,
    pub blob_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: i64,
    /// 服务器时间 (Unix 毫秒) 只用于显示, 从不参与同步判断。
    #[serde(skip_serializing_if = "is_zero")]
    pub created: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub modified: i64,
}

/// 账号级一致的 FileNode 状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub state: String,
    pub nodes: Vec<Node>,
}

/// 明确标出比较的是缓存还是实时的远端版本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    pub local: Entry,
    pub remote: Option<Node>,
    pub remote_content: String,
    pub remote_version: String,
    pub stale: bool,
}

/// 界面与 MCP 共用的比较并交换写入。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Edit {
    pub vault_id: String,
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub content: String,
    pub expected_revision: i64,
    pub idempotency_key: String,
    /// 名字被占用时 `create` 依次改用 " 2"、" 3"…, 而不是拒绝。
    #[serde(skip_serializing_if = "is_false")]
    pub unique: bool,
}

/// 在名字变成跨设备路径之前拒绝各平台不认的名字。
pub(super) fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.trim() != name
        || name.contains(['/', '\\', '\0', '<', '>', ':', '"', '|', '?', '*'])
        || name.ends_with('.')
    {
        return false;
    }
    if name.chars().any(|c| u32::from(c) < 32) {
        return false;
    }
    let stem = crate::gostrings::to_upper(name.split('.').next().unwrap_or_default());
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return false;
    }
    if (1..=9).any(|i| stem == format!("COM{i}") || stem == format!("LPT{i}")) {
        return false;
    }
    name.len() <= 240
}

/// 给本地元数据打时间戳; 时间从不裁决同步。新条目在这里取创建时间, 除非服务器已经给了。
pub(super) fn stamp(e: &mut Entry) {
    e.modified = now_ms();
    if e.revision == 0 && e.created == 0 {
        e.created = e.modified;
    }
    e.revision += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names() {
        for good in ["中文.md", "a b.md", "assets", ".czl-trash", "COM10"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in [
            "", ".", "..", " a", "a ", "a/b", "a:b", "a.", "con", "Com1.txt", "lpt9", "a\u{1}b",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(!valid_name(&"x".repeat(241)));
    }

    #[test]
    fn entry_json_matches_go_tags() {
        let e = Entry {
            id: "1".into(),
            kind: "text/markdown".into(),
            ..Entry::default()
        };
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(
            json,
            r#"{"id":"1","vaultId":"","parentId":"","name":"","directory":false,"attachment":false,"type":"text/markdown","size":0,"revision":0,"modified":0,"status":"","remoteId":"","deleted":false,"uncertain":false}"#
        );
        let back: Entry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }

    /// Go 版 `json.Marshal(Entry)` 写进 notes.db 的原文 (由 Go 实际输出): Rust 读进来再写回逐字节相同,
    /// 幂等请求的摘要也与 Go 相同。
    #[test]
    fn records_round_trip_with_go() {
        let go = r#"{"id":"e","vaultId":"v","parentId":"p","name":"a\u003cb\u003e.md","directory":false,"attachment":false,"content":"x \u0026 y","blobKey":"k","type":"t","size":1,"revision":2,"modified":3,"created":4,"status":"pending","remoteId":"n1","base":{"id":"n1","parentId":"root","name":"a\u003cb\u003e.md","directory":false,"blobId":"b","type":"text/markdown","size":3,"created":1,"modified":2},"baseHash":"h","remote":{"id":"n1","parentId":"root","name":"a\u003cb\u003e.md","directory":false,"blobId":"b","type":"text/markdown","size":3,"created":1,"modified":2},"remoteContent":"rc","deleted":true,"originalParent":"op","uncertain":true,"intent":{"id":"n1","parentId":"root","name":"a\u003cb\u003e.md","directory":false,"blobId":"b","type":"text/markdown","size":3,"created":1,"modified":2},"intentHash":"ih","syncError":"temporary","syncDetail":"d","syncAttempts":1,"syncRetryAt":5,"generated":true}"#;
        let e: Entry = serde_json::from_str(go).unwrap();
        assert_eq!(e.name, "a<b>.md");
        assert_eq!(crate::notes::ids::go_json(&e).unwrap(), go);

        #[derive(Serialize)]
        struct CreateRequest<'a> {
            #[serde(rename = "Edit")]
            edit: &'a Edit,
            #[serde(rename = "Directory")]
            directory: bool,
        }
        let edit = Edit {
            vault_id: "v".into(),
            name: "n".into(),
            content: "<c>".into(),
            unique: true,
            ..Edit::default()
        };
        assert_eq!(
            crate::notes::ids::digest(&CreateRequest {
                edit: &edit,
                directory: true
            }),
            "ce83663a7eaeb83367042cb18ce1fe2eaf0be965c8e1bd556525d08660e39ecf"
        );
    }
}
