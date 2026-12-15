//! 账户类的同步设置 (Go `account_settings_sync.go` 的本机部分): 账号的名字与颜色, 侧栏「收藏」里的文件夹。
//!
//! 名字与颜色是用户给账号、给附加登录在侧栏里那一节起的名字与挑的颜色; 服务器上的账号名不变, 只影响本程序的显示。
//!
//! 跨设备同步: 存成个人网盘的 CZL Mail/account-settings.json (由会话侧经 [`DriveFile::AccountSettings`] 合并),
//! 本机每条一行 app_settings (accountLook:<同步键>、favoriteFolder:<同步键>/<文件夹 id>), 逐条"最后修改者胜";
//! 清除写空值 (墓碑), 删除才能传到别的设备。
//!
//! 本机账号 id 的登录前缀 (s2 …) 是每台设备自己编的号, 不能作同步的键。同步键用会话地址 + 服务器上的账号 id,
//! 登录那一节用会话地址 + "@" + 用户名; 同一个邮箱在每台设备上键都一样。界面仍按本机账号 id
//! (登录则是 "signin:" + 前缀) 读写, 换算在这里做。会话地址不同的设备 (如网关在每台机器上地址不同) 对不上, 各管各的。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{App, LocalMethod, args::reply, hooks::DriveFile, state::unknown_sign_in};
use crate::{
    AppResult, accountid,
    config::Config,
    gojson::null_default,
    gostrings,
    store::{StoreError, TimedSetting},
};

/// 本机 app_settings 里账号名与颜色的键前缀, 后接同步键。
pub(super) const ACCOUNT_LOOK_PREFIX: &str = "accountLook:";
/// 收藏的文件夹的键前缀, 后接 账号同步键/文件夹 id, 值 "1" 或空 (墓碑)。
pub(super) const FAVORITE_FOLDER_PREFIX: &str = "favoriteFolder:";
/// 界面上登录那一节的键前缀, 后接登录前缀。
pub(super) const SIGN_IN_LOOK_PREFIX: &str = "signin:";

/// 可选的账号颜色, 与前端 lib/account-looks.ts、globals.css 的 --account-* 一致。
pub(super) const ACCOUNT_COLORS: [&str; 6] = ["blue", "green", "amber", "violet", "red", "gray"];

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetAccountLooks" => |a, _| reply(get_account_looks(a)?),
        "SetAccountLook" => |a, args| {
            set_account_look(a, &args.get::<String>(0)?, args.get(1)?)?;
            Ok(Value::Null)
        },
        "GetFavoriteFolders" => |a, _| reply(get_favorite_folders(a)?),
        "SetFavoriteFolder" => |a, args| {
            set_favorite_folder(
                a,
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
                args.get(2)?,
            )?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 一个账号 (或登录) 的显示名与颜色; 颜色是 [`ACCOUNT_COLORS`] 里的键名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AccountLook {
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub(super) name: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub(super) color: String,
}

impl AccountLook {
    fn is_empty(&self) -> bool {
        self.name.is_empty() && self.color.is_empty()
    }
}

/// 去掉首尾空白, 名字最多 64 个字符, 不认识的颜色丢掉。
pub(super) fn normalize_account_look(mut l: AccountLook) -> AccountLook {
    l.name = truncate_chars(l.name.trim(), 64);
    if !ACCOUNT_COLORS.contains(&l.color.as_str()) {
        l.color.clear();
    }
    l
}

/// 最多 `max` 个字符 (Go 里按 rune 截断)。
pub(super) fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// 一条设置的存储值: 空的写空串 (墓碑), 否则是 JSON。
pub(super) fn encode_account_look(l: &AccountLook) -> String {
    if l.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(l).unwrap_or_default()
}

pub(super) fn decode_account_look(v: &str) -> AccountLook {
    let l = if v.is_empty() {
        AccountLook::default()
    } else {
        serde_json::from_str(v).unwrap_or_default()
    };
    normalize_account_look(l)
}

/// 同步键里的会话地址: 大小写与结尾斜杠不同的写法视为同一个。
pub(super) fn look_endpoint(cfg: &Config) -> String {
    gostrings::to_lower(cfg.session_endpoint.trim())
        .trim_end_matches('/')
        .to_owned()
}

/// 一个登录在同步键里的身份。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LookSignIn {
    pub(super) id: String,
    pub(super) endpoint: String,
    pub(super) user: String,
}

impl LookSignIn {
    /// 这个登录下账号 (`server_id`) 或登录本身 (`sign_in`) 的同步键。
    pub(super) fn sync_key(&self, server_id: &str, sign_in: bool) -> String {
        if sign_in {
            return format!("{}#@{}", self.endpoint, gostrings::to_lower(&self.user));
        }
        format!("{}#{server_id}", self.endpoint)
    }
}

impl App {
    /// 本机的登录 (还没有会话地址的除外; 移除的登录已不在状态里)。
    pub(super) fn look_sign_ins(&self) -> Vec<LookSignIn> {
        self.read_state()
            .sign_ins()
            .filter_map(|si| {
                let endpoint = look_endpoint(&si.cfg);
                (!endpoint.is_empty()).then(|| LookSignIn {
                    id: si.id.clone(),
                    endpoint,
                    user: si.cfg.username.clone(),
                })
            })
            .collect()
    }

    /// 把界面的本机键 (账号 id, 或 "signin:" + 登录前缀) 换成同步键。
    pub(super) fn account_look_sync_key(&self, key: &str) -> AppResult<String> {
        let (mut prefix, server_id) = accountid::split(key);
        let sign_in = key.strip_prefix(SIGN_IN_LOOK_PREFIX);
        if let Some(id) = sign_in {
            prefix = id;
        }
        self.look_sign_ins()
            .iter()
            .find(|si| si.id == prefix)
            .map(|si| si.sync_key(server_id, sign_in.is_some()))
            .ok_or_else(|| unknown_sign_in(key))
    }

    /// 写一条同步的账户设置; 没变就不写 (修改时间是同步时比新旧的依据, 白白刷新会盖掉别的设备更晚的修改)。
    pub(super) fn put_account_setting(&self, key: &str, value: &str) -> AppResult<()> {
        if !self.put_synced_setting(key, value)? {
            return Ok(());
        }
        self.emit(super::settings::EVENT_SETTINGS_CHANGED, Vec::new());
        self.hooks.drive_file_changed(DriveFile::AccountSettings);
        Ok(())
    }

    /// 写一条带墓碑语义的同步设置, 返回是否真的写了: 值没变不写, 不存在的条目不写墓碑。
    pub(super) fn put_synced_setting(&self, key: &str, value: &str) -> AppResult<bool> {
        let store = self.store()?;
        match store.string_setting(key) {
            Ok(cur) if cur == value => return Ok(false),
            Err(StoreError::NotFound) if value.is_empty() => return Ok(false),
            Ok(_) | Err(StoreError::NotFound) => {}
            Err(err) => return Err(err.into()),
        }
        store.set_string_setting(key, value)?;
        Ok(true)
    }
}

/// 把按同步键存的条目换算成界面用的本机键; 对不上本机任何登录的条目不出现。
/// 同一台服务器登了两个人时, 共享邮箱在两个登录下各有一个本机 id, 用的是同一条。
fn local_account_looks(
    rows: &HashMap<String, TimedSetting>,
    sign_ins: &[LookSignIn],
) -> BTreeMap<String, AccountLook> {
    let mut out = BTreeMap::new();
    for (key, v) in rows {
        let l = decode_account_look(&v.value);
        let Some((endpoint, rest)) = key.split_once('#') else {
            continue;
        };
        if l.is_empty() {
            continue;
        }
        let user = rest.strip_prefix('@');
        for si in sign_ins.iter().filter(|si| si.endpoint == endpoint) {
            match user {
                Some(user) => {
                    if gostrings::to_lower(&si.user) == user {
                        out.insert(format!("{SIGN_IN_LOOK_PREFIX}{}", si.id), l.clone());
                    }
                }
                None => {
                    out.insert(accountid::join(&si.id, rest), l.clone());
                }
            }
        }
    }
    out
}

/// 账号与登录的名字、颜色, 键是本机账号 id 或 "signin:" + 登录前缀。
fn get_account_looks(a: &App) -> AppResult<BTreeMap<String, AccountLook>> {
    let rows = a.store()?.timed_settings_with_prefix(ACCOUNT_LOOK_PREFIX)?;
    Ok(local_account_looks(&rows, &a.look_sign_ins()))
}

/// 设置一个账号 (或登录那一节) 的名字与颜色, 都为空即清除。只改这一条, 不碰别的账号。
fn set_account_look(a: &App, key: &str, look: AccountLook) -> AppResult<()> {
    a.store()?;
    let sync_key = a.account_look_sync_key(key)?;
    a.put_account_setting(
        &format!("{ACCOUNT_LOOK_PREFIX}{sync_key}"),
        &encode_account_look(&normalize_account_look(look)),
    )
}

/// 侧栏「收藏」里的一个文件夹。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FavoriteFolder {
    pub(super) account_id: String,
    pub(super) mailbox_id: String,
}

/// 按收藏的先后列出收藏的文件夹 (本机账号 id)。
/// 同一台服务器登了两个人时同一个共享邮箱有两个本机 id, 只取靠前的登录那个, 不列两遍。
/// 文件夹已被删掉的条目照样返回, 由界面按现有文件夹过滤。
fn get_favorite_folders(a: &App) -> AppResult<Vec<FavoriteFolder>> {
    let rows = a
        .store()?
        .timed_settings_with_prefix(FAVORITE_FOLDER_PREFIX)?;
    Ok(local_favorite_folders(&rows, &a.look_sign_ins()))
}

fn local_favorite_folders(
    rows: &HashMap<String, TimedSetting>,
    sign_ins: &[LookSignIn],
) -> Vec<FavoriteFolder> {
    let mut list: Vec<(i64, &str, FavoriteFolder)> = Vec::new();
    for (key, v) in rows {
        // 会话地址里有 "/", 文件夹 id (JMAP id) 里没有: 从最后一个 "/" 切。
        let Some(slash) = key.rfind('/') else {
            continue;
        };
        let Some((endpoint, server_id)) = key[..slash].split_once('#') else {
            continue;
        };
        let mailbox_id = &key[slash + 1..];
        if v.value.is_empty()
            || mailbox_id.is_empty()
            || server_id.is_empty()
            || server_id.starts_with('@')
        {
            continue;
        }
        if let Some(si) = sign_ins.iter().find(|si| si.endpoint == endpoint) {
            list.push((
                v.updated_at,
                key,
                FavoriteFolder {
                    account_id: accountid::join(&si.id, server_id),
                    mailbox_id: mailbox_id.to_owned(),
                },
            ));
        }
    }
    list.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.cmp(y.1)));
    list.into_iter().map(|(_, _, f)| f).collect()
}

/// 把一个文件夹加入或移出收藏; 移出留墓碑, 删除才能传到别的设备。
fn set_favorite_folder(
    a: &App,
    account_id: &str,
    mailbox_id: &str,
    favorite: bool,
) -> AppResult<()> {
    a.store()?;
    if mailbox_id.is_empty() || account_id.starts_with(SIGN_IN_LOOK_PREFIX) {
        return Err(unknown_sign_in(account_id));
    }
    let account_key = a.account_look_sync_key(account_id)?;
    a.put_account_setting(
        &format!("{FAVORITE_FOLDER_PREFIX}{account_key}/{mailbox_id}"),
        if favorite { "1" } else { "" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    fn timed(value: &str, updated_at: i64) -> TimedSetting {
        TimedSetting {
            value: value.to_owned(),
            updated_at,
        }
    }

    fn look(name: &str, color: &str) -> AccountLook {
        AccountLook {
            name: name.to_owned(),
            color: color.to_owned(),
        }
    }

    #[test]
    fn normalize_account_look_cases() {
        let cases = [
            (look("  Work  ", "blue"), look("Work", "blue")),
            (look("", "chartreuse"), look("", "")),
            (look(&"é".repeat(70), ""), look(&"é".repeat(64), "")),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_account_look(input.clone()), want, "{input:?}");
        }
        assert_eq!(
            encode_account_look(&AccountLook::default()),
            "",
            "an empty look is a tombstone"
        );
    }

    /// 同步键与本机键互换: 登录前缀每台设备不同, 同步键只认会话地址 + 服务器账号 id (或用户名)。
    #[test]
    fn account_looks_sync_keys() {
        let t = TestApp::new();
        t.set_sign_ins(
            "https://Mail.example/jmap/session/",
            "me@example",
            &[
                ("s2", "https://other.example/jmap", "Gmail@Gateway"),
                (
                    "s3",
                    "https://mail.example/jmap/session",
                    "colleague@example",
                ),
            ],
        );
        for (key, l) in [
            ("c", look("Work", "blue")),
            ("s2~a", look("", "green")),
            ("signin:s2", look("Gmail", "")),
        ] {
            set_account_look(&t.app, key, l).unwrap();
        }
        let rows = t
            .store()
            .timed_settings_with_prefix(ACCOUNT_LOOK_PREFIX)
            .unwrap();
        let mut keys: Vec<_> = rows.keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "https://mail.example/jmap/session#c",
                "https://other.example/jmap#@gmail@gateway",
                "https://other.example/jmap#a",
            ]
        );

        let want = BTreeMap::from([
            ("c".to_owned(), look("Work", "blue")),
            // 同一台服务器的另一个登录看到的同一个邮箱
            ("s3~c".to_owned(), look("Work", "blue")),
            ("s2~a".to_owned(), look("", "green")),
            ("signin:s2".to_owned(), look("Gmail", "")),
        ]);
        assert_eq!(get_account_looks(&t.app).unwrap(), want);

        // 没变的不重写 (修改时间是同步比新旧的依据), 清除留墓碑。
        t.events.clear();
        set_account_look(&t.app, "c", look(" Work ", "blue")).unwrap();
        assert!(t.events.names().is_empty(), "unchanged look was rewritten");
        set_account_look(&t.app, "c", AccountLook::default()).unwrap();
        assert_eq!(
            t.store()
                .string_setting("accountLook:https://mail.example/jmap/session#c")
                .unwrap(),
            ""
        );
        assert!(!get_account_looks(&t.app).unwrap().contains_key("c"));

        // 移除的登录不在状态里, 它的键被拒。
        assert_eq!(
            set_account_look(&t.app, "s4~a", look("x", ""))
                .unwrap_err()
                .code,
            2021
        );
    }

    #[test]
    fn favorite_folders() {
        let t = TestApp::new();
        t.set_sign_ins(
            "https://mail.example/jmap",
            "me@example",
            &[
                ("s2", "https://other.example/jmap", "gw"),
                ("s3", "https://mail.example/jmap", "colleague@example"),
            ],
        );
        let rows = HashMap::from([
            (
                "https://mail.example/jmap#e/inbox".to_owned(),
                timed("1", 300),
            ),
            (
                "https://other.example/jmap#a/b1".to_owned(),
                timed("1", 100),
            ),
            ("https://mail.example/jmap#c/old".to_owned(), timed("", 200)),
            (
                "https://gone.example/jmap#x/inbox".to_owned(),
                timed("1", 50),
            ),
            (
                "https://mail.example/jmap#@me/oops".to_owned(),
                timed("1", 60),
            ),
        ]);
        let want = vec![
            FavoriteFolder {
                account_id: "s2~a".into(),
                mailbox_id: "b1".into(),
            },
            FavoriteFolder {
                account_id: "e".into(),
                mailbox_id: "inbox".into(),
            },
        ];
        assert_eq!(local_favorite_folders(&rows, &t.app.look_sign_ins()), want);

        set_favorite_folder(&t.app, "s2~a", "b1", true).unwrap();
        set_favorite_folder(&t.app, "s2~a", "b1", false).unwrap();
        assert_eq!(
            t.store()
                .string_setting("favoriteFolder:https://other.example/jmap#a/b1")
                .unwrap(),
            ""
        );
        assert!(get_favorite_folders(&t.app).unwrap().is_empty());
        assert!(set_favorite_folder(&t.app, "signin:s2", "b1", true).is_err());
    }
}
