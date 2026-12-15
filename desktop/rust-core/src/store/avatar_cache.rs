//! 发件人头像缓存。
//!
//! key 形如 "g:<邮箱哈希>" (Gravatar) 或 "f:<可注册域>" (域名图标)。`missing` 是负缓存:
//! 绝大多数企业发件人没有 Gravatar, 不记下 "查过没有", 每次滚动列表都会对同一批地址重复发请求。

use rusqlite::{OptionalExtension, params};

use super::{Store, StoreError, StoreResult};

/// 一条头像缓存。`missing` 为真表示上游确认没有该头像。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedAvatar {
    pub content_type: String,
    pub data: Vec<u8>,
    pub missing: bool,
    pub fetched_at: jiff::Timestamp,
}

impl Store {
    /// 读缓存, 不存在时返回 `None`。
    pub fn avatar(&self, key: &str) -> StoreResult<Option<CachedAvatar>> {
        self.read(|db| {
            let row = db
                .query_row(
                    "SELECT content_type, data, missing, fetched_at FROM avatar_cache WHERE key = ?",
                    params![key],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<Vec<u8>>>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(row.map(|(content_type, data, missing, fetched)| CachedAvatar {
                content_type,
                data: data.unwrap_or_default(),
                missing: missing != 0,
                fetched_at: jiff::Timestamp::from_second(fetched)
                    .unwrap_or(jiff::Timestamp::UNIX_EPOCH),
            }))
        })
    }

    /// 写入或覆盖一条头像缓存。抓取时间一律记为当前时间, 不取 `a.fetched_at`。
    pub fn put_avatar(&self, key: &str, a: &CachedAvatar) -> StoreResult<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO avatar_cache (key, content_type, data, missing, fetched_at)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (key) DO UPDATE SET
                    content_type = excluded.content_type,
                    data         = excluded.data,
                    missing      = excluded.missing,
                    fetched_at   = excluded.fetched_at",
                params![
                    key,
                    a.content_type,
                    // 没有数据 (负缓存) 写 NULL, 与 Go 写 nil 切片相同。
                    (!a.data.is_empty()).then_some(&a.data),
                    i64::from(a.missing),
                    jiff::Timestamp::now().as_second()
                ],
            )
            .map_err(StoreError::query)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::CachedAvatar;
    use crate::store::testing;

    #[test]
    fn avatar_cache_round_trip() {
        let (store, _dir) = testing::open();
        assert_eq!(store.avatar("g:x").unwrap(), None);
        store
            .put_avatar(
                "g:x",
                &CachedAvatar {
                    content_type: "image/png".to_owned(),
                    data: vec![1, 2, 3],
                    missing: false,
                    fetched_at: jiff::Timestamp::UNIX_EPOCH,
                },
            )
            .unwrap();
        let got = store.avatar("g:x").unwrap().unwrap();
        assert_eq!(got.data, [1, 2, 3]);
        assert!(!got.missing);
        assert!(got.fetched_at > jiff::Timestamp::UNIX_EPOCH);
    }
}
