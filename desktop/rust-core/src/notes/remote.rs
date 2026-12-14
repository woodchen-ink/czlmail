//! 远端访问。笔记模块不自己发 JMAP 请求: 由同步器实现这些 trait (Go 版在 `desktop/notes.go`),
//! 错误一律归到本模块的错误码 (网络问题 Unavailable, 写入结果不明 Uncertain, state 变了 StateChanged…)。

use async_trait::async_trait;

use super::{
    error::NoteResult,
    model::{Node, Snapshot},
};

/// 必须提供条件写入; 无条件写入不是兜底方案。
/// `set` 对已有文件且 `node.blob_id` 为空时只改名字与位置, 保留内容。
#[async_trait]
pub trait Remote: Send + Sync {
    /// 整个账号的 FileNode 列表与一致的 state。
    async fn snapshot(&self, account: &str) -> NoteResult<Snapshot>;
    /// 下载 blob, 超过 `limit` 字节报 TooLarge。
    async fn download(&self, account: &str, blob: &str, limit: usize) -> NoteResult<Vec<u8>>;
    /// 上传内容, 返回 blob id。
    async fn upload(&self, account: &str, data: &[u8]) -> NoteResult<String>;
    /// 以 `state` 为前提创建 (`id` 为空) 或修改一个节点, 返回服务器上的结果。
    async fn set(&self, account: &str, state: &str, id: &str, node: Node) -> NoteResult<Node>;

    /// 可选能力: 增量变化, 代替整表列出。
    fn changer(&self) -> Option<&dyn Changer> {
        None
    }

    /// 可选能力: 只读一个对象与当前 state。
    fn inspector(&self) -> Option<&dyn Inspector> {
        None
    }
}

/// 从已知 state 起远端的变化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    pub state: String,
    pub changed: Vec<Node>,
    pub destroyed: Vec<String>,
}

/// 任何错误都让调用方退回 [`Remote::snapshot`]。
#[async_trait]
pub trait Changer: Send + Sync {
    async fn changes(&self, account: &str, since: &str) -> NoteResult<Delta>;
}

/// 每次写入前读目标对象与 state, 不必为每次上传列出整个账号。
#[async_trait]
pub trait Inspector: Send + Sync {
    /// `id` 为空时只取 state。
    async fn inspect(&self, account: &str, id: &str) -> NoteResult<Snapshot>;
}
