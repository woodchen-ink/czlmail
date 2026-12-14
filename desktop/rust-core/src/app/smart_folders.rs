//! 筛选文件夹 (Go `smart_folders.go` 的本机部分; 同 Outlook 的搜索文件夹、Apple Mail 的智能邮箱)。
//!
//! 用户自己组合条件 —— 未读、待办旗标、标签、有附件、发件人、账号、在哪些文件夹里找 ——
//! 侧栏「全部账号」里排在「未读」下面, 点开是跨账号合流的列表。与「未读」视图一样只看本地缓存。
//! (`RefreshSmartFolder` 让服务器按关键字补齐, 要会话, 在 `mail_refresh`。)
//!
//! 定义跨设备同步与标签相同: 个人网盘的 CZL Mail/smart-folders.json, 本机每条一行 app_settings (smartFolder:<id>),
//! 逐条"最后修改者胜", 删除写空值 (墓碑)。账号条件存同步键 (会话地址 + 服务器上的账号 id, 见 `account_looks`),
//! 界面用本机账号 id; 本机没有的登录的账号原样保留, 不因在这台设备上改了别的条件而丢掉。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App, LocalMethod,
    account_looks::{LookSignIn, SIGN_IN_LOOK_PREFIX, truncate_chars},
    args::reply,
    hooks::DriveFile,
    message_tags::{collapse_spaces, validate_label},
    settings::{EVENT_SETTINGS_CHANGED, SETTING_UNIFIED_EXCLUDED},
    unread_folders::UnreadFolders,
};
use crate::{
    AppError, AppResult, accountid,
    gojson::null_default,
    gostrings,
    store::{
        EmailFilter, EmailSummary, FilteredCount, KIND_INBOX, KIND_JUNK, KIND_TRASH, Mailbox,
        MailboxRef, StoreError, TimedSetting,
    },
};

/// 本机 app_settings 里筛选文件夹的键前缀, 后接 id。
pub(super) const SMART_FOLDER_PREFIX: &str = "smartFolder:";
/// 统一视图里筛选文件夹的 view: "smart:" + id。
pub(super) const SMART_VIEW_PREFIX: &str = "smart:";

/// 同「未读」视图: 默认不含垃圾邮件、已删除、已发送、草稿与定时发送, 用户改了「未读」的文件夹时跟着改。
const SCOPE_DEFAULT: &str = "";
const SCOPE_INBOX: &str = "inbox";
/// 除垃圾邮件与已删除以外的全部文件夹。
const SCOPE_ALL: &str = "all";

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetSmartFolders" => |a, _| reply(get_smart_folders(a)?),
        "SaveSmartFolder" => |a, args| reply(save_smart_folder(a, args.get(0)?)?),
        "SetSmartFolderOrder" => |a, args| {
            let ids: Option<Vec<String>> = args.get(0)?;
            set_smart_folder_order(a, &ids.unwrap_or_default())?;
            Ok(Value::Null)
        },
        "DeleteSmartFolder" => |a, args| {
            delete_smart_folder(a, &args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        "SmartFolderCounts" => |a, _| reply(smart_folder_counts(a)?),
        _ => return None,
    })
}

/// 一个筛选文件夹, 各条件同时满足; 没设的条件不筛选。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SmartFolder {
    #[serde(deserialize_with = "null_default")]
    pub(super) id: String,
    #[serde(deserialize_with = "null_default")]
    pub(super) name: String,
    /// 只列未读。
    #[serde(deserialize_with = "null_default")]
    pub(super) unread: bool,
    /// 待办旗标: "flagged" 待办, "completed" 已完成, 空串不限。
    #[serde(deserialize_with = "null_default")]
    pub(super) flag: String,
    /// 标签的关键字, 邮件有其中任意一个即可。
    #[serde(deserialize_with = "null_default")]
    pub(super) tags: Vec<String>,
    /// 只列有附件的。
    #[serde(deserialize_with = "null_default")]
    pub(super) attachment: bool,
    /// 发件人名字或地址里要包含的文字。
    #[serde(deserialize_with = "null_default")]
    pub(super) from: String,
    /// 本机账号 id; 与 `accounts_elsewhere` 都为空表示并入「全部账号」的所有账号。
    #[serde(deserialize_with = "null_default")]
    pub(super) accounts: Vec<String>,
    /// 选了的、但不在这台设备上的登录里的账号数 (保存时原样保留)。
    #[serde(deserialize_with = "null_default")]
    pub(super) accounts_elsewhere: i64,
    /// 在哪些文件夹里找: "" 同「未读」, "inbox" 只在收件箱, "all" 除垃圾邮件与已删除外的全部。
    #[serde(deserialize_with = "null_default")]
    pub(super) scope: String,
}

/// 筛选文件夹里本地缓存的邮件数与其中的未读数, `accounts` 按本机账号 id 分开数 (没有的账号不出现)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct SmartFolderCount {
    total: i64,
    unread: i64,
    accounts: BTreeMap<String, FilteredCount>,
}

/// 一条定义的存储值 (也是同步文件里的一条); 名字为空是墓碑。字段顺序同 Go, 存出来的 JSON 逐字节一致。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct SmartFolderValue {
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    name: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_false")]
    unread: bool,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    flag: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    tags: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_false")]
    attachment: bool,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    from: String,
    /// 账号的同步键。
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    accounts: Vec<String>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    scope: String,
    /// 新建的时间 (Unix 毫秒); 改条件不变。
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_zero")]
    created: i64,
    /// 设置里排的先后 (从 1 起); 0 是没排过, 排在排过的后面、按新建时间。
    #[serde(deserialize_with = "null_default", skip_serializing_if = "is_zero")]
    position: i64,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// 去掉首尾空白、限制长度, 不认识的取值丢掉, 标签去重排序。
pub(super) fn normalize_smart_folder(mut v: SmartFolderValue) -> SmartFolderValue {
    v.name = truncate_chars(&collapse_spaces(&v.name), 64);
    v.position = v.position.max(0);
    if v.flag != "flagged" && v.flag != "completed" {
        v.flag.clear();
    }
    if v.scope != SCOPE_INBOX && v.scope != SCOPE_ALL {
        v.scope = SCOPE_DEFAULT.to_owned();
    }
    v.from = truncate_chars(v.from.trim(), 128);
    let mut tags: Vec<String> = Vec::new();
    for kw in &v.tags {
        let kw = gostrings::to_lower(kw.trim());
        if validate_label(&kw).is_ok() && !tags.contains(&kw) {
            tags.push(kw);
        }
    }
    tags.sort();
    v.tags = tags;
    let mut accounts: Vec<String> = Vec::new();
    for k in &v.accounts {
        if !k.is_empty() && !accounts.contains(k) {
            accounts.push(k.clone());
        }
    }
    accounts.sort();
    v.accounts = accounts;
    v
}

pub(super) fn encode_smart_folder(v: &SmartFolderValue) -> String {
    if v.name.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(v).unwrap_or_default()
}

pub(super) fn decode_smart_folder(s: &str) -> SmartFolderValue {
    let v = if s.is_empty() {
        SmartFolderValue::default()
    } else {
        serde_json::from_str(s).unwrap_or_default()
    };
    normalize_smart_folder(v)
}

/// 拆开账号的同步键: 会话地址与服务器上的账号 id。登录那一节的键 (#@用户) 不是账号。
fn smart_account_key(key: &str) -> Option<(&str, &str)> {
    key.split_once('#')
        .filter(|(_, server_id)| !server_id.is_empty() && !server_id.starts_with('@'))
}

/// 把一个同步键换成本机账号 id; 同一台服务器登了两个人时只取靠前的登录 (同收藏的文件夹)。
fn local_smart_account(key: &str, sign_ins: &[LookSignIn]) -> Option<String> {
    let (endpoint, server_id) = smart_account_key(key)?;
    sign_ins
        .iter()
        .find(|si| si.endpoint == endpoint)
        .map(|si| accountid::join(&si.id, server_id))
}

impl SmartFolderValue {
    fn local(&self, id: &str, sign_ins: &[LookSignIn]) -> SmartFolder {
        let mut f = SmartFolder {
            id: id.to_owned(),
            name: self.name.clone(),
            unread: self.unread,
            flag: self.flag.clone(),
            tags: self.tags.clone(),
            attachment: self.attachment,
            from: self.from.clone(),
            accounts: Vec::new(),
            accounts_elsewhere: 0,
            scope: self.scope.clone(),
        };
        for key in &self.accounts {
            match local_smart_account(key, sign_ins) {
                Some(acc) => f.accounts.push(acc),
                None => f.accounts_elsewhere += 1,
            }
        }
        f
    }
}

/// 按排过的先后 (没排过的按新建时间) 列出筛选文件夹。
fn get_smart_folders(a: &App) -> AppResult<Vec<SmartFolder>> {
    let rows = a.store()?.timed_settings_with_prefix(SMART_FOLDER_PREFIX)?;
    Ok(smart_folder_list(&rows, &a.look_sign_ins()))
}

/// 让没排过的 (0) 排在排过的后面。
fn position_rank(p: i64) -> i64 {
    if p <= 0 { i64::MAX } else { p }
}

fn smart_folder_list(
    rows: &HashMap<String, TimedSetting>,
    sign_ins: &[LookSignIn],
) -> Vec<SmartFolder> {
    let mut list: Vec<(&String, SmartFolderValue)> = rows
        .iter()
        .map(|(id, row)| (id, decode_smart_folder(&row.value)))
        .filter(|(_, v)| !v.name.is_empty())
        .collect();
    list.sort_by(|(xi, x), (yi, y)| {
        position_rank(x.position)
            .cmp(&position_rank(y.position))
            .then(x.created.cmp(&y.created))
            .then_with(|| xi.cmp(yi))
    });
    list.iter().map(|(id, v)| v.local(id, sign_ins)).collect()
}

fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// 新建 (id 为空) 或修改一个筛选文件夹, 返回保存后的定义。名字不能为空。
fn save_smart_folder(a: &App, f: SmartFolder) -> AppResult<SmartFolder> {
    let store = a.store()?;
    let mut v = normalize_smart_folder(SmartFolderValue {
        name: f.name,
        unread: f.unread,
        flag: f.flag,
        tags: f.tags,
        attachment: f.attachment,
        from: f.from,
        scope: f.scope,
        ..SmartFolderValue::default()
    });
    if v.name.is_empty() {
        return Err(AppError::new(2252, "smart folder name is empty"));
    }
    let sign_ins = a.look_sign_ins();
    let mut id = f.id.trim().to_owned();
    if id.is_empty() {
        id = new_smart_folder_id()?;
        v.created = now_millis();
    } else {
        let cur = match store.string_setting(&format!("{SMART_FOLDER_PREFIX}{id}")) {
            Ok(cur) => cur,
            Err(StoreError::NotFound) => String::new(),
            Err(err) => return Err(err.into()),
        };
        let mut old = decode_smart_folder(&cur);
        if old.name.is_empty() {
            // 别的设备刚删掉了它: 照样保存, 当作重新建一个。
            old.created = now_millis();
        }
        v.created = old.created;
        v.position = old.position;
        // 本机没有的登录的账号原样留着。
        v.accounts.extend(
            old.accounts
                .into_iter()
                .filter(|k| local_smart_account(k, &sign_ins).is_none()),
        );
    }
    for acc in &f.accounts {
        if acc.starts_with(SIGN_IN_LOOK_PREFIX) {
            continue;
        }
        v.accounts.push(a.account_look_sync_key(acc)?);
    }
    let v = normalize_smart_folder(v);
    put_smart_folder(a, &id, &encode_smart_folder(&v))?;
    Ok(v.local(&id, &sign_ins))
}

/// 按 ids 的先后重排筛选文件夹 (设置里拖动); 不在 ids 里的排在后面, 按新建时间。
/// 每条定义各记自己的位置, 与名字、条件一起逐条同步。
fn set_smart_folder_order(a: &App, ids: &[String]) -> AppResult<()> {
    let store = a.store()?;
    let mut pos: HashMap<&str, i64> = HashMap::new();
    for id in ids {
        let next = i64::try_from(pos.len()).unwrap_or(i64::MAX - 1) + 1;
        pos.entry(id.as_str()).or_insert(next);
    }
    let rows = store.timed_settings_with_prefix(SMART_FOLDER_PREFIX)?;
    let mut changed = false;
    for (id, row) in &rows {
        let mut v = decode_smart_folder(&row.value);
        let want = pos.get(id.as_str()).copied().unwrap_or(0);
        if v.name.is_empty() || v.position == want {
            continue;
        }
        v.position = want;
        store.set_string_setting(
            &format!("{SMART_FOLDER_PREFIX}{id}"),
            &encode_smart_folder(&v),
        )?;
        changed = true;
    }
    if changed {
        a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
        a.hooks.drive_file_changed(DriveFile::SmartFolders);
    }
    Ok(())
}

/// 新筛选文件夹的 id: 随机的 16 位十六进制, 两台设备各自新建的不会撞上。
fn new_smart_folder_id() -> AppResult<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|err| {
        tracing::error!(%err, "generate smart folder id");
        AppError::new(2041, "generate id")
    })?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// 删除一个筛选文件夹 (只是定义, 邮件不受影响); 留墓碑, 删除才能传到别的设备。
fn delete_smart_folder(a: &App, id: &str) -> AppResult<()> {
    a.store()?;
    put_smart_folder(a, id.trim(), "")
}

fn unknown_smart_folder(id: &str) -> AppError {
    tracing::debug!(id, "unknown smart folder");
    AppError::new(2253, "unknown smart folder")
}

fn put_smart_folder(a: &App, id: &str, value: &str) -> AppResult<()> {
    if id.is_empty() || id.contains([':', '/']) {
        return Err(unknown_smart_folder(id));
    }
    if a.put_synced_setting(&format!("{SMART_FOLDER_PREFIX}{id}"), value)? {
        a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
        a.hooks.drive_file_changed(DriveFile::SmartFolders);
    }
    Ok(())
}

impl App {
    /// 读一个筛选文件夹的定义 (本机账号 id)。
    pub(super) fn smart_folder_by_id(&self, id: &str) -> AppResult<SmartFolder> {
        let cur = match self
            .store()?
            .string_setting(&format!("{SMART_FOLDER_PREFIX}{id}"))
        {
            Ok(cur) => cur,
            Err(StoreError::NotFound) => String::new(),
            Err(err) => return Err(err.into()),
        };
        let v = decode_smart_folder(&cur);
        if v.name.is_empty() {
            return Err(unknown_smart_folder(id));
        }
        Ok(v.local(id, &self.look_sign_ins()))
    }

    /// 算筛选文件夹用的账号与文件夹快照: 一次数多个筛选文件夹时只读一遍。
    pub(super) fn load_smart_mailboxes(&self) -> AppResult<SmartMailboxes> {
        let store = self.store()?;
        let accounts: Vec<String> = store
            .accounts()?
            .into_iter()
            .map(|a| a.account.id)
            .collect();
        let mut boxes = HashMap::new();
        for acc in &accounts {
            boxes.insert(acc.clone(), store.mailboxes(acc)?);
        }
        Ok(SmartMailboxes {
            accounts,
            excluded: self.account_list_setting(SETTING_UNIFIED_EXCLUDED),
            unread: self.unread_folders(),
            boxes,
        })
    }

    /// 分页列出筛选文件夹 (`only` 不为空时其中一个账号) 里的邮件, 按收件时间倒序。
    pub(super) fn list_smart_folder(
        &self,
        id: &str,
        only: &str,
        limit: usize,
        offset: usize,
    ) -> AppResult<Vec<EmailSummary>> {
        let f = self.smart_folder_by_id(id)?;
        let snap = self.load_smart_mailboxes()?;
        let (boxes, filter) = smart_folder_query(&snap, &f, only);
        Ok(self
            .store()?
            .filtered_emails(&boxes, &filter, limit, offset)?)
    }
}

/// 账号与文件夹的快照。
pub(super) struct SmartMailboxes {
    accounts: Vec<String>,
    excluded: Vec<String>,
    /// 「未读」看的文件夹, 默认范围的筛选文件夹跟着它。
    unread: UnreadFolders,
    boxes: HashMap<String, Vec<Mailbox>>,
}

/// 筛选文件夹要找的文件夹与条件; `only` 不为空时只看这一个本机账号。
/// 选了账号却一个都不在本机 (别的设备上的登录) 时没有文件夹, 列表为空, 而不是退回所有账号。
pub(super) fn smart_folder_query(
    snap: &SmartMailboxes,
    f: &SmartFolder,
    only: &str,
) -> (Vec<MailboxRef>, EmailFilter) {
    let filter = EmailFilter {
        unread: f.unread,
        flag: f.flag.clone(),
        keywords: f.tags.clone(),
        attachment: f.attachment,
        from: f.from.clone(),
        ..EmailFilter::default()
    };
    let picked = !f.accounts.is_empty() || f.accounts_elsewhere > 0;
    let mut out = Vec::new();
    for acc in &snap.accounts {
        let skip = (!only.is_empty() && acc != only)
            || (picked && !f.accounts.contains(acc))
            || (!picked && snap.excluded.contains(acc));
        if skip {
            continue;
        }
        for b in snap.boxes.get(acc).into_iter().flatten() {
            let matched = match f.scope.as_str() {
                SCOPE_INBOX => b.kind == KIND_INBOX,
                SCOPE_ALL => b.kind != KIND_JUNK && b.kind != KIND_TRASH,
                _ => snap.unread.has(acc, b),
            };
            if matched {
                out.push(MailboxRef {
                    account_id: acc.clone(),
                    mailbox_id: b.id.clone(),
                });
            }
        }
    }
    (out, filter)
}

/// 每个筛选文件夹里的邮件数与未读数, 键是 id。
fn smart_folder_counts(a: &App) -> AppResult<BTreeMap<String, SmartFolderCount>> {
    let store = a.store()?;
    let rows = store.timed_settings_with_prefix(SMART_FOLDER_PREFIX)?;
    let mut out = BTreeMap::new();
    let folders = smart_folder_list(&rows, &a.look_sign_ins());
    if folders.is_empty() {
        return Ok(out);
    }
    let snap = a.load_smart_mailboxes()?;
    for f in folders {
        let (boxes, filter) = smart_folder_query(&snap, &f, "");
        let by_account = store.count_filtered_emails(&boxes, &filter)?;
        let mut c = SmartFolderCount::default();
        for n in by_account.values() {
            c.total += n.total;
            c.unread += n.unread;
        }
        c.accounts = by_account.into_iter().collect();
        out.insert(f.id, c);
    }
    Ok(out)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::app::{testing::TestApp, unified::tests::list_keys};

    /// 两个登录: 主登录的个人账号 c 与 s2 的 s2~g, 各有收件箱、归档、已发送、垃圾邮件。
    pub(crate) fn smart_folder_test_app() -> TestApp {
        let t = TestApp::with_sign_ins(&[("s2", "https://gw.example/jmap", "gw")]);
        t.accounts(&[("c", true, false), ("s2~g", true, false)]);
        let boxes = [
            ("in", "Inbox", "inbox"),
            ("arch", "Archive", "archive"),
            ("sent", "Sent", "sent"),
            ("junk", "Junk", "junk"),
        ];
        t.mailboxes("c", &boxes);
        t.mailboxes("s2~g", &boxes);
        t.emails(
            "c",
            &[
                ("1", &["in"], 9, &["$flagged"]),
                ("2", &["arch"], 8, &["$seen", "$flagged"]),
                ("3", &["sent"], 7, &["$seen", "$flagged"]),
                ("4", &["junk"], 6, &["$flagged"]),
                ("5", &["in"], 5, &[]),
            ],
        );
        t.emails(
            "s2~g",
            &[("1", &["in"], 4, &["$seen", "$flagged", "projekt"])],
        );
        t
    }

    pub(crate) fn save(
        t: &TestApp,
        name: &str,
        edit: impl FnOnce(&mut SmartFolder),
    ) -> SmartFolder {
        let mut f = SmartFolder {
            name: name.to_owned(),
            ..SmartFolder::default()
        };
        edit(&mut f);
        save_smart_folder(&t.app, f).unwrap()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn normalize_smart_folder_cases() {
        let got = normalize_smart_folder(SmartFolderValue {
            name: "  Ke   zpracování ".into(),
            flag: "weird".into(),
            scope: "everything".into(),
            from: "  boss ".into(),
            tags: strings(&["Projekt", "projekt", "", "$seen", "faktury", "a b"]),
            accounts: strings(&["b", "a", "b", ""]),
            ..SmartFolderValue::default()
        });
        let want = SmartFolderValue {
            name: "Ke zpracování".into(),
            from: "boss".into(),
            tags: strings(&["faktury", "projekt"]),
            accounts: strings(&["a", "b"]),
            ..SmartFolderValue::default()
        };
        assert_eq!(got, want);
        assert_eq!(
            encode_smart_folder(&SmartFolderValue {
                unread: true,
                ..SmartFolderValue::default()
            }),
            "",
            "a folder without a name is a tombstone"
        );
    }

    /// 新建、列出、按范围与账号筛选、计数、改名保留新建时间与别的设备上的账号、删除留墓碑。
    #[tokio::test]
    async fn smart_folders() {
        let t = smart_folder_test_app();
        let mut todo = save(&t, "Ke zpracování", |f| f.flag = "flagged".into());
        assert!(!todo.id.is_empty() && todo.accounts.is_empty(), "{todo:?}");
        let empty = save_smart_folder(
            &t.app,
            SmartFolder {
                name: "  ".into(),
                ..SmartFolder::default()
            },
        );
        assert_eq!(empty.unwrap_err().code, 2252);

        let view = |id: &str| format!("{SMART_VIEW_PREFIX}{id}");
        // 默认范围同「未读」: 不含已发送与垃圾邮件。
        assert_eq!(list_keys(&t, &view(&todo.id)).await, "c/1 c/2 s2~g/1");

        todo.scope = SCOPE_ALL.into();
        todo.accounts = strings(&["c"]);
        let todo = save_smart_folder(&t.app, todo).unwrap();
        assert_eq!(list_keys(&t, &view(&todo.id)).await, "c/1 c/2 c/3");

        // 按账号展开的行: 只看一个账号。
        assert_eq!(list_keys(&t, &format!("{}@s2~g", view(&todo.id))).await, "");
        assert_eq!(
            list_keys(&t, &format!("{}@c", view(&todo.id))).await,
            "c/1 c/2 c/3"
        );
        assert_eq!(list_keys(&t, "unread@c").await, "c/1 c/5");
        assert_eq!(list_keys(&t, "unread").await, "c/1 c/5");

        let inbox = save(&t, "Projekt", |f| {
            f.tags = strings(&["Projekt"]);
            f.scope = SCOPE_INBOX.into();
        });
        assert_eq!(list_keys(&t, &view(&inbox.id)).await, "s2~g/1");

        let folders = get_smart_folders(&t.app).unwrap();
        assert_eq!(
            folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            [todo.id.as_str(), inbox.id.as_str()]
        );
        let counts = smart_folder_counts(&t.app).unwrap();
        let count = |total, unread, acc: &str| SmartFolderCount {
            total,
            unread,
            accounts: BTreeMap::from([(acc.to_owned(), FilteredCount { total, unread })]),
        };
        assert_eq!(
            counts,
            BTreeMap::from([
                (todo.id.clone(), count(3, 1, "c")),
                (inbox.id.clone(), count(1, 0, "s2~g"))
            ])
        );

        // 别的设备上选了一个这台设备没有的登录里的账号: 本机看不到它, 但改名不丢。
        let key = format!("{SMART_FOLDER_PREFIX}{}", todo.id);
        let mut v = decode_smart_folder(&t.store().string_setting(&key).unwrap());
        let created = v.created;
        v.accounts.push("https://elsewhere.example/jmap#z".into());
        t.store()
            .set_string_setting(&key, &encode_smart_folder(&v))
            .unwrap();
        let mut renamed = todo.clone();
        renamed.name = "K vyřízení".into();
        let saved = save_smart_folder(&t.app, renamed).unwrap();
        assert_eq!(
            (saved.accounts_elsewhere, saved.accounts.clone()),
            (1, strings(&["c"]))
        );
        let v = decode_smart_folder(&t.store().string_setting(&key).unwrap());
        assert_eq!(v.created, created);
        assert_eq!(
            v.accounts,
            strings(&[
                "https://elsewhere.example/jmap#z",
                "https://mail.example/jmap#c"
            ])
        );

        // 只选了别的设备上的账号: 列表为空, 不退回全部账号。
        let mut only_elsewhere = saved.clone();
        only_elsewhere.accounts.clear();
        save_smart_folder(&t.app, only_elsewhere).unwrap();
        assert_eq!(list_keys(&t, &view(&saved.id)).await, "");

        delete_smart_folder(&t.app, &inbox.id).unwrap();
        assert_eq!(
            t.store()
                .string_setting(&format!("{SMART_FOLDER_PREFIX}{}", inbox.id))
                .unwrap(),
            ""
        );
        let err = t
            .app
            .call(
                "ListUnified",
                vec![view(&inbox.id).into(), 50.into(), 0.into()],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2253);
        assert_eq!(get_smart_folders(&t.app).unwrap().len(), 1);
        assert!(
            delete_smart_folder(&t.app, "a/b").is_err(),
            "ids with a slash are rejected"
        );
    }

    #[test]
    fn set_smart_folder_order_cases() {
        let t = smart_folder_test_app();
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            ids.push(save(&t, name, |f| f.unread = true).id);
            std::thread::sleep(std::time::Duration::from_millis(2)); // 新建时间按毫秒记
        }
        let names = || {
            get_smart_folders(&t.app)
                .unwrap()
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>()
                .join(" ")
        };
        // 没排过: 按新建时间。
        assert_eq!(names(), "A B C");
        // 只排了 C、A: B 没排过, 接在后面。
        set_smart_folder_order(&t.app, &[ids[2].clone(), ids[0].clone()]).unwrap();
        assert_eq!(names(), "C A B");
        // 改条件不改位置。
        let mut edited = get_smart_folders(&t.app).unwrap().remove(0);
        edited.attachment = true;
        save_smart_folder(&t.app, edited).unwrap();
        assert_eq!(names(), "C A B");
    }
}
