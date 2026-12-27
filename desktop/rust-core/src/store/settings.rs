//! 应用设置 (`app_settings` 键值表)。每条带修改时间, 供跨设备同步按 "最后修改者胜" 合并。

use std::collections::HashMap;

use rusqlite::{OptionalExtension, Transaction, params};

use super::{Store, StoreError, StoreResult};

/// 是否开启本地 MCP 端点。默认关闭: 开启后本机任何拿到令牌的程序都能读邮件。
pub const SETTING_MCP_ENABLED: &str = "mcpEnabled";
/// 是否允许经 MCP 发信。默认关闭。
pub const SETTING_MCP_ALLOW_SEND: &str = "mcpAllowSend";
/// 是否允许经 MCP 移动/删除邮件、修改删除日程与任务、回复邀请。默认关闭。
pub const SETTING_MCP_ALLOW_MODIFY: &str = "mcpAllowModify";
/// 是否允许经 MCP 把本机文件附到草稿上。默认关闭, 只管这台电脑, 不同步:
/// 开了之后 AI 能读到本机文件的内容 (附进草稿再用 read_attachment 读)。
pub const SETTING_MCP_ALLOW_LOCAL_FILES: &str = "mcpAllowLocalFiles";
/// MCP 端点的访问令牌。
pub const SETTING_MCP_TOKEN: &str = "mcpToken";
/// 收藏的文件, JSON 数组, 元素为 "账号/节点id"。
pub const SETTING_FILE_FAVORITES: &str = "fileFavorites";
/// 从收件人候选中移除的地址, JSON 对象: 小写地址 → 移除时间 (Unix 秒)。只存在本机, 不同步。
pub const SETTING_HIDDEN_RECIPIENTS: &str = "hiddenRecipients";
/// 上次检查更新的时间 (Unix 秒)。
pub const SETTING_UPDATE_CHECKED_AT: &str = "updateCheckedAt";

/// 带修改时间的设置值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimedSetting {
    pub value: String,
    pub updated_at: i64,
}

const UPSERT_SETTING: &str = "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?)
     ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at";

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// 写布尔设置 (存成 "true" / "false")。
pub fn set_bool_setting(tx: &Transaction<'_>, key: &str, value: bool) -> StoreResult<()> {
    let v = if value { "true" } else { "false" };
    tx.execute(UPSERT_SETTING, params![key, v, now()])
        .map_err(StoreError::query)?;
    Ok(())
}

/// 写入从远端合并来的设置, 保留其原有的修改时间。
/// 与 [`Store::set_string_setting`] 不同: 后者代表本地修改, 会把时间改成当前时间。
pub fn put_timed_setting(tx: &Transaction<'_>, key: &str, v: &TimedSetting) -> StoreResult<()> {
    tx.execute(UPSERT_SETTING, params![key, v.value, v.updated_at])
        .map_err(StoreError::query)?;
    Ok(())
}

/// 删除一个设置; 没有这个键也算成功。
pub(super) fn delete_setting(tx: &Transaction<'_>, key: &str) -> StoreResult<()> {
    tx.execute("DELETE FROM app_settings WHERE key = ?", params![key])
        .map_err(StoreError::query)?;
    Ok(())
}

/// 在给定事务里删除键以 `prefix` 开头的全部设置。
pub(super) fn delete_prefixed_settings(tx: &Transaction<'_>, prefix: &str) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM app_settings WHERE substr(key, 1, ?) = ?",
        params![prefix_len(prefix), prefix],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

impl Store {
    /// 读字符串设置, 不存在时返回 [`StoreError::NotFound`]。
    pub fn string_setting(&self, key: &str) -> StoreResult<String> {
        self.read(|db| {
            db.query_row(
                "SELECT value FROM app_settings WHERE key = ?",
                params![key],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })
    }

    /// 写字符串设置 (本地修改, 修改时间取当前时间)。
    pub fn set_string_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        self.write(|tx| {
            tx.execute(UPSERT_SETTING, params![key, value, now()])
                .map_err(StoreError::query)?;
            Ok(())
        })
    }

    /// 读布尔设置, 未设置时返回 `fallback`。只有 "true" 算真。
    pub fn bool_setting(&self, key: &str, fallback: bool) -> StoreResult<bool> {
        self.read(|db| {
            let v: Option<String> = db
                .query_row(
                    "SELECT value FROM app_settings WHERE key = ?",
                    params![key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(v.map_or(fallback, |v| v == "true"))
        })
    }

    /// 在独立事务里写布尔设置。
    pub fn set_bool_setting_now(&self, key: &str, value: bool) -> StoreResult<()> {
        self.write(|tx| set_bool_setting(tx, key, value))
    }

    /// 读取给定键的值与修改时间, 未设置的键不出现在结果里。
    /// 在一个读事务里读完: 逐条各读各的快照, 可能看到另一处一次写入的多个键只写了一半。
    pub fn timed_settings(&self, keys: &[&str]) -> StoreResult<HashMap<String, TimedSetting>> {
        self.read(|db| {
            let tx = db.unchecked_transaction().map_err(StoreError::query)?;
            let mut stmt = tx
                .prepare("SELECT value, updated_at FROM app_settings WHERE key = ?")
                .map_err(StoreError::query)?;
            let mut out = HashMap::with_capacity(keys.len());
            for &key in keys {
                let found = stmt
                    .query_row(params![key], |row| {
                        Ok(TimedSetting {
                            value: row.get(0)?,
                            updated_at: row.get(1)?,
                        })
                    })
                    .optional()
                    .map_err(StoreError::query)?;
                if let Some(v) = found {
                    out.insert(key.to_owned(), v);
                }
            }
            Ok(out)
        })
    }

    /// 读取键以 `prefix` 开头的全部设置及其修改时间, 结果的键去掉 `prefix`。
    pub fn timed_settings_with_prefix(
        &self,
        prefix: &str,
    ) -> StoreResult<HashMap<String, TimedSetting>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT key, value, updated_at FROM app_settings WHERE substr(key, 1, ?) = ?",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![prefix_len(prefix), prefix], |row| {
                    let key: String = row.get(0)?;
                    Ok((
                        key.get(prefix.len()..).unwrap_or_default().to_owned(),
                        TimedSetting {
                            value: row.get(1)?,
                            updated_at: row.get(2)?,
                        },
                    ))
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<_, _>>().map_err(StoreError::query)
        })
    }

    /// 删除键以 `prefix` 开头的全部设置。
    pub fn delete_settings_with_prefix(&self, prefix: &str) -> StoreResult<()> {
        self.write(|tx| delete_prefixed_settings(tx, prefix))
    }
}

/// SQLite 的 `substr` 对文本按字符计数, 所以按字符数算 (与 `remove_sign_in_data` 一致)。
/// 现有前缀都是 ASCII, 与 Go 按字节数相同; 前缀里有非 ASCII 时按字节数会一条也匹配不上。
fn prefix_len(prefix: &str) -> i64 {
    i64::try_from(prefix.chars().count()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{TimedSetting, put_timed_setting};
    use crate::store::{StoreError, testing};

    #[test]
    fn string_and_bool_settings() {
        let (store, _dir) = testing::open();
        assert!(matches!(
            store.string_setting("k"),
            Err(StoreError::NotFound)
        ));
        store.set_string_setting("k", "v").unwrap();
        assert_eq!(store.string_setting("k").unwrap(), "v");

        assert!(store.bool_setting("b", true).unwrap());
        store.set_bool_setting_now("b", false).unwrap();
        assert!(!store.bool_setting("b", true).unwrap());
        store.set_string_setting("b", "yes").unwrap();
        assert!(!store.bool_setting("b", true).unwrap());
    }

    #[test]
    fn timed_settings_keep_remote_time() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                put_timed_setting(
                    tx,
                    "messageTag:work",
                    &TimedSetting {
                        value: "a".to_owned(),
                        updated_at: 42,
                    },
                )?;
                put_timed_setting(
                    tx,
                    "messageTag:home",
                    &TimedSetting {
                        value: "b".to_owned(),
                        updated_at: 7,
                    },
                )?;
                put_timed_setting(
                    tx,
                    "other",
                    &TimedSetting {
                        value: "c".to_owned(),
                        updated_at: 1,
                    },
                )
            })
            .unwrap();

        let got = store.timed_settings(&["other", "missing"]).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["other"].updated_at, 1);

        let tags = store.timed_settings_with_prefix("messageTag:").unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags["work"].value, "a");
        assert_eq!(tags["work"].updated_at, 42);

        // 非 ASCII 前缀也按字符匹配 (substr 按字符计)。
        store
            .write(|tx| {
                put_timed_setting(
                    tx,
                    "签名:a",
                    &TimedSetting {
                        value: "x".to_owned(),
                        updated_at: 1,
                    },
                )
            })
            .unwrap();
        assert_eq!(store.timed_settings_with_prefix("签名:").unwrap().len(), 1);
        store.delete_settings_with_prefix("签名:").unwrap();
        assert!(
            store
                .timed_settings_with_prefix("签名:")
                .unwrap()
                .is_empty()
        );
        store.delete_settings_with_prefix("messageTag:").unwrap();
        assert!(
            store
                .timed_settings_with_prefix("messageTag:")
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.string_setting("other").unwrap(), "c");
    }
}
