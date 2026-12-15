//! AI 设置、MCP 设置与日记设置跨设备同步 (Go 的 `ai_settings_sync.go`)。
//!
//! 做法与邮件模板一样: 存成个人网盘里的 `CZL Mail/ai-settings.json`, 逐项"最后修改者胜",
//! 时间取 app_settings.updated_at。
//!
//! API Key 也一并同步, 否则换台设备还得重新粘贴一遍; 本地仍只存系统钥匙串,
//! 它的修改时间另记在 aiApiKeyUpdatedAt 里。清除 Key 以空值同步, 别的设备也会清掉。
//! MCP 令牌不同步: 它只对本机的端点有效, 各设备的客户端配置各自独立。

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::{
    App,
    ai::{AI_KEYRING_KEY, SETTING_AI_KEY_UPDATED_AT},
    drive_sync::{
        DRIVE_SYNC_FOLDER, DRIVE_SYNC_TIMEOUT, TimedMerge, go_json_indent, iso_time, merge_timed,
        now_iso, parse_iso, retry_drive_sync, with_timeout,
    },
};
use crate::{
    AppError, AppResult,
    gojson::null_default,
    keychain::KeychainError,
    store::{
        SETTING_MCP_ALLOW_MODIFY, SETTING_MCP_ALLOW_SEND, SETTING_MCP_ENABLED, TimedSetting,
        put_timed_setting,
    },
};

const AI_SETTINGS_FILE_NAME: &str = "ai-settings.json";
const AI_SETTINGS_FILE_TYPE: &str = "czlmail-ai-settings";
/// API Key 在同步文件里的键名, 不对应 app_settings 的行。
const AI_SYNC_API_KEY: &str = "aiApiKey";

/// AI 或 MCP 设置被同步改动, 界面应重新读取。
pub(super) const EVENT_AI_SETTINGS_CHANGED: &str = "ai-settings:changed";

/// 参与同步的 app_settings 键 (日记的三项同 Go `api_notes_journal.go`)。
pub(super) const AI_SYNCED_SETTINGS: [&str; 12] = [
    "aiEnabled",
    "aiBaseUrl",
    "aiModel",
    "aiTranslateLang",
    "aiReasoningTranslate",
    "aiReasoningWrite",
    SETTING_MCP_ENABLED,
    SETTING_MCP_ALLOW_SEND,
    SETTING_MCP_ALLOW_MODIFY,
    "notesJournalFolder",
    "notesJournalName",
    "notesJournalTemplate",
];

const AI_MCP_SETTINGS: [&str; 3] = [
    SETTING_MCP_ENABLED,
    SETTING_MCP_ALLOW_SEND,
    SETTING_MCP_ALLOW_MODIFY,
];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AiSettingsFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(deserialize_with = "null_default")]
    settings: BTreeMap<String, AiSettingEntry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AiSettingEntry {
    #[serde(deserialize_with = "null_default")]
    value: String,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

fn key_error(what: &'static str, err: &KeychainError) -> AppError {
    tracing::error!(%err, what, "ai api key");
    AppError::new(2301, what)
}

/// 合并 AI 设置 (见 [`merge_timed`]); 远端有而本程序不认识的键原样保留, 新版本加的设置不会被旧版本抹掉。
fn merge_settings(
    local: &HashMap<String, TimedSetting>,
    remote: &HashMap<String, TimedSetting>,
) -> TimedMerge {
    let known = |k: &str| k == AI_SYNC_API_KEY || AI_SYNCED_SETTINGS.contains(&k);
    merge_timed(local, remote, Some(&known))
}

impl App {
    /// 立即与服务端合并 AI 与 MCP 设置。
    pub(super) async fn sync_ai_settings(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_ai_settings_once()).await
    }

    async fn sync_ai_settings_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(AI_SETTINGS_FILE_NAME).await?;
            let mut remote = HashMap::new();
            if let Some(data) = data {
                let f = serde_json::from_slice::<AiSettingsFile>(&data)
                    .ok()
                    .filter(|f| f.kind == AI_SETTINGS_FILE_TYPE)
                    .ok_or_else(|| {
                        AppError::new(
                            2163,
                            format!("{DRIVE_SYNC_FOLDER}/{AI_SETTINGS_FILE_NAME} is not an AI settings file"),
                        )
                    })?;
                for (k, e) in f.settings {
                    remote.insert(
                        k,
                        TimedSetting {
                            value: e.value,
                            updated_at: parse_iso(&e.updated_at),
                        },
                    );
                }
            }
            let (merge, mcp_changed) = self
                .blocking(move |a| {
                    let local = a.local_ai_settings()?;
                    let merge = merge_settings(&local, &remote);
                    let mcp_changed =
                        !merge.changes.is_empty() && a.apply_ai_settings(&merge.changes)?;
                    Ok((merge, mcp_changed))
                })
                .await?;
            if mcp_changed {
                // 别的设备改了 MCP 开关: 按新开关启停本机的端点 (Go 的 restartMCPFromSettings)。
                // 权限在每次调用工具时读取, 不必为它重启。
                self.restart_mcp_from_settings().await;
            }
            if !merge.remote_changed && file.exists() {
                return Ok(());
            }
            let out = AiSettingsFile {
                version: 1,
                kind: AI_SETTINGS_FILE_TYPE.to_owned(),
                exported_at: now_iso(),
                settings: merge
                    .merged
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            AiSettingEntry {
                                value: v.value,
                                updated_at: iso_time(v.updated_at),
                            },
                        )
                    })
                    .collect(),
            };
            file.write(go_json_indent(&out)?).await
        })
        .await
    }

    /// 本地参与同步的设置, 含钥匙串里的 API Key。在阻塞线程上调用。
    fn local_ai_settings(&self) -> AppResult<HashMap<String, TimedSetting>> {
        let store = self.store()?;
        let mut keys: Vec<&str> = AI_SYNCED_SETTINGS.to_vec();
        keys.push(SETTING_AI_KEY_UPDATED_AT);
        let mut local = store.timed_settings(&keys)?;
        let stamp = local.remove(SETTING_AI_KEY_UPDATED_AT);
        let key = match self.credentials.keychain().get(AI_KEYRING_KEY) {
            Ok(key) => key,
            Err(KeychainError::NotFound) => String::new(),
            Err(err) => return Err(key_error("read api key", &err)),
        };
        // 清除过的 Key 也要以空值参与合并, 删除才能传到别的设备。
        // 用户清除时一定记了时间; 时间为 0 而 Key 不在, 是钥匙串里的条目丢了
        // (系统凭据被清理等), 不是清除: 当作本机没有, 让远端的 Key 写回来, 也不把空值推给别的设备。
        let stamp = stamp.map_or(0, |s| s.updated_at);
        if !key.is_empty() || stamp > 0 {
            local.insert(
                AI_SYNC_API_KEY.to_owned(),
                TimedSetting {
                    value: key,
                    updated_at: stamp,
                },
            );
        }
        Ok(local)
    }

    /// 把远端较新的设置写回本地。返回 MCP 的设置是否变了 (调用方据此启停端点)。在阻塞线程上调用。
    fn apply_ai_settings(&self, changes: &BTreeMap<String, TimedSetting>) -> AppResult<bool> {
        let store = self.store()?;
        if let Some(v) = changes.get(AI_SYNC_API_KEY) {
            let keychain = self.credentials.keychain();
            if v.value.is_empty() {
                keychain
                    .delete_if_exists(AI_KEYRING_KEY)
                    .map_err(|e| key_error("delete api key", &e))?;
            } else {
                keychain
                    .set(AI_KEYRING_KEY, &v.value)
                    .map_err(|e| key_error("save api key to system keychain", &e))?;
            }
        }
        store.write(|tx| {
            for (k, v) in changes {
                if k == AI_SYNC_API_KEY {
                    let stamp = TimedSetting {
                        value: v.updated_at.to_string(),
                        updated_at: v.updated_at,
                    };
                    put_timed_setting(tx, SETTING_AI_KEY_UPDATED_AT, &stamp)?;
                } else {
                    put_timed_setting(tx, k, v)?;
                }
            }
            Ok(())
        })?;
        let mcp_changed = AI_MCP_SETTINGS.iter().any(|k| changes.contains_key(*k));
        if mcp_changed {
            tracing::info!("mcp settings changed on another device");
        }
        self.emit(EVENT_AI_SETTINGS_CHANGED, Vec::new());
        Ok(mcp_changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::drive_sync::tests::ts;

    // Go `TestMergeSettings`。
    #[test]
    fn merge_settings_cases() {
        let mut local = HashMap::from([
            ("aiModel".to_owned(), ts("local-newer", 200)),
            ("aiBaseUrl".to_owned(), ts("local-older", 100)),
            ("aiTranslateLang".to_owned(), ts("only-local", 100)),
            (SETTING_MCP_ENABLED.to_owned(), ts("true", 100)),
            (AI_SYNC_API_KEY.to_owned(), ts("", 300)), // 本地清除了 Key
            (SETTING_MCP_ALLOW_SEND.to_owned(), ts("false", 50)),
        ]);
        let remote = HashMap::from([
            ("aiModel".to_owned(), ts("remote-older", 100)),
            ("aiBaseUrl".to_owned(), ts("remote-newer", 200)),
            ("aiEnabled".to_owned(), ts("true", 10)),
            (SETTING_MCP_ENABLED.to_owned(), ts("true", 300)), // 值相同, 只是时间较新
            (AI_SYNC_API_KEY.to_owned(), ts("sk-old", 100)),
            (SETTING_MCP_ALLOW_SEND.to_owned(), ts("false", 50)),
            ("futureSetting".to_owned(), ts("x", 1)),
        ]);
        let m = merge_settings(&local, &remote);
        assert!(
            m.remote_changed,
            "remote should be updated (aiModel newer, aiTranslateLang missing, key cleared)"
        );
        for (k, v) in [
            ("aiModel", "local-newer"),
            ("aiBaseUrl", "remote-newer"),
            ("aiTranslateLang", "only-local"),
            ("aiEnabled", "true"),
            (AI_SYNC_API_KEY, ""),
            ("futureSetting", "x"),
        ] {
            assert_eq!(m.merged[k].value, v, "merged[{k}]");
        }
        assert_eq!(m.changes.len(), 2, "{:?}", m.changes);
        assert_eq!(m.changes["aiBaseUrl"].value, "remote-newer");
        assert_eq!(m.changes["aiEnabled"].value, "true");

        // 应用变更后再与合并结果合并, 应当稳定。
        for (k, v) in &m.changes {
            local.insert(k.clone(), v.clone());
        }
        let merged: HashMap<_, _> = m.merged.into_iter().collect();
        let again = merge_settings(&local, &merged);
        assert!(
            !again.remote_changed && again.changes.is_empty(),
            "merge not stable: {again:?}"
        );
    }
}
