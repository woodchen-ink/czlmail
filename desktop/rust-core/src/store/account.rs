//! accounts 表: 会话里发现的账号与它们的原始能力表。

use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{Transaction, params};

use super::{Store, StoreError, StoreResult};

/// 写进 accounts 表的账号。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountRow {
    pub id: String,
    pub name: String,
    pub is_personal: bool,
    /// 会话 primaryAccounts 的邮件账号指向它 (登录的默认邮箱)。
    pub primary: bool,
}

/// 缓存里的账号。
///
/// Go 版的 `store.Account` 直接带着给界面的 `features` / `upstream`, 由 `capability.Decode` /
/// `upstream.Decode` 从 `capabilities` 解出; 这里保留原始能力串, 经 [`CachedAccount::features`] /
/// [`CachedAccount::upstream`] 解出。界面上的账号 (连同 signIn / signInHost) 由持有它们的上层拼装。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CachedAccount {
    pub account: AccountRow,
    /// account_capabilities 列: URI → 能力对象的 JSON; 早期版本只存 URI 数组, 读取方两种都要认。
    pub capabilities: String,
}

/// 原始能力表: URI → 能力对象。与 [`crate::capability::Capabilities`] 是同一个类型。
pub use crate::capability::Capabilities;

impl CachedAccount {
    /// 账号能用的功能 (Go 的 `capability.Decode`): 旧版存的 URI 数组也认, 没存过能力时当作全部支持。
    pub fn features(&self) -> crate::capability::Features {
        crate::capability::decode(&self.capabilities)
    }

    /// 网关账号的上游状态 (Go 的 `upstream.Decode`), 不是网关账号时为 `None`。
    pub fn upstream(&self) -> Option<crate::upstream::Info> {
        crate::upstream::decode(&self.capabilities)
    }
}

impl Store {
    /// 读出已缓存的账号, 个人账号排在共享账号前面。
    pub fn accounts(&self) -> StoreResult<Vec<CachedAccount>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT id, name, is_personal, is_primary, account_capabilities FROM accounts
                     ORDER BY is_personal DESC, is_primary DESC, name",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(CachedAccount {
                        account: AccountRow {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            is_personal: r.get::<_, i64>(2)? != 0,
                            primary: r.get::<_, i64>(3)? != 0,
                        },
                        capabilities: r.get(4)?,
                    })
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }
}

/// 写入会话里发现的账号。`caps_by_account` 是各账号的原始能力表, 没有的账号存空对象
/// (与 Go 的 `capability.Encode(nil)` 一致)。
pub fn upsert_accounts(
    tx: &Transaction<'_>,
    accounts: &[AccountRow],
    caps_by_account: &HashMap<String, Capabilities>,
) -> StoreResult<()> {
    let now = Timestamp::now().as_second();
    let empty = Capabilities::new();
    for a in accounts {
        let caps = serde_json::to_string(caps_by_account.get(&a.id).unwrap_or(&empty))
            .map_err(StoreError::Encode)?;
        tx.execute(
            "INSERT INTO accounts (id, name, is_personal, is_primary, account_capabilities, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET
                 name                 = excluded.name,
                 is_personal          = excluded.is_personal,
                 is_primary           = excluded.is_primary,
                 account_capabilities = excluded.account_capabilities,
                 updated_at           = excluded.updated_at",
            params![a.id, a.name, a.is_personal, a.primary, caps, now],
        )
        .map_err(StoreError::query)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{Value, json};

    use super::{AccountRow, Capabilities, upsert_accounts};
    use crate::capability::Features;
    use crate::store::{StoreError, testing};

    fn personal(id: &str) -> AccountRow {
        AccountRow {
            id: id.into(),
            is_personal: true,
            ..AccountRow::default()
        }
    }

    fn caps(v: Value) -> Capabilities {
        match v {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    /// Go 的 TestAccountFeatures: 账号行存下的能力原样读回 (旧版存的 URI 数组照原样给出),
    /// 解出的功能开关与 Go 相同。
    #[test]
    fn account_features() {
        let (s, _dir) = testing::open();
        let by_account = HashMap::from([
            (
                "c".to_owned(),
                caps(json!({
                    "urn:ietf:params:jmap:mail": {},
                    "urn:ietf:params:jmap:submission": {"maxDelayedSend": 120},
                    "urn:ietf:params:jmap:calendars": {},
                })),
            ),
            (
                "s2~g".to_owned(),
                caps(json!({"urn:ietf:params:jmap:mail": {}})),
            ),
        ]);
        let rows = [
            personal("c"),
            personal("s2~g"),
            AccountRow {
                id: "x".into(),
                ..AccountRow::default()
            },
        ];
        s.write(|tx| upsert_accounts(tx, &rows, &by_account))
            .unwrap();
        s.write(|tx| {
            tx.execute(
                r#"INSERT INTO accounts (id, name, account_capabilities, updated_at) VALUES ('old', '', '["urn:ietf:params:jmap:mail","urn:ietf:params:jmap:sieve"]', 0)"#,
                [],
            )
            .map_err(StoreError::query)
        })
        .unwrap();

        let got: HashMap<String, Value> = s
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| (a.account.id, serde_json::from_str(&a.capabilities).unwrap()))
            .collect();
        assert_eq!(
            got["c"]["urn:ietf:params:jmap:submission"]["maxDelayedSend"],
            120
        );
        assert_eq!(got["c"].as_object().unwrap().len(), 3);
        assert_eq!(got["s2~g"], json!({"urn:ietf:params:jmap:mail": {}}));
        assert_eq!(got["x"], json!({}));
        assert_eq!(
            got["old"],
            json!(["urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:sieve"])
        );

        // 功能开关 (Go 用例的断言): 账号行的能力经 capability 解码。
        let features: HashMap<String, Features> = s
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| (a.account.id.clone(), a.features()))
            .collect();
        let want = [
            (
                "c",
                Features {
                    submission: true,
                    max_delayed_send: 120,
                    calendars: true,
                    ..Features::default()
                },
            ),
            ("s2~g", Features::default()),
            ("x", Features::all()),
            (
                "old",
                Features {
                    sieve: true,
                    ..Features::default()
                },
            ),
        ];
        for (id, w) in want {
            assert_eq!(features[id], w, "{id}: features");
        }
    }

    /// 网关账号的上游状态从缓存的能力里读出; 普通账号与旧版的 URI 数组没有。
    #[test]
    fn account_upstream() {
        let (s, _dir) = testing::open();
        let by_account = HashMap::from([(
            "g".to_owned(),
            caps(json!({
                "urn:ietf:params:jmap:mail": {},
                "https://czl.net/jmap/upstream": {"kind": "imap", "status": "authRequired", "code": 7},
            })),
        )]);
        s.write(|tx| upsert_accounts(tx, &[personal("g"), personal("c")], &by_account))
            .unwrap();
        let list = s.accounts().unwrap();
        let by_id = |id: &str| list.iter().find(|a| a.account.id == id).unwrap();
        let info = by_id("g").upstream().unwrap();
        assert_eq!(
            (info.kind.as_str(), info.status.as_str(), info.code),
            ("imap", "authRequired", 7)
        );
        assert_eq!(by_id("c").upstream(), None);
    }

    /// 移除附加登录时它的账号行连同能力一起删掉, 其余登录的能力不动。
    #[test]
    fn remove_sign_in_drops_features() {
        let (s, _dir) = testing::open();
        let by_account = HashMap::from([
            (
                "c".to_owned(),
                caps(
                    json!({"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:calendars": {}}),
                ),
            ),
            (
                "s2~c".to_owned(),
                caps(json!({"urn:ietf:params:jmap:mail": {}})),
            ),
        ]);
        s.write(|tx| upsert_accounts(tx, &[personal("c"), personal("s2~c")], &by_account))
            .unwrap();
        s.remove_sign_in_data("s2").unwrap();
        let n: i64 = s
            .read(|db| {
                db.query_row("SELECT COUNT(*) FROM accounts WHERE id = 's2~c'", [], |r| {
                    r.get(0)
                })
                .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(n, 0);
        let list = s.accounts().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].account.id, "c");
        assert!(
            list[0]
                .capabilities
                .contains("urn:ietf:params:jmap:calendars")
        );
    }
}
