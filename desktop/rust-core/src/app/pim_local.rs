//! 日历、通讯录、网盘里只读写本地缓存的方法 (Go `api_calendar.go` / `api_contacts.go` / `api_files.go` 的本地部分)。

use std::collections::HashSet;

use serde_json::Value;

use super::{App, LocalMethod, args::reply};
use crate::{
    AppResult, gostrings,
    store::{FileNode, Recipient, SETTING_FILE_FAVORITES},
};

/// 联系人列表一次取回的上限。个人通讯录很少超过几千人, 前端再按字母分组。
const MAX_CONTACTS: i64 = 5000;
/// 面包屑的最大深度, 防止节点的父链成环时一直走下去。
const MAX_PATH_DEPTH: usize = 64;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListCalendars" => |a, _| reply(a.store()?.calendars()?),
        "ListAddressBooks" => |a, _| reply(a.store()?.address_books()?),
        // accountId / bookId 为空表示全部。
        "ListContacts" => |a, args| {
            let (acc, book, query): (String, String, String) =
                (args.get(0)?, args.get(1)?, args.get(2)?);
            reply(a.store()?.contacts(&acc, &book, &query, MAX_CONTACTS)?)
        },
        // 邮件里点开发件人、收件人时判断是「添加到通讯录」还是「编辑联系人」(不含只在信任发件人通讯录里的卡片)。
        "ContactsWithEmail" => {
            |a, args| reply(a.store()?.contacts_with_email(&args.get::<String>(0)?)?)
        }
        "SearchRecipients" => |a, args| reply(search_recipients(a, &args.get::<String>(0)?)?),
        // 收件人候选里点 × 或按 Delete: 这个往来地址不再出现在候选中。
        "HideRecipient" => |a, args| {
            a.store()?.hide_recipient(&args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        "ListFiles" => |a, args| {
            reply(
                a.store()?
                    .file_nodes(&args.get::<String>(0)?, &args.get::<String>(1)?)?,
            )
        },
        // 按名称检索整个账号的文件。
        "SearchFiles" => |a, args| {
            reply(a.store()?.search_file_nodes(
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
                500,
            )?)
        },
        "FilePath" => |a, args| {
            reply(file_path(
                a,
                &args.get::<String>(0)?,
                args.get::<String>(1)?,
            )?)
        },
        "FileFavorites" => |a, _| reply(file_favorites(a)?),
        "SetFileFavorite" => |a, args| {
            set_file_favorite(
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

/// 写信的收件人输入框补全: 先通讯录, 再最近往来的地址, 按地址去重, 最多 12 个。
fn search_recipients(a: &App, query: &str) -> AppResult<Vec<Recipient>> {
    let store = a.store()?;
    let contacts = store.search_recipients(query, 8)?;
    let Ok(recent) = store.search_correspondents(query, 12) else {
        return Ok(contacts);
    };
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(contacts.len() + recent.len());
    for r in contacts.into_iter().chain(recent) {
        if !seen.insert(gostrings::to_lower(&r.email)) {
            continue;
        }
        out.push(r);
        if out.len() >= 12 {
            break;
        }
    }
    Ok(out)
}

/// 从根到该节点的路径 (不含根), 用于面包屑。Go 里一个都没有时是 nil 切片, 给界面的是 null。
fn file_path(a: &App, account_id: &str, mut id: String) -> AppResult<Option<Vec<FileNode>>> {
    let store = a.store()?;
    let mut out = Vec::new();
    while !id.is_empty() && out.len() < MAX_PATH_DEPTH {
        let Ok(n) = store.file_node_by_id(account_id, &id) else {
            break;
        };
        id = n.parent_id.clone();
        out.push(n);
    }
    out.reverse();
    Ok((!out.is_empty()).then_some(out))
}

/// 收藏的文件 (键为 "账号/节点 id"), 本地没有的跳过。
fn favorite_keys(a: &App) -> Vec<String> {
    a.store()
        .ok()
        .and_then(|s| s.string_setting(SETTING_FILE_FAVORITES).ok())
        .and_then(|raw| {
            serde_json::from_str::<Option<Vec<String>>>(&raw)
                .ok()
                .flatten()
        })
        .unwrap_or_default()
}

fn file_favorites(a: &App) -> AppResult<Option<Vec<FileNode>>> {
    let store = a.store()?;
    let out: Vec<FileNode> = favorite_keys(a)
        .iter()
        .filter_map(|k| k.split_once('/'))
        .filter_map(|(acc, id)| store.file_node_by_id(acc, id).ok())
        .collect();
    Ok((!out.is_empty()).then_some(out))
}

/// 收藏或取消收藏。
fn set_file_favorite(a: &App, account_id: &str, id: &str, favorite: bool) -> AppResult<()> {
    let store = a.store()?;
    let key = format!("{account_id}/{id}");
    let mut next: Vec<String> = favorite_keys(a).into_iter().filter(|k| *k != key).collect();
    if favorite {
        next.push(key);
    }
    // Go 里一个都不剩时是 nil 切片, 存成 null。
    let data = if next.is_empty() {
        "null".to_owned()
    } else {
        crate::gojson::to_string(&next).unwrap_or_default()
    };
    store.set_string_setting(SETTING_FILE_FAVORITES, &data)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        app::testing::TestApp,
        store::{FileNode, upsert_file_nodes},
    };

    #[tokio::test]
    async fn file_path_and_favorites() {
        let t = TestApp::new();
        let node = |id: &str, parent: &str| {
            let n = FileNode {
                id: id.into(),
                parent_id: parent.into(),
                name: id.into(),
                ..FileNode::default()
            };
            (n, "{}".to_owned())
        };
        t.store()
            .write(|tx| {
                upsert_file_nodes(
                    tx,
                    "c",
                    &[node("root", ""), node("a", "root"), node("b", "a")],
                )
            })
            .unwrap();
        let path = t
            .app
            .call("FilePath", vec![json!("c"), json!("b")])
            .await
            .unwrap();
        let ids: Vec<&str> = path
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["root", "a", "b"]);
        assert_eq!(
            t.app
                .call("FilePath", vec![json!("c"), json!("")])
                .await
                .unwrap(),
            json!(null)
        );

        assert_eq!(
            t.app.call("FileFavorites", vec![]).await.unwrap(),
            json!(null)
        );
        for (id, fav) in [("a", true), ("b", true), ("gone", true), ("a", false)] {
            t.app
                .call("SetFileFavorite", vec![json!("c"), json!(id), json!(fav)])
                .await
                .unwrap();
        }
        let favs = t.app.call("FileFavorites", vec![]).await.unwrap();
        let ids: Vec<&str> = favs
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["b"]);
    }

    #[tokio::test]
    async fn empty_pim_lists() {
        let t = TestApp::new();
        for m in ["ListCalendars", "ListAddressBooks"] {
            assert!(t.app.call(m, vec![]).await.is_ok(), "{m}");
        }
        assert!(
            t.app
                .call("ListContacts", vec![json!(""), json!(""), json!("")])
                .await
                .is_ok()
        );
        assert_eq!(
            t.app
                .call("SearchRecipients", vec![json!("x")])
                .await
                .unwrap(),
            json!([])
        );
        assert_eq!(
            t.app
                .call("ContactsWithEmail", vec![json!("x@example.com")])
                .await
                .unwrap(),
            json!([])
        );
    }
}
