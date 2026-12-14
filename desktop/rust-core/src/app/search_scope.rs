//! 搜索面板的范围与条件 (Go `api_search_scope.go`)。
//!
//! 范围: 当前文件夹、当前文件夹及其子文件夹、当前邮箱 (账号)、除垃圾邮件与已删除外的全部文件夹、全部邮箱。
//! 界面默认是「除垃圾邮件与已删除外」(同筛选文件夹的 all): 搜索结果不该被垃圾邮件与删掉的邮件占满。
//! 先出本地结果 (`SearchEmailsScoped`), 再让服务端按同样条件检索 (`SearchEmailsScopedOnServer`),
//! 命中而本地没有的经会话补进缓存后合并; 没有会话 (离线、未登录) 时只有本地结果。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::Deserialize;
use serde_json::Value;

use super::{
    App, Args,
    args::reply,
    mail_local::{FILL_PAGE_TIMEOUT, with_codes},
    smart_folders::{SMART_VIEW_PREFIX, smart_folder_query},
    state::ServerQuery,
    unified::{UNIFIED_UNREAD, split_view_account},
};
use crate::{
    AppResult,
    gojson::null_default,
    store::{EmailFilter, EmailSummary, KIND_JUNK, KIND_TRASH, MailboxRef, SearchText},
};

const SCOPE_FOLDER: &str = "folder";
const SCOPE_SUBFOLDERS: &str = "subfolders";
const SCOPE_ACCOUNT: &str = "account";
const SCOPE_NO_JUNK: &str = "nojunk";

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["SearchEmailsScoped", "SearchEmailsScopedOnServer"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    let server = match method {
        "SearchEmailsScoped" => false,
        "SearchEmailsScopedOnServer" => true,
        _ => return None,
    };
    Some(search(app, args, server).await)
}

async fn search(app: &Arc<App>, args: &Args, server: bool) -> AppResult<Value> {
    let scope: SearchScope = args.get(0)?;
    let query: String = args.get(1)?;
    let limit: i64 = args.get(2)?;
    reply(app.search_scoped(scope, query, limit, server).await?)
}

/// 一次搜索的范围与条件: 选的范围、界面当前所在的位置, 以及搜索面板上的条件。
/// 条件的零值不筛选; 没有文字也没有条件时不搜索。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SearchScope {
    /// folder / subfolders / account / nojunk / all; 认不出的按 all。
    #[serde(deserialize_with = "null_default")]
    kind: String,
    /// 统一视图 (同 ListUnified 的 view), 在某个账号的文件夹里时为空。
    #[serde(deserialize_with = "null_default")]
    view: String,
    #[serde(deserialize_with = "null_default")]
    account_id: String,
    #[serde(deserialize_with = "null_default")]
    mailbox_id: String,
    /// 发件人、收件人 (含抄送)、主题里要包含的文字, `body` 是正文里要包含的字词。
    #[serde(deserialize_with = "null_default")]
    from: String,
    #[serde(deserialize_with = "null_default")]
    to: String,
    #[serde(deserialize_with = "null_default")]
    subject: String,
    #[serde(deserialize_with = "null_default")]
    body: String,
    /// 收件日期 (本机时区的 YYYY-MM-DD) 的起止, 两头都含; 空串不限。
    #[serde(deserialize_with = "null_default")]
    after: String,
    #[serde(deserialize_with = "null_default")]
    before: String,
    /// 邮件大小 (字节) 的下限与上限, 0 不限。
    #[serde(deserialize_with = "null_default")]
    min_size: i64,
    #[serde(deserialize_with = "null_default")]
    max_size: i64,
    /// 面板上的快速筛选: 未读、已读、星标 (待办模式下是旗标)、有附件。
    #[serde(deserialize_with = "null_default")]
    unread: bool,
    #[serde(deserialize_with = "null_default")]
    read: bool,
    #[serde(deserialize_with = "null_default")]
    flagged: bool,
    #[serde(deserialize_with = "null_default")]
    attachment: bool,
    /// 「无标签」: 界面传入全部标签的关键字, 邮件一个都不能有。
    #[serde(deserialize_with = "null_default")]
    not_keywords: Vec<String>,
}

/// 面板条件对应的本地与服务端条件; after / before 已换成时间。
struct Conditions {
    local: EmailFilter,
    /// 几组条件, 满足任意一组即可: 「收件人」含抄送, 而服务端的 to 与 cc 是两个条件。
    server: Vec<ServerQuery>,
    any: bool,
}

/// 本机时区的那一天零点; 写错的日期不限。
fn local_day(s: &str) -> Option<Timestamp> {
    let d = Date::strptime("%Y-%m-%d", s.trim()).ok()?;
    d.to_zoned_datetime(TimeZone::system())
        .ok()
        .map(|z| z.timestamp())
}

impl SearchScope {
    /// 换算面板条件; `text` 是搜索框里的文字, 只进服务端条件 (本地经 SearchText)。
    fn conditions(&self, text: &str) -> Conditions {
        let after = local_day(&self.after);
        // 截止日当天也算: 上限取第二天零点。
        let before = Date::strptime("%Y-%m-%d", self.before.trim())
            .ok()
            .and_then(|d| d.tomorrow().ok())
            .and_then(|d| d.to_zoned_datetime(TimeZone::system()).ok())
            .map(|z| z.timestamp());
        let not_keywords: Vec<String> = self
            .not_keywords
            .iter()
            .map(|k| k.trim())
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
            .collect();
        let (min_size, max_size) = (self.min_size.max(0), self.max_size.max(0));
        let local = EmailFilter {
            unread: self.unread,
            read: self.read,
            attachment: self.attachment,
            from: self.from.clone(),
            to: self.to.clone(),
            subject: self.subject.clone(),
            after,
            before,
            min_size,
            max_size,
            not_keywords: not_keywords.clone(),
            flag: if self.flagged {
                "flagged".to_owned()
            } else {
                String::new()
            },
            ..EmailFilter::default()
        };
        let f = ServerQuery {
            text: text.trim().to_owned(),
            from: self.from.trim().to_owned(),
            to: self.to.trim().to_owned(),
            subject: self.subject.trim().to_owned(),
            body: self.body.trim().to_owned(),
            after,
            before,
            unread: self.unread,
            read: self.read,
            flagged: self.flagged,
            has_attachment: self.attachment,
            min_size,
            max_size,
            not_keywords,
            ..ServerQuery::default()
        };
        let any = !f.text.is_empty()
            || !f.from.is_empty()
            || !f.to.is_empty()
            || !f.subject.is_empty()
            || !f.body.is_empty()
            || after.is_some()
            || before.is_some()
            || f.min_size > 0
            || f.max_size > 0
            || f.unread
            || f.read
            || f.flagged
            || f.has_attachment
            || !f.not_keywords.is_empty();
        let mut server = vec![f.clone()];
        if !f.to.is_empty() {
            server.push(ServerQuery {
                cc: f.to.clone(),
                to: String::new(),
                ..f
            });
        }
        Conditions { local, server, any }
    }
}

/// 一个账号里要搜的部分。
#[derive(Debug, Clone, Default)]
struct Target {
    account_id: String,
    /// 为空表示整个账号。
    boxes: Vec<MailboxRef>,
    /// 「除垃圾邮件与已删除外」排除的文件夹: 服务端用一个条件排除, 不必逐个查 boxes。
    not_only_in: Vec<String>,
    /// 统一视图自带的条件 (「未读」、筛选文件夹), 只在本地缓存里查得了。
    filter: EmailFilter,
}

impl Target {
    /// 只搜本地缓存: 带条件的视图与它的列表一样只看本地。
    fn local_only(&self) -> bool {
        let f = &self.filter;
        f.unread
            || !f.flag.is_empty()
            || !f.keywords.is_empty()
            || f.attachment
            || !f.from.is_empty()
    }
}

/// 按收件时间倒序 (稳定), 留前 `limit` 封。
fn newest_first(list: &mut Vec<EmailSummary>, limit: usize) {
    list.sort_by_key(|x| std::cmp::Reverse(x.received_at));
    list.truncate(limit);
}

impl App {
    async fn search_scoped(
        self: &Arc<Self>,
        scope: SearchScope,
        query: String,
        limit: i64,
        server: bool,
    ) -> AppResult<Option<Vec<EmailSummary>>> {
        self.store()?;
        let limit = usize::try_from(limit)
            .ok()
            .filter(|l| (1..=200).contains(l))
            .unwrap_or(50);
        let cond = Arc::new(scope.conditions(&query));
        // 没有文字也没有条件就是不搜索; 只有条件 (如「这个文件夹里有附件的未读」) 时按条件列出。
        if !cond.any {
            return Ok(None);
        }
        let text = Arc::new(SearchText {
            text: query,
            body: scope.body.clone(),
        });
        let targets = self.blocking(move |a| a.search_targets(&scope)).await?;
        // 各账号并行; 单个账号失败只记日志, 一个共享邮箱出错不该让整个搜索没有结果。
        let mut tasks = tokio::task::JoinSet::new();
        for (i, t) in targets.into_iter().enumerate() {
            let (app, text, cond) = (Arc::clone(self), Arc::clone(&text), Arc::clone(&cond));
            tasks.spawn(async move {
                let account = t.account_id.clone();
                match app.search_target(t, text, cond, limit, server).await {
                    Ok(list) => (i, list),
                    Err(err) => {
                        tracing::warn!(account = %account, error = %err, "scoped search");
                        (i, Vec::new())
                    }
                }
            });
        }
        let mut results = tasks.join_all().await;
        results.sort_by_key(|(i, _)| *i);
        let mut merged: Vec<EmailSummary> = results.into_iter().flat_map(|(_, l)| l).collect();
        newest_first(&mut merged, limit);
        Ok(Some(with_codes(merged)))
    }

    /// 检索一个账号里的范围; `server` 为真时合并服务端的结果。
    async fn search_target(
        self: &Arc<Self>,
        t: Target,
        text: Arc<SearchText>,
        cond: Arc<Conditions>,
        limit: usize,
        server: bool,
    ) -> AppResult<Vec<EmailSummary>> {
        let mut remote = Vec::new();
        if server
            && !t.local_only()
            && let Ok(route) = self.route(&t.account_id).await
        {
            let mut queries = cond.server.clone();
            let mut ids = Vec::new();
            if t.not_only_in.is_empty() {
                ids = t.boxes.iter().map(|b| b.mailbox_id.clone()).collect();
            } else {
                for q in &mut queries {
                    q.not_only_in = t.not_only_in.clone();
                }
            }
            let search = route
                .session
                .search_server(&t.account_id, &queries, &ids, limit);
            match tokio::time::timeout(FILL_PAGE_TIMEOUT, search).await {
                Ok(Ok(found)) => remote = found,
                Ok(Err(err)) => {
                    tracing::warn!(account = %t.account_id, error = %err, "scoped server search")
                }
                Err(_) => tracing::warn!(account = %t.account_id, "scoped server search timed out"),
            }
        }
        self.blocking(move |a| {
            let store = a.store()?;
            // 视图自带的条件与面板的条件同时满足。
            let filters = [t.filter.clone(), cond.local.clone()];
            let local = store.search_filtered(&t.account_id, &t.boxes, &filters, &text, limit)?;
            let seen: HashSet<&str> = local.iter().map(|e| e.id.as_str()).collect();
            let extra: Vec<String> = remote
                .into_iter()
                .filter(|id| !seen.contains(id.as_str()))
                .collect();
            // 服务端命中的再按本地的状态与文件夹过一遍: 刚在本机标为已读、移走的不该再冒出来。
            // 文字条件以服务器为准: 正文多半不在本地, 本地的子串匹配也不认非英文字母的大小写与变音符号。
            let state = EmailFilter {
                from: String::new(),
                to: String::new(),
                subject: String::new(),
                ..cond.local.clone()
            };
            let more = store.filter_email_ids(&t.account_id, &extra, &t.boxes, &[state])?;
            let mut list = local;
            list.extend(more);
            newest_first(&mut list, limit);
            store.fill_mailbox_ids(&t.account_id, &mut list)?;
            Ok(list)
        })
        .await
    }

    /// 把搜索范围换算成各账号里要搜的部分。
    ///
    /// 统一视图里没有「当前邮箱」, 这时「当前邮箱」按全部邮箱搜; 侧栏里按账号展开的行 ("unread@s2~a") 算那个账号。
    /// 统一视图的「当前文件夹」是视图里各账号的那些文件夹 (如各账号的收件箱), 「未读」与筛选文件夹还带着视图的条件。
    /// 「除垃圾邮件与已删除外」按「当前邮箱」的账号 (统一视图里是全部账号) 去掉这两类文件夹;
    /// 正打开着其中一类时那一类不去掉: 在「已删除」里搜索, 要找的多半就是删掉的邮件。
    fn search_targets(&self, sc: &SearchScope) -> AppResult<Vec<Target>> {
        let store = self.store()?;
        let (view, only) = split_view_account(&sc.view);
        match sc.kind.as_str() {
            SCOPE_FOLDER | SCOPE_SUBFOLDERS => {
                let mut subfolders = sc.kind == SCOPE_SUBFOLDERS;
                let mut filter = EmailFilter::default();
                let refs = if view.is_empty() {
                    if sc.account_id.is_empty() || sc.mailbox_id.is_empty() {
                        return self.search_targets(&SearchScope {
                            kind: SCOPE_ACCOUNT.to_owned(),
                            account_id: sc.account_id.clone(),
                            ..SearchScope::default()
                        });
                    }
                    vec![MailboxRef {
                        account_id: sc.account_id.clone(),
                        mailbox_id: sc.mailbox_id.clone(),
                    }]
                } else if let Some(id) = view.strip_prefix(SMART_VIEW_PREFIX) {
                    let f = self.smart_folder_by_id(id)?;
                    let snap = self.load_smart_mailboxes()?;
                    // 筛选文件夹自己定了在哪些文件夹里找, 不再往下展开子文件夹。
                    subfolders = false;
                    let (refs, f) = smart_folder_query(&snap, &f, only);
                    filter = f;
                    refs
                } else {
                    let mut boxes = self.unified_mailboxes(view)?;
                    if !only.is_empty() {
                        boxes.retain(|b| b.account_id == only);
                    }
                    filter.unread = view == UNIFIED_UNREAD;
                    boxes
                };
                let refs = if subfolders {
                    self.with_subfolders(&refs)?
                } else {
                    refs
                };
                Ok(group_targets(refs, &filter))
            }
            SCOPE_ACCOUNT | SCOPE_NO_JUNK => {
                let mut accounts = Vec::new();
                if view.is_empty() && !sc.account_id.is_empty() {
                    accounts.push(sc.account_id.clone());
                } else if !only.is_empty() {
                    accounts.push(only.to_owned());
                }
                if sc.kind == SCOPE_ACCOUNT {
                    if let Some(acc) = accounts.into_iter().next() {
                        return Ok(vec![Target {
                            account_id: acc,
                            ..Target::default()
                        }]);
                    }
                    return self.all_account_targets();
                }
                if accounts.is_empty() {
                    accounts = store
                        .accounts()?
                        .into_iter()
                        .map(|a| a.account.id)
                        .collect();
                }
                let mut out = Vec::new();
                for acc in accounts {
                    let boxes = store.mailboxes(&acc)?;
                    let mut open = view.to_owned();
                    if view.is_empty()
                        && let Some(b) = boxes.iter().find(|b| b.id == sc.mailbox_id)
                    {
                        open = b.kind.clone();
                    }
                    let mut t = Target {
                        account_id: acc.clone(),
                        ..Target::default()
                    };
                    for b in boxes {
                        if (b.kind == KIND_JUNK || b.kind == KIND_TRASH) && b.kind != open {
                            t.not_only_in.push(b.id);
                        } else {
                            t.boxes.push(MailboxRef {
                                account_id: acc.clone(),
                                mailbox_id: b.id,
                            });
                        }
                    }
                    // 没有要去掉的文件夹时就是整个账号; 只剩要去掉的文件夹时没有可搜的。
                    if t.not_only_in.is_empty() {
                        t.boxes.clear();
                    } else if t.boxes.is_empty() {
                        continue;
                    }
                    out.push(t);
                }
                Ok(out)
            }
            _ => self.all_account_targets(),
        }
    }

    fn all_account_targets(&self) -> AppResult<Vec<Target>> {
        Ok(self
            .store()?
            .accounts()?
            .into_iter()
            .map(|a| Target {
                account_id: a.account.id,
                ..Target::default()
            })
            .collect())
    }

    /// 在 refs 之外加上它们各自的全部子文件夹 (逐层往下), 去重, 先后顺序不变。
    fn with_subfolders(&self, refs: &[MailboxRef]) -> AppResult<Vec<MailboxRef>> {
        let store = self.store()?;
        let mut children: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in refs {
            if !children.contains_key(&r.account_id) {
                let mut kids: HashMap<String, Vec<String>> = HashMap::new();
                for b in store.mailboxes(&r.account_id)? {
                    if !b.parent_id.is_empty() {
                        kids.entry(b.parent_id).or_default().push(b.id);
                    }
                }
                children.insert(r.account_id.clone(), kids);
            }
            let kids = &children[&r.account_id];
            let mut queue = VecDeque::from([r.mailbox_id.clone()]);
            while let Some(id) = queue.pop_front() {
                let item = MailboxRef {
                    account_id: r.account_id.clone(),
                    mailbox_id: id.clone(),
                };
                if !seen.insert(item.clone()) {
                    continue;
                }
                out.push(item);
                queue.extend(kids.get(&id).into_iter().flatten().cloned());
            }
        }
        Ok(out)
    }
}

/// 把文件夹按账号分组, 账号的顺序同 refs 里第一次出现的顺序。
fn group_targets(refs: Vec<MailboxRef>, filter: &EmailFilter) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for r in refs {
        let i = *index.entry(r.account_id.clone()).or_insert_with(|| {
            out.push(Target {
                account_id: r.account_id.clone(),
                filter: filter.clone(),
                ..Target::default()
            });
            out.len() - 1
        });
        if let Some(t) = out.get_mut(i) {
            t.boxes.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, civil::date, tz::TimeZone};
    use serde_json::{Value, json};

    use crate::{
        app::{smart_folders::tests::smart_folder_test_app, testing::TestApp},
        store::{Address, Email, Mailbox, upsert_emails, upsert_mailboxes},
    };

    fn email(
        id: &str,
        subject: &str,
        mailbox: &str,
        received_at: Timestamp,
        keywords: &[&str],
    ) -> Email {
        Email {
            id: id.into(),
            subject: subject.into(),
            mailbox_ids: vec![mailbox.into()],
            received_at,
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            ..Email::default()
        }
    }

    fn addr(email: &str) -> Vec<Address> {
        vec![Address {
            email: email.into(),
            ..Address::default()
        }]
    }

    async fn search(t: &TestApp, scope: Value, query: &str) -> Vec<String> {
        let got = t
            .app
            .call("SearchEmailsScoped", vec![scope, json!(query), json!(50)])
            .await
            .unwrap();
        got.as_array()
            .map(|l| {
                l.iter()
                    .map(|e| {
                        format!(
                            "{}/{}",
                            e["accountId"].as_str().unwrap(),
                            e["id"].as_str().unwrap()
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 搜索范围: 当前文件夹、含子文件夹、当前邮箱、全部邮箱; 统一视图里「当前文件夹」是视图里各账号的那些文件夹。
    #[tokio::test]
    async fn search_emails_scoped() {
        let t = smart_folder_test_app();
        let at = |i: i64| Timestamp::from_second(1_700_000_100 + i).unwrap();
        let store = t.store();
        store
            .write(|tx| {
                // c 的收件箱下有两层子文件夹: Projekty/2026。
                let sub = |id: &str, parent: &str, name: &str| Mailbox {
                    id: id.into(),
                    parent_id: parent.into(),
                    name: name.into(),
                    ..Mailbox::default()
                };
                upsert_mailboxes(
                    tx,
                    "c",
                    &[sub("proj", "in", "Projekty"), sub("proj26", "proj", "2026")],
                )?;
                upsert_emails(
                    tx,
                    "c",
                    &[
                        email("f-in", "Faktura doručená", "in", at(9), &["$seen"]),
                        email("f-proj", "Faktura projekt", "proj", at(8), &[]),
                        email("f-26", "Faktura 2026", "proj26", at(7), &[]),
                        email("f-arch", "Faktura archiv", "arch", at(6), &[]),
                        email("f-junk", "Faktura spam", "junk", at(4), &[]),
                    ],
                )?;
                upsert_emails(
                    tx,
                    "s2~g",
                    &[email("f-g", "Faktura Gmail", "in", at(5), &[])],
                )
            })
            .unwrap();

        let all = "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g c/f-junk";
        let cases = [
            (
                "folder",
                json!({"kind": "folder", "accountId": "c", "mailboxId": "in"}),
                "c/f-in",
            ),
            (
                "subfolders",
                json!({"kind": "subfolders", "accountId": "c", "mailboxId": "in"}),
                "c/f-in c/f-proj c/f-26",
            ),
            (
                "subfolders of a leaf",
                json!({"kind": "subfolders", "accountId": "c", "mailboxId": "proj26"}),
                "c/f-26",
            ),
            (
                "account",
                json!({"kind": "account", "accountId": "c", "mailboxId": "in"}),
                "c/f-in c/f-proj c/f-26 c/f-arch c/f-junk",
            ),
            (
                "account without junk and trash",
                json!({"kind": "nojunk", "accountId": "c", "mailboxId": "in"}),
                "c/f-in c/f-proj c/f-26 c/f-arch",
            ),
            // 正打开着垃圾邮件时搜得到它里面的。
            (
                "default scope inside junk",
                json!({"kind": "nojunk", "accountId": "c", "mailboxId": "junk"}),
                "c/f-in c/f-proj c/f-26 c/f-arch c/f-junk",
            ),
            (
                "default scope inside unified junk",
                json!({"kind": "nojunk", "view": "junk"}),
                all,
            ),
            (
                "all",
                json!({"kind": "all", "accountId": "c", "mailboxId": "in"}),
                all,
            ),
            (
                "unknown kind searches everything",
                json!({"kind": "x"}),
                all,
            ),
            (
                "unified without junk and trash",
                json!({"kind": "nojunk", "view": "inbox"}),
                "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g",
            ),
            (
                "folder without a folder = account",
                json!({"kind": "folder", "accountId": "s2~g"}),
                "s2~g/f-g",
            ),
            // 统一收件箱: 各账号的收件箱, 含子文件夹时连同 c 的子文件夹。
            (
                "unified folder",
                json!({"kind": "folder", "view": "inbox"}),
                "c/f-in s2~g/f-g",
            ),
            (
                "unified subfolders",
                json!({"kind": "subfolders", "view": "inbox"}),
                "c/f-in c/f-proj c/f-26 s2~g/f-g",
            ),
            (
                "unified folder of one account",
                json!({"kind": "folder", "view": "inbox@s2~g"}),
                "s2~g/f-g",
            ),
            // 统一视图里没有当前邮箱: 搜全部邮箱; 按账号展开的行搜那个账号。
            (
                "unified account",
                json!({"kind": "account", "view": "inbox"}),
                all,
            ),
            (
                "unified account row",
                json!({"kind": "account", "view": "unread@s2~g"}),
                "s2~g/f-g",
            ),
            // 「未读」: 只搜它那些文件夹里的未读 (f-in 已读)。
            (
                "unread folder",
                json!({"kind": "folder", "view": "unread"}),
                "c/f-proj c/f-26 c/f-arch s2~g/f-g",
            ),
            // 面板条件与文字同时满足。
            (
                "read only",
                json!({"kind": "nojunk", "accountId": "c", "read": true}),
                "c/f-in",
            ),
            (
                "unread in subfolders",
                json!({"kind": "subfolders", "accountId": "c", "mailboxId": "in", "unread": true}),
                "c/f-proj c/f-26",
            ),
            (
                "subject",
                json!({"kind": "all", "subject": "archiv"}),
                "c/f-arch",
            ),
        ];
        for (name, scope, want) in cases {
            assert_eq!(search(&t, scope, "faktura").await.join(" "), want, "{name}");
        }
    }

    /// 搜索面板: 没有文字时按条件列出; 发件人、收件人、日期 (含截止日)、大小、星标、附件、无标签。
    #[tokio::test]
    async fn search_emails_scoped_conditions() {
        let t = smart_folder_test_app();
        let day = |d: i8| {
            date(2026, 12, d)
                .at(12, 0, 0, 0)
                .to_zoned_datetime(TimeZone::system())
                .unwrap()
                .timestamp()
        };
        t.store()
            .write(|tx| {
                let mut a = email("a", "Objednávka", "in", day(1), &["$flagged", "prace"]);
                a.from = vec![Address {
                    name: "Eva".into(),
                    email: "eva@shop.example".into(),
                }];
                a.to = addr("me@example");
                a.size = 2 << 20;
                a.has_attachment = true;
                let mut b = email("b", "Schůzka", "in", day(5), &[]);
                b.from = addr("petr@firma.example");
                b.cc = addr("eva@shop.example");
                b.size = 10 << 10;
                let mut c = email("c", "Spam", "junk", day(6), &[]);
                c.from = addr("eva@shop.example");
                upsert_emails(tx, "c", &[a, b, c])
            })
            .unwrap();
        let cases = [
            ("nothing to search", json!({}), "", ""),
            ("from", json!({"from": "eva@"}), "", "a"),
            (
                "from with junk",
                json!({"kind": "account", "from": "eva@"}),
                "",
                "c a",
            ),
            ("to includes cc", json!({"to": "eva@"}), "", "b"),
            (
                "date range includes the last day",
                json!({"after": "2026-12-01", "before": "2026-12-05"}),
                "",
                "b a",
            ),
            ("date after", json!({"after": "2026-12-02"}), "", "b"),
            ("larger than 1 MB", json!({"minSize": 1 << 20}), "", "a"),
            ("smaller than 1 MB", json!({"maxSize": 1 << 20}), "", "b"),
            ("starred", json!({"flagged": true}), "", "a"),
            ("attachment", json!({"attachment": true}), "", "a"),
            ("no tags", json!({"notKeywords": ["prace", " "]}), "", "b"),
            ("conditions and text", json!({"to": "me@"}), "objed", "a"),
            (
                "text that does not match",
                json!({"to": "me@"}),
                "schůzka",
                "",
            ),
        ];
        for (name, mut scope, query, want) in cases {
            scope["accountId"] = json!("c");
            scope["mailboxId"] = json!("in");
            if scope.get("kind").is_none() {
                scope["kind"] = json!("nojunk");
            }
            let got: Vec<String> = search(&t, scope, query)
                .await
                .into_iter()
                .filter_map(|k| k.strip_prefix("c/").map(str::to_owned))
                .filter(|id| ["a", "b", "c"].contains(&id.as_str()))
                .collect();
            assert_eq!(got.join(" "), want, "{name}");
        }
    }

    /// 筛选文件夹自己的条件与面板的条件同时满足, 面板不能把它的发件人、旗标换掉。
    #[tokio::test]
    async fn search_in_smart_folder_keeps_its_conditions() {
        let t = smart_folder_test_app();
        let at = Timestamp::from_second(1_800_000_000).unwrap();
        t.store()
            .write(|tx| {
                let mut boss = email("boss", "zz", "in", at, &["$flagged"]);
                boss.from = addr("boss@firma.example");
                let mut eva = email("eva", "zz", "in", at, &[]);
                eva.from = addr("eva@firma.example");
                upsert_emails(tx, "c", &[boss, eva])
            })
            .unwrap();
        let f = t
            .app
            .call(
                "SaveSmartFolder",
                vec![json!({"name": "Boss", "from": "boss", "scope": "all"})],
            )
            .await
            .unwrap();
        let view = format!("smart:{}", f["id"].as_str().unwrap());
        for (mut scope, want) in [
            (json!({"from": "firma"}), "c/boss"),
            (json!({"from": "eva"}), ""),
            (json!({"flagged": true}), "c/boss"),
        ] {
            scope["kind"] = json!("folder");
            scope["view"] = json!(view);
            assert_eq!(
                search(&t, scope.clone(), "").await.join(" "),
                want,
                "{scope}"
            );
        }
    }

    /// 没有会话时服务端检索退回本地结果。
    #[tokio::test]
    async fn server_search_without_a_session_is_local() {
        let t = smart_folder_test_app();
        let got = t
            .app
            .call(
                "SearchEmailsScopedOnServer",
                vec![json!({"kind": "all", "unread": true}), json!(""), json!(10)],
            )
            .await
            .unwrap();
        // 全部邮箱里的未读: c 的收件箱两封、垃圾邮件一封。
        assert_eq!(got.as_array().unwrap().len(), 3);
    }
}
