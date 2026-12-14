//! 邮件译文缓存 (账号 + 邮件 + 目标语言)。

use rusqlite::{OptionalExtension, params};

use super::{Store, StoreError, StoreResult};

impl Store {
    /// 读取缓存的译文, 没有时返回空串。内容格式由界面决定。
    pub fn translation(
        &self,
        account_id: &str,
        email_id: &str,
        language: &str,
    ) -> StoreResult<String> {
        self.read(|db| {
            let content: Option<String> = db
                .query_row(
                    "SELECT content FROM translations WHERE account_id = ? AND email_id = ? AND language = ?",
                    params![account_id, email_id, language],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(content.unwrap_or_default())
        })
    }

    /// 写入或覆盖译文缓存。
    pub fn save_translation(
        &self,
        account_id: &str,
        email_id: &str,
        language: &str,
        content: &str,
    ) -> StoreResult<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO translations (account_id, email_id, language, content, created_at)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (account_id, email_id, language) DO UPDATE SET content = excluded.content, created_at = excluded.created_at",
                params![
                    account_id,
                    email_id,
                    language,
                    content,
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
    use crate::store::testing;

    #[test]
    fn translation_round_trip() {
        let (store, _dir) = testing::open();
        assert_eq!(store.translation("a", "e", "en").unwrap(), "");
        store.save_translation("a", "e", "en", "[1]").unwrap();
        store.save_translation("a", "e", "en", "[2]").unwrap();
        assert_eq!(store.translation("a", "e", "en").unwrap(), "[2]");
        assert_eq!(store.translation("a", "e", "cs").unwrap(), "");
    }
}
