use jiff::Timestamp;

use crate::store::{Store, StoreResult};

/// 一条头像缓存, 与缓存库 `avatar_cache` 表的行是同一个类型。`missing` 为真表示上游确认没有该头像。
pub use crate::store::CachedAvatar;

impl CachedAvatar {
    pub(crate) fn image(content_type: impl Into<String>, data: Vec<u8>) -> Self {
        Self {
            content_type: content_type.into(),
            data,
            missing: false,
            fetched_at: Timestamp::now(),
        }
    }

    pub(crate) fn missing() -> Self {
        Self {
            content_type: String::new(),
            data: Vec::new(),
            missing: true,
            fetched_at: Timestamp::now(),
        }
    }
}

/// 头像缓存的读写, 由缓存库的 `avatar_cache` 表实现 (Go 版 `store.Avatar` / `store.PutAvatar`)。
/// 同步接口, 调用方在 `spawn_blocking` 里调。
pub trait AvatarCache: Send + Sync {
    /// 读缓存, 不存在时返回 `Ok(None)`。
    fn avatar(&self, key: &str) -> StoreResult<Option<CachedAvatar>>;

    /// 写入或覆盖一条缓存。`fetched_at` 一律记为写入时刻, 不取传入值。
    fn put_avatar(&self, key: &str, avatar: &CachedAvatar) -> StoreResult<()>;
}

impl AvatarCache for Store {
    fn avatar(&self, key: &str) -> StoreResult<Option<CachedAvatar>> {
        Store::avatar(self, key)
    }

    fn put_avatar(&self, key: &str, avatar: &CachedAvatar) -> StoreResult<()> {
        Store::put_avatar(self, key, avatar)
    }
}
