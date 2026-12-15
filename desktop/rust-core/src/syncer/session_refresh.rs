//! 会话里的账号列表会在运行中变化: 别人把邮箱共享给自己、撤销共享、改了共享邮箱的名字。
//! 会话资源只在连上时读一次, 不重读的话新共享的邮箱要等程序重启才出现。
//!
//! 重读的时机:
//!   - 推送里出现会话里没有的账号 (新共享的邮箱一有变化就会推过来, 这是最快的信号)
//!   - 每次断线重连 (重连前那段空窗里的变化推送不会补发)
//!   - 用户点「立即同步」
//!   - 兜底每 [`SESSION_CHECK_INTERVAL`] 一次 (撤销共享、改名不会产生推送)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;
use serde_json::value::RawValue;

use super::{SyncError, SyncResult, Syncer, lock};
use crate::jmap::{Account, Session, capability};

const SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
const SESSION_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 账号连续几次不在会话里才删它的缓存。
/// 一次缺失可能是服务端的瞬时异常 (改 ACL 的中途、目录后端只返回了一部分), 而信任名单、译文只存在本机, 删了找不回来。
const MISSING_CONFIRMATIONS: u32 = 2;

/// 一次重读会话前后账号列表的差异 (本机账号 id)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountDiff {
    pub added: Vec<String>,
    /// 确认已失去访问、缓存已删掉的账号 (见 `prune`), 不是这一次会话里刚好少了的账号。
    pub removed: Vec<String>,
    /// 名称或个人/共享属性变了的账号, 只需要更新缓存里的账号行。
    pub renamed: Vec<String>,
    /// 公布的能力变了的账号 (服务器升级、管理员开关了日历等): 更新账号行让界面重新按能力显示功能,
    /// 再同步一次, 新支持的日历/通讯录/网盘随即引导。
    pub capabilities: Vec<String>,
}

impl AccountDiff {
    /// 账号列表是否没有变化。
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.renamed.is_empty()
            && self.capabilities.is_empty()
    }
}

impl Syncer {
    /// 请求尽快重读一次会话, 不阻塞; 已有待处理的请求时合并。
    pub fn request_session_refresh(&self) {
        self.session_refresh.notify_one();
    }

    /// API 响应的 sessionState 与当前会话不同时请求重读会话 (RFC 8620 §3.4):
    /// 网关在上游邮箱状态变化时改会话 state, 账号能力 (上游状态) 随之更新。
    /// 同一个值只请求一次: 重读没换上会话 (比如校验没通过) 时, 不该让之后每个请求都再触发一次。
    /// 直接拼请求的调用方 (不经同步器) 也经它报告。
    pub fn note_session_state(&self, state: &str) {
        if state.is_empty() {
            return;
        }
        let sess = self.session();
        if sess.state == state {
            return;
        }
        {
            let mut prev = lock(&self.stale_session_state);
            if *prev == state {
                return;
            }
            state.clone_into(&mut prev);
        }
        tracing::info!(known = %sess.state, reported = %state, "session state changed, re-reading the session");
        self.request_session_refresh();
    }

    /// 当前会话里是否有该账号 (服务器账号 id)。
    pub(super) fn knows_account(&self, server_id: &str) -> bool {
        self.session().accounts.contains_key(server_id)
    }

    /// 处理重读请求与定时兜底, 不返回 (随同步循环一起丢弃)。
    pub(super) async fn watch_session(&self) {
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + SESSION_CHECK_INTERVAL,
            SESSION_CHECK_INTERVAL,
        );
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                () = self.session_refresh.notified() => {}
            }
            if let Err(err) = self.refresh_session().await {
                tracing::warn!(error = %err, "refresh session");
            }
        }
    }

    /// 重读会话资源, 账号有变化时回调 `accounts_changed` 并同步新出现的账号。
    ///
    /// 定时兜底与重连可能同时触发, 串行执行: 并发时两次都会拿旧会话做对比, 同一个新账号被回调、引导两遍。
    pub async fn refresh_session(&self) -> SyncResult<()> {
        let mut missing = self.session_mu.lock().await;
        let before = self.session();

        // 只取回不换上: 在用的会话不能被超时后迟到的结果直接改写, 校验通过才换。
        let fresh =
            match tokio::time::timeout(SESSION_FETCH_TIMEOUT, self.client.fetch_session()).await {
                Ok(Ok(fresh)) => fresh,
                Ok(Err(err)) => return Err(SyncError::Session(err)),
                Err(_) => return Err(SyncError::SessionTimeout),
            };
        // 撤销共享会删掉那个账号的整份缓存, 所以只信看起来完整的会话: 个人账号不见了一定是服务端异常
        // (维护中、目录后端暂时不可用), 不换上, 等下一次再读。
        if !has_personal(&fresh.accounts) {
            return Err(SyncError::NoPersonalAccount);
        }
        let mut diff = diff_accounts(&before.accounts, &fresh.accounts);
        diff.renamed = with_primary_change(diff.renamed, &before, &fresh);
        self.client.set_session(fresh);

        diff.added = self.locals(&diff.added);
        diff.renamed = self.locals(&diff.renamed);
        diff.capabilities = self.locals(&diff.capabilities);
        // 会话里少了的账号先不删缓存, 交给 prune 连续两次确认; diff.removed 只放确认删掉的。
        diff.removed = self.prune(&mut missing).await;
        drop(missing);
        if diff.is_empty() {
            return Ok(());
        }
        tracing::info!(added = ?diff.added, removed = ?diff.removed, renamed = ?diff.renamed, capabilities = ?diff.capabilities, "session accounts changed");
        self.events.accounts_changed(&diff);
        for id in diff.added.iter().chain(&diff.capabilities) {
            if let Err(err) = self.sync_account(id).await {
                self.log_sync_error("sync new account", id, &err);
            }
        }
        Ok(())
    }

    /// 连上时对比缓存与会话, 记下缓存里有、会话里已没有的账号 (程序关着时被撤销的共享)。
    /// 只记一次, 由之后的重读会话确认后再删; 返回这一次确认删掉的账号。
    pub async fn prune_accounts(&self) -> Vec<String> {
        let mut missing = self.session_mu.lock().await;
        self.prune(&mut missing).await
    }

    /// 删掉连续 [`MISSING_CONFIRMATIONS`] 次不在会话里的账号的缓存, 返回删掉的账号。调用方持有 session_mu。
    async fn prune(&self, missing: &mut HashMap<String, u32>) -> Vec<String> {
        let sess = self.session();
        let cached = match self.read(|st| st.accounts()).await {
            Ok(cached) => cached,
            Err(err) => {
                tracing::warn!(error = %err, "list cached accounts");
                return Vec::new();
            }
        };
        let mut removed = Vec::new();
        let mut seen = HashSet::new();
        for acc in cached {
            let id = acc.account.id;
            // 缓存库里还有别的登录的账号, 它们不在这个会话里是正常的。
            if !self.owns(&id) {
                continue;
            }
            seen.insert(id.clone());
            if sess.accounts.contains_key(&self.server(&id)) {
                missing.remove(&id);
                continue;
            }
            let count = missing.entry(id.clone()).or_insert(0);
            *count += 1;
            if *count < MISSING_CONFIRMATIONS {
                tracing::info!(account = %id, "account missing from session, waiting for confirmation");
                continue;
            }
            // 持同步锁删除: 这个账号可能还有一次拉取在途, 删完它又写回来就成了没有账号行的孤儿数据。
            let result = {
                let _guard = self.mu.lock().await;
                let target = id.clone();
                self.writing(move |st| st.remove_account(&target)).await
            };
            if let Err(err) = result {
                tracing::error!(account = %id, error = %err, "remove account cache");
                continue;
            }
            missing.remove(&id);
            removed.push(id);
        }
        missing.retain(|id, _| seen.contains(id));
        removed
    }

    /// 把一组服务器账号 id 换成本机账号 id。
    fn locals(&self, ids: &[String]) -> Vec<String> {
        ids.iter().map(|id| self.local(id)).collect()
    }
}

/// 对比两份会话账号表, 返回服务器账号 id (各列表已排序)。
fn diff_accounts(
    before: &BTreeMap<String, Account>,
    after: &BTreeMap<String, Account>,
) -> AccountDiff {
    let mut d = AccountDiff::default();
    for (id, acc) in after {
        match before.get(id) {
            None => d.added.push(id.clone()),
            Some(old) => {
                if old.name != acc.name || old.is_personal != acc.is_personal {
                    d.renamed.push(id.clone());
                }
                if !same_capabilities(&old.account_capabilities, &acc.account_capabilities) {
                    d.capabilities.push(id.clone());
                }
            }
        }
    }
    d.removed = before
        .keys()
        .filter(|id| !after.contains_key(*id))
        .cloned()
        .collect();
    d
}

/// 比较两份账号能力表: 能力集合与各能力对象 (定时发送上限等参数) 都相同。
/// 按 JSON 值比较而不是按字节: 服务器每次输出的键顺序不保证一致, 按字节比会让每次重读会话都当作变化、多跑一轮同步。
fn same_capabilities(
    a: &BTreeMap<String, Box<RawValue>>,
    b: &BTreeMap<String, Box<RawValue>>,
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(uri, x)| {
        let Some(y) = b.get(uri) else {
            return false;
        };
        if x.get() == y.get() {
            return true;
        }
        match (
            serde_json::from_str::<Value>(x.get()),
            serde_json::from_str::<Value>(y.get()),
        ) {
            (Ok(vx), Ok(vy)) => vx == vy,
            _ => false,
        }
    })
}

/// 把默认邮箱 (primaryAccounts 的邮件账号) 换了的前后两个账号并进 renamed, 让缓存里的账号行随之重写。
fn with_primary_change(mut renamed: Vec<String>, before: &Session, after: &Session) -> Vec<String> {
    let old = before.primary_account(capability::MAIL).unwrap_or_default();
    let cur = after.primary_account(capability::MAIL).unwrap_or_default();
    if old == cur {
        return renamed;
    }
    for id in [old, cur] {
        if after.accounts.contains_key(id) && !renamed.iter().any(|r| r == id) {
            renamed.push(id.to_owned());
        }
    }
    renamed.sort();
    renamed
}

fn has_personal(accounts: &BTreeMap<String, Account>) -> bool {
    accounts.values().any(|a| a.is_personal)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{client_with, open_store, session_with};
    use super::*;
    use crate::store::{AccountRow, upsert_accounts};
    use serde_json::json;

    fn accounts(v: Value) -> BTreeMap<String, Account> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn test_diff_accounts() {
        let before = accounts(json!({
            "c": {"name": "me@example.com", "isPersonal": true},
            "e": {"name": "support@example.com"},
            "f": {"name": "finance@example.com"},
        }));
        let after = accounts(json!({
            "c": {"name": "me@example.com", "isPersonal": true},
            "e": {"name": "help@example.com"},
            "s": {"name": "archive@example.com"},
        }));
        let d = diff_accounts(&before, &after);
        assert_eq!(d.added, vec!["s"]);
        assert_eq!(d.removed, vec!["f"]);
        assert_eq!(d.renamed, vec!["e"]);
        assert!(diff_accounts(&before, &before).is_empty());
    }

    // 能力集合或能力对象变了的账号单独列出, 没变的不列。
    #[test]
    fn test_diff_accounts_capabilities() {
        let before = accounts(json!({
            "c": {"name": "me", "isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}},
            "e": {"name": "support", "accountCapabilities": {"urn:ietf:params:jmap:submission": {"maxDelayedSend": 0}}},
            "f": {"name": "finance", "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}},
            "g": {"name": "ops", "accountCapabilities": {"urn:ietf:params:jmap:submission": {"a": 1, "b": 2}}},
        }));
        // 同样的能力对象换了键顺序与空白, 不算变化。
        let after: BTreeMap<String, Account> = serde_json::from_str(
            r#"{
            "c": {"name": "me", "isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:calendars": {}}},
            "e": {"name": "support", "accountCapabilities": {"urn:ietf:params:jmap:submission": {"maxDelayedSend": 60}}},
            "f": {"name": "finance", "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}},
            "g": {"name": "ops", "accountCapabilities": {"urn:ietf:params:jmap:submission": { "b":2, "a":1 }}}
        }"#,
        )
        .unwrap();
        let d = diff_accounts(&before, &after);
        assert_eq!(d.capabilities, vec!["c", "e"]);
        assert!(d.added.is_empty() && d.removed.is_empty() && d.renamed.is_empty());
    }

    #[test]
    fn test_has_personal() {
        assert!(!has_personal(&accounts(json!({"e": {"name": "support"}}))));
        assert!(has_personal(&accounts(json!({"c": {"isPersonal": true}}))));
    }

    fn seed_accounts(st: &crate::store::Store, ids: &[(&str, bool)]) {
        let rows: Vec<AccountRow> = ids
            .iter()
            .map(|(id, personal)| AccountRow {
                id: (*id).to_owned(),
                is_personal: *personal,
                ..AccountRow::default()
            })
            .collect();
        st.write(|tx| upsert_accounts(tx, &rows, &HashMap::new()))
            .unwrap();
    }

    fn cached(st: &crate::store::Store) -> Vec<String> {
        let mut ids: Vec<String> = st
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| a.account.id)
            .collect();
        ids.sort();
        ids
    }

    // 会话里少了的账号要连续两次缺失才删缓存; 中途又出现就重新计数。
    #[tokio::test]
    async fn test_prune_accounts_needs_confirmation() {
        let (st, _dir) = open_store();
        seed_accounts(&st, &[("c", true), ("s", false)]);
        let full = || session_with(json!({"c": {"isPersonal": true}, "s": {"name": "archive"}}));
        let partial = || session_with(json!({"c": {"isPersonal": true}}));
        let client = client_with(partial());
        let s = Syncer::new(client.clone(), st.clone());

        assert!(s.prune_accounts().await.is_empty(), "first miss");
        // 又出现了: 计数清零, 下一次缺失仍只算第一次。
        client.set_session(full());
        s.prune_accounts().await;
        client.set_session(partial());
        assert!(
            s.prune_accounts().await.is_empty(),
            "miss after reappearing"
        );
        assert_eq!(cached(&st), vec!["c", "s"]);
        assert_eq!(s.prune_accounts().await, vec!["s"]);
        assert_eq!(cached(&st), vec!["c"]);
    }

    // 清理失去访问的账号时只看自己的账号: 别的登录的缓存不在这个会话里是正常的, 不能删。
    #[tokio::test]
    async fn test_prune_accounts_ignores_other_sign_ins() {
        let (st, _dir) = open_store();
        seed_accounts(&st, &[("c", true), ("s2~c", true), ("s2~e", false)]);
        let s = Syncer::new(
            client_with(session_with(json!({"c": {"isPersonal": true}}))),
            st.clone(),
        )
        .with_sign_in("s2");
        s.prune_accounts().await;
        assert_eq!(s.prune_accounts().await, vec!["s2~e"]);
        assert_eq!(cached(&st), vec!["c", "s2~c"]);
    }

    // 响应里报的 sessionState 与会话不同时只请求一次重读。
    #[tokio::test]
    async fn test_note_session_state_once() {
        let (st, _dir) = open_store();
        let s = Syncer::new(client_with(session_with(json!({}))), st);
        s.note_session_state("s1"); // 与会话相同
        s.note_session_state("");
        assert!(lock(&s.stale_session_state).is_empty());
        s.note_session_state("s2");
        s.note_session_state("s2");
        assert_eq!(lock(&s.stale_session_state).as_str(), "s2");
        // 有一个待处理的许可。
        tokio::time::timeout(Duration::from_millis(100), s.session_refresh.notified())
            .await
            .unwrap();
    }
}
