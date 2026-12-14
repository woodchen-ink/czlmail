//! 账号与登录的先后 (设置 → 账户 → 可访问的邮箱里拖动; Go `account_order.go`)。
//!
//! ListAccounts 按它排, 侧栏、「全部账号」、写信的发件身份跟着变。
//! 存成一条同步的账户设置, 值是同步键 (见 `account_looks`) 的 JSON 数组: 登录那一节用登录的同步键, 账号用账号的;
//! 与名字、颜色一起经个人网盘的 account-settings.json 同步, 整条"最后修改者胜"。空值 (墓碑) 是默认顺序。
//! 列表里没有的登录 (后来加的) 排在列出的后面, 没有的账号同理; 登录里个人账号始终在共享账号前面。

use std::collections::{HashMap, HashSet};

use super::{App, account_looks::LookSignIn, session::Account, settings::EVENT_ACCOUNTS_CHANGED};
use crate::{AppResult, accountid, store::StoreError};

/// 本机 app_settings 里账号先后的键 (前缀 `accountOrder:` 后接 `list`, 只有一条)。
pub(super) const ACCOUNT_ORDER_KEY: &str = "accountOrder:list";
/// 限制列表长度; 别的设备上的键要留着, 已删掉的账号的键也会留下, 不让它无限长。
const MAX_ACCOUNT_ORDER: usize = 200;

pub(super) fn encode_account_order(keys: &[String]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(keys).unwrap_or_default()
}

pub(super) fn decode_account_order(v: &str) -> Vec<String> {
    if v.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Option<Vec<String>>>(v)
        .ok()
        .flatten()
        .unwrap_or_default()
}

impl App {
    /// 本机存的先后 (同步键); 没设或读不到时为空。
    pub(super) fn stored_account_order(&self) -> Vec<String> {
        self.store()
            .ok()
            .and_then(|s| s.string_setting(ACCOUNT_ORDER_KEY).ok())
            .map(|v| decode_account_order(&v))
            .unwrap_or_default()
    }
}

/// 保存账号与登录的先后。keys 是界面的本机键, 与 SetAccountLook 一样: 账号 id,
/// 登录那一节是 "signin:" + 登录前缀 (主登录 "signin:")。空列表恢复默认顺序。
/// 已存的列表里本机不认识的键 (别的设备上的登录) 接在后面留着。
pub(super) fn set_account_order(a: &App, keys: &[String]) -> AppResult<()> {
    let store = a.store()?;
    let mut out = Vec::new();
    if !keys.is_empty() {
        let mut seen = HashSet::new();
        for k in keys {
            let sync_key = a.account_look_sync_key(k)?;
            if seen.insert(sync_key.clone()) {
                out.push(sync_key);
            }
        }
        for k in a.stored_account_order() {
            if out.len() < MAX_ACCOUNT_ORDER && seen.insert(k.clone()) {
                out.push(k);
            }
        }
    }
    let value = encode_account_order(&out);
    match store.string_setting(ACCOUNT_ORDER_KEY) {
        Ok(cur) if cur == value => return Ok(()),
        Err(StoreError::NotFound) if value.is_empty() => return Ok(()),
        Ok(_) | Err(StoreError::NotFound) => {}
        Err(err) => return Err(err.into()),
    }
    a.put_account_setting(ACCOUNT_ORDER_KEY, &value)?;
    a.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
    Ok(())
}

/// 排 ListAccounts 的结果: 先按登录 (用户排过的在前, 其余按 `default_sign_in` 的添加顺序),
/// 登录里个人账号在前, 再按用户排的先后, 其余保留 list 原来的顺序 (库里的「默认邮箱在前、按名称」)。
/// `order` 是同步键的先后; `sign_ins` 是本机的登录 (键是登录前缀), 不在其中的登录 (已移除、缓存还没删完) 排最后。
pub(super) fn sort_accounts(
    list: &mut Vec<Account>,
    order: &[String],
    sign_ins: &HashMap<String, LookSignIn>,
    default_sign_in: &HashMap<String, usize>,
) {
    let mut pos: HashMap<&str, usize> = HashMap::with_capacity(order.len());
    for (i, k) in order.iter().enumerate() {
        pos.entry(k.as_str()).or_insert(i);
    }
    let rank = |key: &str, known: bool, fallback: usize| -> usize {
        match pos.get(key) {
            Some(i) if known => *i,
            _ => pos.len() + fallback,
        }
    };
    let none = LookSignIn::default();
    let mut ranked: Vec<(usize, bool, usize, Account)> = std::mem::take(list)
        .into_iter()
        .enumerate()
        .map(|(i, acc)| {
            let (prefix, server_id) = accountid::split(&acc.id);
            let si = sign_ins.get(prefix);
            let known = si.is_some();
            let si = si.unwrap_or(&none);
            let def = default_sign_in
                .get(prefix)
                .copied()
                .unwrap_or(default_sign_in.len());
            let sign_in = rank(&si.sync_key("", true), known, def);
            let in_sign_in = rank(&si.sync_key(server_id, false), known, i);
            (sign_in, !acc.is_personal, in_sign_in, acc)
        })
        .collect();
    // 稳定排序: 同名次的保留原来的先后。
    ranked.sort_by_key(|x| (x.0, x.1, x.2));
    *list = ranked.into_iter().map(|(_, _, _, acc)| acc).collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    fn ids(list: &[Account]) -> Vec<String> {
        list.iter().map(|a| a.id.clone()).collect()
    }

    fn acc(id: &str, personal: bool) -> Account {
        Account {
            id: id.to_owned(),
            is_personal: personal,
            ..Account::default()
        }
    }

    fn look(id: &str, endpoint: &str, user: &str) -> (String, LookSignIn) {
        (
            id.to_owned(),
            LookSignIn {
                id: id.to_owned(),
                endpoint: endpoint.to_owned(),
                user: user.to_owned(),
            },
        )
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn sort_accounts_cases() {
        let sign_ins = HashMap::from([
            look("", "https://mail", "me"),
            look("s2", "http://gw", "gmail"),
            look("s3", "http://gw", "work"),
        ]);
        let def = HashMap::from([
            ("".to_owned(), 0),
            ("s2".to_owned(), 1),
            ("s3".to_owned(), 2),
        ]);
        // 库里的顺序: 个人在前、按名称。
        let base = vec![
            acc("c", true),
            acc("s2~a", true),
            acc("s2~b", true),
            acc("s2~g", true),
            acc("s3~w", true),
            acc("shared", false),
        ];
        let run = |order: &[&str]| {
            let mut list = base.clone();
            sort_accounts(&mut list, &strings(order), &sign_ins, &def);
            ids(&list)
        };

        assert_eq!(run(&[]), ["c", "shared", "s2~a", "s2~b", "s2~g", "s3~w"]);
        // Exchange 排上去, Gmail 里 g 在 a 前; b 与主登录不在列表里。
        assert_eq!(
            run(&[
                "http://gw#@work",
                "http://gw#g",
                "http://gw#a",
                "elsewhere#@x"
            ]),
            ["s3~w", "c", "shared", "s2~g", "s2~a", "s2~b"]
        );
        // 共享账号即使排在列表第一也留在个人账号后面。
        assert_eq!(
            run(&["https://mail#shared", "https://mail#c"]),
            ["c", "shared", "s2~a", "s2~b", "s2~g", "s3~w"]
        );
        // 主登录可以往下挪。
        assert_eq!(
            run(&["http://gw#@gmail", "https://mail#@me"]),
            ["s2~a", "s2~b", "s2~g", "c", "shared", "s3~w"]
        );
    }

    #[tokio::test]
    async fn set_account_order_round_trip() {
        let t = TestApp::new();
        t.set_sign_ins(
            "https://Mail.example/jmap/",
            "me",
            &[
                ("s2", "http://localhost:18090/jmap", "gmail"),
                ("s3", "http://localhost:18090/jmap", "work"),
            ],
        );
        t.accounts(&[
            ("c", true, false),
            ("s2~a", true, false),
            ("s2~b", true, false),
            ("s3~w", true, false),
        ]);
        // 别的设备上多一个这里没有的登录: 它的键要留着。
        t.store()
            .set_string_setting(
                ACCOUNT_ORDER_KEY,
                &encode_account_order(&strings(&[
                    "https://other#@x",
                    "https://mail.example/jmap#@me",
                ])),
            )
            .unwrap();

        let keys = strings(&[
            "signin:s3",
            "s3~w",
            "signin:",
            "c",
            "signin:s2",
            "s2~b",
            "s2~a",
        ]);
        set_account_order(&t.app, &keys).unwrap();
        assert!(
            t.events
                .names()
                .contains(&EVENT_ACCOUNTS_CHANGED.to_owned())
        );
        let stored = t.store().string_setting(ACCOUNT_ORDER_KEY).unwrap();
        assert_eq!(
            decode_account_order(&stored),
            [
                "http://localhost:18090/jmap#@work",
                "http://localhost:18090/jmap#w",
                "https://mail.example/jmap#@me",
                "https://mail.example/jmap#c",
                "http://localhost:18090/jmap#@gmail",
                "http://localhost:18090/jmap#b",
                "http://localhost:18090/jmap#a",
                "https://other#@x",
            ]
        );
        let list = t.app.call("ListAccounts", vec![]).await.unwrap();
        let got: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, ["s3~w", "c", "s2~b", "s2~a"]);

        // 同样的顺序再存一次: 不写也不通知。
        t.events.clear();
        set_account_order(&t.app, &keys).unwrap();
        assert!(t.events.names().is_empty(), "{:?}", t.events.names());

        // 空列表 = 默认顺序 (墓碑)。
        set_account_order(&t.app, &[]).unwrap();
        assert_eq!(t.store().string_setting(ACCOUNT_ORDER_KEY).unwrap(), "");
        let list = t.app.call("ListAccounts", vec![]).await.unwrap();
        let got: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, ["c", "s2~a", "s2~b", "s3~w"]);

        assert!(set_account_order(&t.app, &strings(&["s9~x"])).is_err());
    }
}
