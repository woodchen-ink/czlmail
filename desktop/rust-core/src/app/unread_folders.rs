//! 「未读」视图看哪些文件夹 (Go `unread_folders.go`)。
//!
//! 默认是 [`UNREAD_SKIP_KINDS`] 以外的全部 (收件箱、归档与自建文件夹), 用户可以逐个文件夹改 ——
//! 去掉归档或只存通知的自建文件夹, 或者反过来把某个默认不算的文件夹加进来。
//! 只记与默认不同的文件夹, 新出现的文件夹照默认处理。按本机账号 id 记, 属于这台设备 (同「并入全部账号」)。
//! 筛选文件夹的默认范围 (「同未读」) 跟着同一个选择。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{App, LocalMethod, args::reply, settings::EVENT_SETTINGS_CHANGED};
use crate::{
    AppResult,
    gojson::null_default,
    store::{KIND_DRAFTS, KIND_JUNK, KIND_SCHEDULED, KIND_SENT, KIND_TRASH, Mailbox},
};

/// 存 UnreadFolders (JSON)。
const SETTING_UNREAD_FOLDERS: &str = "unreadFolders";

/// 这几类里的未读不算待处理: 垃圾邮件与已删除不必看, 已发送与草稿的"未读"没有意义。
/// 这是默认; 用户可以逐个文件夹改。
pub(super) const UNREAD_SKIP_KINDS: [&str; 5] = [
    KIND_JUNK,
    KIND_TRASH,
    KIND_SENT,
    KIND_DRAFTS,
    KIND_SCHEDULED,
];

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetUnreadFolders" => |a, _| reply(get_unread_folders(a)?),
        "SetUnreadFolders" => |a, args| {
            set_unread_folders(a, args.get(0)?)?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 与默认不同的文件夹, 每项是 `本机账号 id/文件夹 id` (JMAP 的 id 与登录前缀里都没有 "/")。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct UnreadFolders {
    /// 默认不算、但要算进「未读」的文件夹。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) include: Vec<String>,
    /// 默认算、但不要算进「未读」的文件夹。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) exclude: Vec<String>,
}

fn unread_folder_key(account_id: &str, mailbox_id: &str) -> String {
    format!("{account_id}/{mailbox_id}")
}

/// 这一类文件夹默认是否算进「未读」。
fn unread_by_default(kind: &str) -> bool {
    !UNREAD_SKIP_KINDS.contains(&kind)
}

impl UnreadFolders {
    /// 账号里的这个文件夹是否算进「未读」。
    pub(super) fn has(&self, account_id: &str, b: &Mailbox) -> bool {
        let key = unread_folder_key(account_id, &b.id);
        if unread_by_default(&b.kind) {
            return !self.exclude.contains(&key);
        }
        self.include.contains(&key)
    }
}

/// 去掉空项与重复, 排好序; 同时出现在两边的以去掉为准。
pub(super) fn normalize_unread_folders(u: UnreadFolders) -> UnreadFolders {
    let clean = |list: Vec<String>| {
        let mut out: Vec<String> = Vec::new();
        for k in list {
            let k = k.trim().to_owned();
            let valid = k
                .split_once('/')
                .is_some_and(|(acc, b)| !acc.is_empty() && !b.is_empty());
            if valid && !out.contains(&k) {
                out.push(k);
            }
        }
        out.sort();
        out
    };
    let exclude = clean(u.exclude);
    let include = clean(u.include)
        .into_iter()
        .filter(|k| !exclude.contains(k))
        .collect();
    UnreadFolders { include, exclude }
}

impl App {
    /// 读设置, 读不到或格式不对时是默认 (什么都不改)。
    pub(super) fn unread_folders(&self) -> UnreadFolders {
        let u = self
            .store()
            .ok()
            .and_then(|s| s.string_setting(SETTING_UNREAD_FOLDERS).ok())
            .filter(|v| !v.is_empty())
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        normalize_unread_folders(u)
    }

    /// 去掉已经不存在的账号与文件夹 (文件夹被删、共享被撤销), 否则设置里的「去掉 N 个」一直算着它们。
    /// 账号还没有文件夹 (没同步完) 时保留它的条目; 读不了缓存时原样返回。
    fn prune_unread_folders(&self, mut u: UnreadFolders) -> UnreadFolders {
        let Ok(store) = self.store() else {
            return u;
        };
        let Ok(accounts) = store.accounts() else {
            return u;
        };
        let mut boxes: HashMap<String, HashSet<String>> = HashMap::new();
        for acc in &accounts {
            let Ok(list) = store.mailboxes(&acc.account.id) else {
                return u;
            };
            boxes.insert(
                acc.account.id.clone(),
                list.into_iter().map(|b| b.id).collect(),
            );
        }
        let gone = |k: &String| {
            let (acc, b) = k.split_once('/').unwrap_or((k, ""));
            match boxes.get(acc) {
                None => true,
                Some(ids) => !ids.is_empty() && !ids.contains(b),
            }
        };
        u.include.retain(|k| !gone(k));
        u.exclude.retain(|k| !gone(k));
        u
    }
}

/// 「未读」里与默认不同、而且还存在的文件夹。
fn get_unread_folders(a: &App) -> AppResult<UnreadFolders> {
    a.store()?;
    Ok(a.prune_unread_folders(a.unread_folders()))
}

/// 保存「未读」里与默认不同的文件夹; 两边都空即恢复默认。
/// 「未读」列表、侧栏的未读数与默认范围的筛选文件夹随 settings:changed 重读。
fn set_unread_folders(a: &App, u: UnreadFolders) -> AppResult<()> {
    let store = a.store()?;
    let u = a.prune_unread_folders(normalize_unread_folders(u));
    store.set_string_setting(SETTING_UNREAD_FOLDERS, &encode(&u))?;
    a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
    Ok(())
}

fn encode(u: &UnreadFolders) -> String {
    if u.include.is_empty() && u.exclude.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(u).unwrap_or_default()
}

/// 去掉 `owned` 认领的账号的文件夹 (退出某个登录时), 没有变化时不写。
pub(super) fn forget_unread_folders(a: &App, owned: &dyn Fn(&str) -> bool) -> AppResult<()> {
    let u = a.unread_folders();
    let keep = |list: &[String]| -> Vec<String> {
        list.iter()
            .filter(|k| !owned(k.split_once('/').map_or(k.as_str(), |(acc, _)| acc)))
            .cloned()
            .collect()
    };
    let kept = UnreadFolders {
        include: keep(&u.include),
        exclude: keep(&u.exclude),
    };
    if kept.include.len() == u.include.len() && kept.exclude.len() == u.exclude.len() {
        return Ok(());
    }
    a.store()?
        .set_string_setting(SETTING_UNREAD_FOLDERS, &encode(&kept))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{smart_folders::tests::smart_folder_test_app, unified::tests::list_keys};

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// 「未读」逐个文件夹改: 去掉默认算的归档、加进默认不算的垃圾邮件; 默认范围的筛选文件夹跟着; 退出登录时清掉那个登录的文件夹。
    #[tokio::test]
    async fn unread_folders() {
        let t = smart_folder_test_app();
        assert_eq!(list_keys(&t, "unread").await, "c/1 c/5");

        let todo = crate::app::smart_folders::tests::save(&t, "Ke zpracování", |f| {
            f.flag = "flagged".into()
        });

        set_unread_folders(
            &t.app,
            UnreadFolders {
                // c/gone 是已删掉的文件夹, zz 是已不在的账号: 保存时去掉。
                include: strings(&["c/junk", "c/junk", "", "bez-lomitka", "c/gone"]),
                exclude: strings(&["c/in", "s2~g/arch", "zz/in"]),
            },
        )
        .unwrap();
        assert_eq!(
            get_unread_folders(&t.app).unwrap(),
            UnreadFolders {
                include: strings(&["c/junk"]),
                exclude: strings(&["c/in", "s2~g/arch"]),
            }
        );
        assert_eq!(list_keys(&t, "unread").await, "c/4");
        assert_eq!(list_keys(&t, "unread@s2~g").await, "");
        // 默认范围的筛选文件夹同「未读」: c 的归档算、收件箱不算、垃圾邮件算。
        assert_eq!(
            list_keys(&t, &format!("smart:{}", todo.id)).await,
            "c/2 c/4 s2~g/1"
        );

        // 退出第二个登录只去掉它的文件夹。
        t.app
            .forget_account_settings(&|acc: &str| acc == "s2~g")
            .unwrap();
        let got = get_unread_folders(&t.app).unwrap();
        assert_eq!(
            (got.include, got.exclude),
            (strings(&["c/junk"]), strings(&["c/in"]))
        );

        // 两边都空即恢复默认, 设置清空。
        set_unread_folders(&t.app, UnreadFolders::default()).unwrap();
        assert_eq!(
            t.store().string_setting(SETTING_UNREAD_FOLDERS).unwrap(),
            ""
        );
        assert_eq!(list_keys(&t, "unread").await, "c/1 c/5");
    }

    #[test]
    fn normalize_unread_folders_cases() {
        let got = normalize_unread_folders(UnreadFolders {
            include: strings(&["b/2", "a/1", "a/1"]),
            exclude: strings(&["a/1", " c/3 "]),
        });
        assert_eq!(
            got,
            UnreadFolders {
                include: strings(&["b/2"]),
                exclude: strings(&["a/1", "c/3"]),
            }
        );
    }
}
