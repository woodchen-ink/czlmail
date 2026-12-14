//! 逐条"最后修改者胜"的设置类同步文件: 账户设置、标签、签名库、筛选文件夹
//! (Go `account_settings_sync.go`、`message_tags.go`、`signature_library.go`、`smart_folders.go` 的网盘部分)。
//!
//! 本机每条一行 app_settings (各有键前缀), 删除写空值 (墓碑), 删除才能传到别的设备; 合并见 [`merge_timed`]。
//! 本机部分 (界面读写、键的换算) 在各自的领域文件里。

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::{
    App,
    account_looks::{
        ACCOUNT_LOOK_PREFIX, AccountLook, FAVORITE_FOLDER_PREFIX, decode_account_look,
        encode_account_look, normalize_account_look,
    },
    account_order::{ACCOUNT_ORDER_KEY, decode_account_order, encode_account_order},
    drive_sync::{
        DRIVE_SYNC_FOLDER, DRIVE_SYNC_TIMEOUT, TimedMerge, go_json_indent, iso_time, merge_timed,
        now_iso, parse_iso, retry_drive_sync, with_timeout,
    },
    message_tags::{
        MESSAGE_TAG_PREFIX, TagValue, decode_tag_value, encode_tag_value, normalize_tag_value,
    },
    settings::{EVENT_ACCOUNTS_CHANGED, EVENT_SETTINGS_CHANGED},
    signature_library::{
        LIBRARY_SIGNATURE_PREFIX, SignatureValue, decode_signature_value, encode_signature_value,
        normalize_signature_name,
    },
    smart_folders::{
        SMART_FOLDER_PREFIX, SmartFolderValue, decode_smart_folder, encode_smart_folder,
        normalize_smart_folder,
    },
};
use crate::{
    AppError, AppResult,
    gojson::null_default,
    store::{TOMBSTONE_TTL, TimedSetting, put_timed_setting},
};

const ACCOUNT_SETTINGS_FILE_NAME: &str = "account-settings.json";
const ACCOUNT_SETTINGS_FILE_TYPE: &str = "czlmail-account-settings";
const MESSAGE_TAGS_FILE_NAME: &str = "message-tags.json";
const MESSAGE_TAGS_FILE_TYPE: &str = "czlmail-message-tags";
const SIGNATURES_FILE_NAME: &str = "signatures.json";
const SIGNATURES_FILE_TYPE: &str = "czlmail-signatures";
const SMART_FOLDERS_FILE_NAME: &str = "smart-folders.json";
const SMART_FOLDERS_FILE_TYPE: &str = "czlmail-smart-folders";

/// 账号先后在本机的键前缀与名字 (合起来是 [`ACCOUNT_ORDER_KEY`])。
const ACCOUNT_ORDER_PREFIX: &str = "accountOrder:";
const ACCOUNT_ORDER_NAME: &str = "list";

fn not_a(code: u16, name: &str, what: &str) -> AppError {
    AppError::new(code, format!("{DRIVE_SYNC_FOLDER}/{name} is not {what}"))
}

/// 解开同步文件; 解不开或 type 不对时报 `code`。
fn parse_file<T: for<'de> Deserialize<'de> + Typed>(
    data: &[u8],
    code: u16,
    name: &str,
    what: &str,
) -> AppResult<T> {
    serde_json::from_slice::<T>(data)
        .ok()
        .filter(|f| f.kind() == T::TYPE)
        .ok_or_else(|| not_a(code, name, what))
}

trait Typed {
    const TYPE: &'static str;
    fn kind(&self) -> &str;
}

macro_rules! typed {
    ($t:ty, $type:expr) => {
        impl Typed for $t {
            const TYPE: &'static str = $type;
            fn kind(&self) -> &str {
                &self.kind
            }
        }
    };
}

// ---- 账户设置 ----

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AccountSettingsFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(deserialize_with = "null_default")]
    looks: BTreeMap<String, AccountSettingsLook>,
    #[serde(deserialize_with = "null_default")]
    favorites: BTreeMap<String, AccountSettingsFavorite>,
    /// 账号与登录的先后; 没排过时没有这一项。
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<AccountSettingsOrder>,
}
typed!(AccountSettingsFile, ACCOUNT_SETTINGS_FILE_TYPE);

/// 文件里账号与登录的先后, 键是同步键; 空列表是墓碑 (恢复了默认顺序)。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AccountSettingsOrder {
    #[serde(deserialize_with = "null_default")]
    keys: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

/// 文件里的一条名字与颜色; 名字与颜色都空是墓碑。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AccountSettingsLook {
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    name: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    color: String,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

/// 文件里的一个收藏的文件夹, 键是 账号同步键/文件夹 id; removed 是墓碑。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AccountSettingsFavorite {
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_false")]
    removed: bool,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

// ---- 标签 ----

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct MessageTagsFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(deserialize_with = "null_default")]
    tags: BTreeMap<String, MessageTagFile>,
}
typed!(MessageTagsFile, MESSAGE_TAGS_FILE_TYPE);

/// 文件里的一个标签, 键是关键字; 名字与颜色都空是墓碑。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct MessageTagFile {
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    name: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    color: String,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
}

// ---- 签名库 ----

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SignaturesFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(deserialize_with = "null_default")]
    signatures: BTreeMap<String, SignatureFile>,
}
typed!(SignaturesFile, SIGNATURES_FILE_TYPE);

/// 文件里的一个签名, 键是签名 id; deletedAt 不为空是墓碑 (名字与内容都空)。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SignatureFile {
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    name: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    html: String,
    #[serde(deserialize_with = "null_default")]
    updated_at: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    deleted_at: String,
}

// ---- 筛选文件夹 ----

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SmartFoldersFile {
    #[serde(deserialize_with = "null_default")]
    version: i64,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    exported_at: String,
    #[serde(deserialize_with = "null_default")]
    folders: BTreeMap<String, SmartFolderFile>,
}
typed!(SmartFoldersFile, SMART_FOLDERS_FILE_TYPE);

/// 文件里的一个筛选文件夹, 键是 id; 名字为空是墓碑。字段是定义本身再加 updatedAt (Go 里是内嵌结构体)。
#[derive(Debug, Default, Serialize, Deserialize)]
struct SmartFolderFile {
    #[serde(flatten)]
    value: SmartFolderValue,
    #[serde(rename = "updatedAt", default, deserialize_with = "null_default")]
    updated_at: String,
}

/// 把合并结果里本机要改的条目写回本机 (键加上前缀)。在阻塞线程上调用。
fn put_changes(a: &App, changes: &BTreeMap<String, TimedSetting>, prefix: &str) -> AppResult<()> {
    a.store()?.write(|tx| {
        for (k, v) in changes {
            put_timed_setting(tx, &format!("{prefix}{k}"), v)?;
        }
        Ok(())
    })?;
    Ok(())
}

/// 从两边去掉过期的签名墓碑 (90 天, 同模板), 返回文件里是否有被去掉的 (要重写文件)。
/// 本机那一行留着无妨 (与标签相同)。
fn drop_expired_signature_tombstones(
    local: &mut HashMap<String, TimedSetting>,
    remote: &mut HashMap<String, TimedSetting>,
    now: jiff::Timestamp,
) -> bool {
    let cutoff = (now - TOMBSTONE_TTL).as_second();
    let expired = |v: &TimedSetting| v.value.is_empty() && v.updated_at < cutoff;
    local.retain(|_, v| !expired(v));
    let before = remote.len();
    remote.retain(|_, v| !expired(v));
    remote.len() != before
}

fn signatures_from_file(f: SignaturesFile) -> HashMap<String, TimedSetting> {
    let mut out = HashMap::with_capacity(f.signatures.len());
    for (id, e) in f.signatures {
        if id.is_empty() {
            continue;
        }
        if !e.deleted_at.is_empty() {
            out.insert(
                id,
                TimedSetting {
                    value: String::new(),
                    updated_at: parse_iso(&e.updated_at).max(parse_iso(&e.deleted_at)),
                },
            );
            continue;
        }
        let value = encode_signature_value(&SignatureValue {
            name: normalize_signature_name(&e.name),
            html: e.html,
        });
        out.insert(
            id,
            TimedSetting {
                value,
                updated_at: parse_iso(&e.updated_at),
            },
        );
    }
    out
}

fn signatures_to_file(
    merged: BTreeMap<String, TimedSetting>,
    now: jiff::Timestamp,
) -> SignaturesFile {
    let signatures = merged
        .into_iter()
        .map(|(id, v)| {
            if v.value.is_empty() {
                let at = iso_time(v.updated_at);
                return (
                    id,
                    SignatureFile {
                        updated_at: at.clone(),
                        deleted_at: at,
                        ..SignatureFile::default()
                    },
                );
            }
            let d = decode_signature_value(&v.value);
            (
                id,
                SignatureFile {
                    name: d.name,
                    html: d.html,
                    updated_at: iso_time(v.updated_at),
                    deleted_at: String::new(),
                },
            )
        })
        .collect();
    SignaturesFile {
        version: 1,
        kind: SIGNATURES_FILE_TYPE.to_owned(),
        exported_at: iso_time(now.as_second()),
        signatures,
    }
}

impl App {
    /// 立即与个人网盘里的 account-settings.json 合并。
    pub(super) async fn sync_account_settings(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_account_settings_once()).await
    }

    async fn sync_account_settings_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self
                .open_drive_sync_file(ACCOUNT_SETTINGS_FILE_NAME)
                .await?;
            let mut remote_looks = HashMap::new();
            let mut remote_favorites = HashMap::new();
            let mut remote_order = HashMap::new();
            if let Some(data) = data {
                let f: AccountSettingsFile = parse_file(
                    &data,
                    2165,
                    ACCOUNT_SETTINGS_FILE_NAME,
                    "an account settings file",
                )?;
                for (k, e) in f.looks {
                    let look = normalize_account_look(AccountLook {
                        name: e.name,
                        color: e.color,
                    });
                    remote_looks.insert(
                        k,
                        TimedSetting {
                            value: encode_account_look(&look),
                            updated_at: parse_iso(&e.updated_at),
                        },
                    );
                }
                for (k, e) in f.favorites {
                    let value = if e.removed { "" } else { "1" };
                    remote_favorites.insert(
                        k,
                        TimedSetting {
                            value: value.to_owned(),
                            updated_at: parse_iso(&e.updated_at),
                        },
                    );
                }
                if let Some(order) = f.order {
                    remote_order.insert(
                        ACCOUNT_ORDER_NAME.to_owned(),
                        TimedSetting {
                            value: encode_account_order(&order.keys),
                            updated_at: parse_iso(&order.updated_at),
                        },
                    );
                }
            }

            // 每一类各自逐条合并, 写回本地时加上本机的键前缀。
            let (looks, favorites, order, remote_changed) = self
                .blocking(move |a| {
                    let store = a.store()?;
                    let merge = |prefix: &str, remote: &HashMap<String, TimedSetting>| {
                        store
                            .timed_settings_with_prefix(prefix)
                            .map(|local| merge_timed(&local, remote, None))
                    };
                    let looks = merge(ACCOUNT_LOOK_PREFIX, &remote_looks)?;
                    let favorites = merge(FAVORITE_FOLDER_PREFIX, &remote_favorites)?;
                    let order = merge(ACCOUNT_ORDER_PREFIX, &remote_order)?;
                    let mut changes = BTreeMap::new();
                    for (prefix, m) in [
                        (ACCOUNT_LOOK_PREFIX, &looks),
                        (FAVORITE_FOLDER_PREFIX, &favorites),
                        (ACCOUNT_ORDER_PREFIX, &order),
                    ] {
                        for (k, v) in &m.changes {
                            changes.insert(format!("{prefix}{k}"), v.clone());
                        }
                    }
                    if !changes.is_empty() {
                        put_changes(a, &changes, "")?;
                        a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
                        if changes.contains_key(ACCOUNT_ORDER_KEY) {
                            // 先后由 ListAccounts 排, 界面听账号变更重读列表。
                            a.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
                        }
                    }
                    let remote_changed =
                        looks.remote_changed || favorites.remote_changed || order.remote_changed;
                    Ok((looks.merged, favorites.merged, order.merged, remote_changed))
                })
                .await?;

            if !remote_changed && file.exists() {
                return Ok(());
            }
            let out = AccountSettingsFile {
                version: 1,
                kind: ACCOUNT_SETTINGS_FILE_TYPE.to_owned(),
                exported_at: now_iso(),
                looks: looks
                    .into_iter()
                    .map(|(k, v)| {
                        let l = decode_account_look(&v.value);
                        (
                            k,
                            AccountSettingsLook {
                                name: l.name,
                                color: l.color,
                                updated_at: iso_time(v.updated_at),
                            },
                        )
                    })
                    .collect(),
                favorites: favorites
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            AccountSettingsFavorite {
                                removed: v.value.is_empty(),
                                updated_at: iso_time(v.updated_at),
                            },
                        )
                    })
                    .collect(),
                order: order.get(ACCOUNT_ORDER_NAME).map(|v| AccountSettingsOrder {
                    keys: decode_account_order(&v.value),
                    updated_at: iso_time(v.updated_at),
                }),
            };
            file.write(go_json_indent(&out)?).await
        })
        .await
    }

    /// 立即与个人网盘里的 message-tags.json 合并。
    pub(super) async fn sync_message_tags(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_message_tags_once()).await
    }

    async fn sync_message_tags_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(MESSAGE_TAGS_FILE_NAME).await?;
            let mut remote = HashMap::new();
            if let Some(data) = data {
                let f: MessageTagsFile =
                    parse_file(&data, 2166, MESSAGE_TAGS_FILE_NAME, "a message tags file")?;
                for (k, e) in f.tags {
                    let v = normalize_tag_value(TagValue {
                        name: e.name,
                        color: e.color,
                    });
                    remote.insert(
                        k,
                        TimedSetting {
                            value: encode_tag_value(&v),
                            updated_at: parse_iso(&e.updated_at),
                        },
                    );
                }
            }
            let merge = self
                .merge_prefixed(MESSAGE_TAG_PREFIX, remote, |_, _| false)
                .await?;
            if !merge.remote_changed && file.exists() {
                return Ok(());
            }
            let out = MessageTagsFile {
                version: 1,
                kind: MESSAGE_TAGS_FILE_TYPE.to_owned(),
                exported_at: now_iso(),
                tags: merge
                    .merged
                    .into_iter()
                    .map(|(k, v)| {
                        let d = decode_tag_value(&v.value);
                        (
                            k,
                            MessageTagFile {
                                name: d.name,
                                color: d.color,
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

    /// 立即与个人网盘里的 signatures.json 合并。
    pub(super) async fn sync_signatures(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_signatures_once()).await
    }

    async fn sync_signatures_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(SIGNATURES_FILE_NAME).await?;
            let remote = match data {
                Some(data) => signatures_from_file(parse_file(
                    &data,
                    2169,
                    SIGNATURES_FILE_NAME,
                    "a signatures file",
                )?),
                None => HashMap::new(),
            };
            // 过期的墓碑 (90 天, 同模板) 不参与合并, 也不再写进文件。
            let merge = self
                .merge_prefixed(LIBRARY_SIGNATURE_PREFIX, remote, |local, remote| {
                    drop_expired_signature_tombstones(local, remote, jiff::Timestamp::now())
                })
                .await?;
            if !merge.remote_changed && file.exists() {
                return Ok(());
            }
            let out = signatures_to_file(merge.merged, jiff::Timestamp::now());
            file.write(go_json_indent(&out)?).await
        })
        .await
    }

    /// 立即与个人网盘里的 smart-folders.json 合并。
    pub(super) async fn sync_smart_folders(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_smart_folders_once()).await
    }

    async fn sync_smart_folders_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(SMART_FOLDERS_FILE_NAME).await?;
            let mut remote = HashMap::new();
            if let Some(data) = data {
                let f: SmartFoldersFile =
                    parse_file(&data, 2254, SMART_FOLDERS_FILE_NAME, "a smart folders file")?;
                for (id, e) in f.folders {
                    remote.insert(
                        id,
                        TimedSetting {
                            value: encode_smart_folder(&normalize_smart_folder(e.value)),
                            updated_at: parse_iso(&e.updated_at),
                        },
                    );
                }
            }
            let merge = self
                .merge_prefixed(SMART_FOLDER_PREFIX, remote, |_, _| false)
                .await?;
            if !merge.remote_changed && file.exists() {
                return Ok(());
            }
            let out = SmartFoldersFile {
                version: 1,
                kind: SMART_FOLDERS_FILE_TYPE.to_owned(),
                exported_at: now_iso(),
                folders: merge
                    .merged
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            SmartFolderFile {
                                value: decode_smart_folder(&v.value),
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

    /// 读本机 `prefix` 下的条目与远端合并, 远端较新的写回本机并通知界面。
    /// `prepare` 在合并前调整两边 (去掉过期墓碑), 返回为真时远端文件也要重写。
    async fn merge_prefixed(
        self: &Arc<Self>,
        prefix: &'static str,
        mut remote: HashMap<String, TimedSetting>,
        prepare: impl FnOnce(
            &mut HashMap<String, TimedSetting>,
            &mut HashMap<String, TimedSetting>,
        ) -> bool
        + Send
        + 'static,
    ) -> AppResult<TimedMerge> {
        self.blocking(move |a| {
            let mut local = a.store()?.timed_settings_with_prefix(prefix)?;
            let dropped = prepare(&mut local, &mut remote);
            let mut merge = merge_timed(&local, &remote, None);
            merge.remote_changed |= dropped;
            if !merge.changes.is_empty() {
                put_changes(a, &merge.changes, prefix)?;
                a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
            }
            Ok(merge)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::drive_sync::tests::{device, drive_file, drive_server, put_drive_file, ts};

    // 两台设备同时改标签并同时合并: 条件写让后写的一方重读重合并, 两边最后都有对方的标签, 不互相盖掉。
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_devices_converge() {
        let srv = drive_server().await;
        let a = device(&srv).await;
        let b = device(&srv).await;
        a.app
            .call(
                "SaveMessageTag",
                vec![json!({"keyword": "", "name": "Work", "color": "blue"})],
            )
            .await
            .unwrap();
        b.app
            .call(
                "SaveMessageTag",
                vec![json!({"keyword": "", "name": "Home", "color": "green"})],
            )
            .await
            .unwrap();
        let (ra, rb) = tokio::join!(a.app.sync_message_tags(), b.app.sync_message_tags());
        ra.unwrap();
        rb.unwrap();
        a.app.call("SyncMessageTags", Vec::new()).await.unwrap();
        b.app.call("SyncMessageTags", Vec::new()).await.unwrap();
        for t in [&a, &b] {
            let tags = t.app.call("GetMessageTags", Vec::new()).await.unwrap();
            assert_eq!(
                tags,
                json!([
                    {"keyword": "home", "name": "Home", "color": "green"},
                    {"keyword": "work", "name": "Work", "color": "blue"},
                ])
            );
        }
        let raw = drive_file(&a, MESSAGE_TAGS_FILE_NAME).await.unwrap();
        let file: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(file["type"], MESSAGE_TAGS_FILE_TYPE);
        assert_eq!(file["tags"]["work"]["color"], "blue");

        // 删除留墓碑, 另一台设备随之删掉。
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        a.app
            .call("DeleteMessageTag", vec![json!("home")])
            .await
            .unwrap();
        a.app.call("SyncMessageTags", Vec::new()).await.unwrap();
        b.app.call("SyncMessageTags", Vec::new()).await.unwrap();
        let tags = b.app.call("GetMessageTags", Vec::new()).await.unwrap();
        assert_eq!(tags.as_array().map(Vec::len), Some(1), "{tags}");
    }

    // 账户设置、筛选文件夹、签名库各走一轮: 一边写、另一边读到; 文件坏了报各自的码。
    #[tokio::test(flavor = "multi_thread")]
    async fn settings_files_round_trip_and_damage() {
        let srv = drive_server().await;
        let a = device(&srv).await;
        let b = device(&srv).await;
        a.app
            .call(
                "SetAccountLook",
                vec![json!("a"), json!({"name": "Work", "color": "blue"})],
            )
            .await
            .unwrap();
        a.app
            .call(
                "SetFavoriteFolder",
                vec![json!("a"), json!("inbox"), json!(true)],
            )
            .await
            .unwrap();
        a.app
            .call(
                "SaveLibrarySignature",
                vec![json!({"id": "", "name": "Short", "html": "<b>A</b>"})],
            )
            .await
            .unwrap();
        a.app.call("SyncAccountSettings", Vec::new()).await.unwrap();
        a.app.call("SyncSignatures", Vec::new()).await.unwrap();
        b.app.call("SyncAccountSettings", Vec::new()).await.unwrap();
        b.app.call("SyncSignatures", Vec::new()).await.unwrap();
        assert_eq!(
            b.app.call("GetAccountLooks", Vec::new()).await.unwrap(),
            json!({"a": {"name": "Work", "color": "blue"}})
        );
        assert_eq!(
            b.app.call("GetFavoriteFolders", Vec::new()).await.unwrap(),
            json!([{"accountId": "a", "mailboxId": "inbox"}])
        );
        let sigs = b
            .app
            .call("ListLibrarySignatures", Vec::new())
            .await
            .unwrap();
        assert_eq!(sigs[0]["html"], "<b>A</b>");
        assert!(
            b.events
                .names()
                .contains(&EVENT_SETTINGS_CHANGED.to_owned())
        );
        let raw = drive_file(&a, ACCOUNT_SETTINGS_FILE_NAME).await.unwrap();
        assert!(
            !raw.contains("\"order\""),
            "no order before reordering: {raw}"
        );

        for (name, method, code) in [
            (ACCOUNT_SETTINGS_FILE_NAME, "SyncAccountSettings", 2165),
            (MESSAGE_TAGS_FILE_NAME, "SyncMessageTags", 2166),
            (SIGNATURES_FILE_NAME, "SyncSignatures", 2169),
            (SMART_FOLDERS_FILE_NAME, "SyncSmartFolders", 2254),
            ("ai-settings.json", "SyncAISettings", 2163),
        ] {
            put_drive_file(&a, name, r#"{"type":"something-else"}"#).await;
            let err = a.app.call(method, Vec::new()).await.unwrap_err();
            assert_eq!(err.code, code, "{name}");
        }
    }

    // 签名文件: 墓碑带 deletedAt, 读回时取两个时间里较晚的; 过期墓碑两边都去掉, 文件里有的要重写。
    #[test]
    fn signatures_file_round_trip() {
        let now: jiff::Timestamp = "2026-09-17T00:00:00Z".parse().unwrap();
        let merged = BTreeMap::from([
            (
                "s1".to_owned(),
                ts(
                    r#"{"name":"Work","html":"\u003cb\u003eW\u003c/b\u003e"}"#,
                    100,
                ),
            ),
            ("s2".to_owned(), ts("", 200)),
        ]);
        let file = signatures_to_file(merged, now);
        let body = String::from_utf8(go_json_indent(&file).unwrap()).unwrap();
        assert!(
            body.contains(r#""html": "\u003cb\u003eW\u003c/b\u003e""#),
            "{body}"
        );
        let back = signatures_from_file(serde_json::from_str(&body).unwrap());
        // 本机存的值也是 Go json.Marshal 的写法 (HTML 字符转义), 两版写的值逐字节相同才不会每轮都算作变了。
        assert_eq!(
            back["s1"],
            ts(
                r#"{"name":"Work","html":"\u003cb\u003eW\u003c/b\u003e"}"#,
                100
            )
        );
        assert_eq!(back["s2"], ts("", 200));

        let old = (now - TOMBSTONE_TTL).as_second() - 1;
        let mut local = HashMap::from([("gone".to_owned(), ts("", old))]);
        let mut remote = HashMap::from([
            ("gone".to_owned(), ts("", old)),
            ("s1".to_owned(), ts("x", old)),
        ]);
        assert!(drop_expired_signature_tombstones(
            &mut local,
            &mut remote,
            now
        ));
        assert!(local.is_empty());
        assert_eq!(remote.len(), 1);
        assert!(!drop_expired_signature_tombstones(
            &mut local,
            &mut remote,
            now
        ));
    }

    // 筛选文件夹文件里的一条是定义本身的字段再加 updatedAt, 与 Go 内嵌结构体的输出相同。
    #[test]
    fn smart_folder_entry_is_flat() {
        let value = decode_smart_folder(r#"{"name":"VIP","unread":true,"tags":["b","a"]}"#);
        let file = SmartFoldersFile {
            version: 1,
            kind: SMART_FOLDERS_FILE_TYPE.to_owned(),
            exported_at: "x".to_owned(),
            folders: BTreeMap::from([
                (
                    "f1".to_owned(),
                    SmartFolderFile {
                        value,
                        updated_at: "2026-09-17T00:00:00Z".to_owned(),
                    },
                ),
                (
                    "f2".to_owned(),
                    SmartFolderFile {
                        value: decode_smart_folder(""),
                        updated_at: "2026-09-17T00:00:00Z".to_owned(),
                    },
                ),
            ]),
        };
        let body = String::from_utf8(go_json_indent(&file).unwrap()).unwrap();
        let want = "{\n  \"version\": 1,\n  \"type\": \"czlmail-smart-folders\",\n  \"exportedAt\": \"x\",\n  \"folders\": {\n    \"f1\": {\n      \"name\": \"VIP\",\n      \"unread\": true,\n      \"tags\": [\n        \"a\",\n        \"b\"\n      ],\n      \"updatedAt\": \"2026-09-17T00:00:00Z\"\n    },\n    \"f2\": {\n      \"updatedAt\": \"2026-09-17T00:00:00Z\"\n    }\n  }\n}";
        assert_eq!(body, want);
        let back: SmartFoldersFile = serde_json::from_str(&body).unwrap();
        assert_eq!(
            encode_smart_folder(&back.folders["f1"].value),
            r#"{"name":"VIP","unread":true,"tags":["a","b"]}"#
        );
    }

    // 账户设置文件: 没排过序时不写 order; 墓碑的收藏写 removed。
    #[test]
    fn account_settings_file_shape() {
        let out = AccountSettingsFile {
            version: 1,
            kind: ACCOUNT_SETTINGS_FILE_TYPE.to_owned(),
            exported_at: "x".to_owned(),
            looks: BTreeMap::new(),
            favorites: BTreeMap::from([(
                "e#a/inbox".to_owned(),
                AccountSettingsFavorite {
                    removed: true,
                    updated_at: "t".to_owned(),
                },
            )]),
            order: None,
        };
        let body = String::from_utf8(go_json_indent(&out).unwrap()).unwrap();
        assert_eq!(
            body,
            "{\n  \"version\": 1,\n  \"type\": \"czlmail-account-settings\",\n  \"exportedAt\": \"x\",\n  \"looks\": {},\n  \"favorites\": {\n    \"e#a/inbox\": {\n      \"removed\": true,\n      \"updatedAt\": \"t\"\n    }\n  }\n}"
        );
        assert!(parse_file::<AccountSettingsFile>(br#"{"type":"x"}"#, 2165, "a", "b").is_err());
    }
}
