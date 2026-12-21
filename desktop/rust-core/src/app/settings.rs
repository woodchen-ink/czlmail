//! 应用设置 (Go `api_trust.go` 的 `GetSettings` / `SaveSettings`) 与界面语言 (`api_locale.go`)。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{App, LocalMethod, args::reply, unread_folders};
use crate::{
    AppResult,
    gojson::null_default,
    gostrings,
    pim::NameStyle,
    store::{SETTING_SENDER_AVATARS, SETTING_TRUST_ADDRESS_BOOK, StoreError, set_bool_setting},
};

/// 应用设置 (AppSettings) 保存了, 无负载; 侧栏据此重读静音账号。
pub(super) const EVENT_SETTINGS_CHANGED: &str = "settings:changed";
/// 会话里的账号增减或改名、账号先后变了, 无负载; 界面据此重读账号列表。
pub(super) const EVENT_ACCOUNTS_CHANGED: &str = "session:accounts-changed";

/// 记住界面最后一次告知的语言。界面每次启动都会再告知, 但在那之前后端可能已经发出通知
/// (登录失效、提醒) 或画好托盘菜单, 没有它这些文字就是源语言 (中文)。
const SETTING_UI_LOCALE: &str = "uiLocale";
/// 「全部账号」里新写的信默认用的账号。
const SETTING_DEFAULT_COMPOSE: &str = "defaultComposeAccount";
/// 不并入统一视图的账号 id 列表 (JSON 数组)。
pub(super) const SETTING_UNIFIED_EXCLUDED: &str = "unifiedExcludedAccounts";
/// 关闭了新邮件通知的账号 id 列表 (JSON 数组)。
pub(super) const SETTING_MUTED_ACCOUNTS: &str = "mutedMailAccounts";
const SETTING_DEFAULT_IDENTITIES: &str = "defaultIdentities";
const SETTING_MARK_READ: &str = "markRead";
/// 发件地址(小写) → SmimeChoice 的 JSON。
const SETTING_SMIME: &str = "smimeSigning";
/// 联系人姓名的显示先后: given (名 姓, 默认) / surname (姓 名)。
const SETTING_CONTACT_NAME_ORDER: &str = "contactNameOrder";
/// 联系人列表的排序: given (按名, 默认) / surname (按姓)。
const SETTING_CONTACT_SORT_ORDER: &str = "contactSortOrder";
/// 本机缓存里联系人的显示名与排序键是按什么算的: `<规则版本>:<显示先后>:<排序>`, 如 `1:given:surname`。
/// 与当前设置对不上 (含没记过) 时重算, 见 `App::apply_contact_name_style`。只描述本机缓存, 不同步。
const SETTING_CONTACT_NAMES_AS: &str = "contactNamesAs";
/// 显示名 / 排序键算法的版本; 改了算法 (`pim/contact_name.rs`) 就加一, 已有的缓存在下次启动时重算。
const CONTACT_NAME_RULES: u32 = 1;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetSettings" => |a, _| reply(get_settings(a)?),
        "SaveSettings" => |a, args| {
            save_settings(a, args.get(0)?)?;
            Ok(Value::Null)
        },
        "SetUILocale" => |a, args| {
            set_ui_locale(a, &args.get::<String>(0)?);
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 一个发件地址的 S/MIME 签名证书与是否默认签名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SmimeChoice {
    /// 系统证书存储里证书的指纹 (SHA-1, 十六进制)。
    #[serde(default, deserialize_with = "null_default")]
    thumbprint: String,
    /// 为真时写信默认勾选「签名」。
    #[serde(default, deserialize_with = "null_default")]
    auto: bool,
}

/// 界面可调的偏好, 存本地缓存库。
///
/// 列表与映射用 `Option`: Go 里 nil 的切片与映射写成 `null`, 读进来的 `null` 也要能分辨
/// (旧前端不认识的字段发来的是 nil, 不能覆盖已有设置)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct AppSettings {
    /// 为真时, 通讯录里的发件人自动放行远程内容。
    #[serde(deserialize_with = "null_default")]
    trust_address_book_senders: bool,
    /// 为真时显示发件人头像。
    #[serde(deserialize_with = "null_default")]
    sender_avatars: bool,
    /// 新邮件通知与日程提醒。
    #[serde(deserialize_with = "null_default")]
    notify_mail: bool,
    #[serde(deserialize_with = "null_default")]
    notify_events: bool,
    /// 任务到期提醒。
    #[serde(deserialize_with = "null_default")]
    notify_tasks: bool,
    /// 为真时 $flagged 显示为待办旗标 (同 Outlook: 旗标 → 点一下完成 → 清除), 否则显示为星标。
    #[serde(deserialize_with = "null_default")]
    task_flags: bool,
    /// 打开邮件后标记已读的时机: immediate / delay / never。
    #[serde(deserialize_with = "null_default")]
    mark_read: String,
    /// 为真时阅读栏识别正文里的会议, 在正文上方给出加入日历的卡片。
    #[serde(deserialize_with = "null_default")]
    meeting_suggestions: bool,
    /// 为真时邮件列表把同一会话合并为一行 (默认); 为假时逐封显示, 同 Outlook 关掉「按对话显示」。
    /// 单个文件夹可以在列表上方另行切换 (只存在界面里)。
    #[serde(deserialize_with = "null_default")]
    conversation_view: bool,
    /// 为真时邮件列表按日期分组 (今天、昨天、上周……), 组可以收起, 同 Outlook; 默认关闭。
    #[serde(deserialize_with = "null_default")]
    list_date_groups: bool,
    /// 为真时在签名前插入 RFC 3676 的 "-- " 分隔行。
    #[serde(deserialize_with = "null_default")]
    signature_separator: bool,
    /// 写信时默认请求已读回执。
    #[serde(deserialize_with = "null_default")]
    read_receipt_default: bool,
    /// 发送前的检查。
    #[serde(deserialize_with = "null_default")]
    warn_empty_subject: bool,
    #[serde(deserialize_with = "null_default")]
    warn_missing_attachment: bool,
    /// 账号 id → 默认发件身份 id。
    default_identities: Option<BTreeMap<String, String>>,
    /// 「全部账号」里新写的信默认用的个人账号 (本机账号 id); 空为主登录的个人账号。
    /// 只存本机 (本机账号 id 各设备不同), 账号不在了时界面退回主登录。
    #[serde(deserialize_with = "null_default")]
    default_compose_account: String,
    /// 关闭了新邮件通知的账号 (多为共享邮箱)。
    muted_mail_accounts: Option<Vec<String>>,
    /// 不并入侧栏「全部账号」的账号 (如出站归档这类只偶尔查看的共享邮箱)。
    unified_excluded_accounts: Option<Vec<String>>,
    /// 发件地址(小写) → S/MIME 签名证书与是否默认签名。
    smime_signing: Option<BTreeMap<String, SmimeChoice>>,
    /// 联系人姓名的显示先后: given (名 姓) / surname (姓 名)。旧前端不认识, 发来 nil 时不改。
    contact_name_order: Option<String>,
    /// 联系人列表按名 (given) 还是按姓 (surname) 排序。
    contact_sort_order: Option<String>,
}

/// 布尔设置的键与默认值。
struct BoolSetting {
    key: &'static str,
    default: bool,
    field: fn(&mut AppSettings) -> &mut bool,
}

const BOOL_SETTINGS: [BoolSetting; 13] = [
    BoolSetting {
        key: SETTING_TRUST_ADDRESS_BOOK,
        default: true,
        field: |s| &mut s.trust_address_book_senders,
    },
    BoolSetting {
        key: SETTING_SENDER_AVATARS,
        default: true,
        field: |s| &mut s.sender_avatars,
    },
    BoolSetting {
        key: "notifyMail",
        default: true,
        field: |s| &mut s.notify_mail,
    },
    BoolSetting {
        key: "notifyEvents",
        default: true,
        field: |s| &mut s.notify_events,
    },
    BoolSetting {
        key: "notifyTasks",
        default: true,
        field: |s| &mut s.notify_tasks,
    },
    BoolSetting {
        key: "taskFlags",
        default: false,
        field: |s| &mut s.task_flags,
    },
    BoolSetting {
        key: "signatureSeparator",
        default: true,
        field: |s| &mut s.signature_separator,
    },
    BoolSetting {
        key: "readReceiptDefault",
        default: false,
        field: |s| &mut s.read_receipt_default,
    },
    BoolSetting {
        key: "warnEmptySubject",
        default: true,
        field: |s| &mut s.warn_empty_subject,
    },
    BoolSetting {
        key: "warnMissingAttachment",
        default: true,
        field: |s| &mut s.warn_missing_attachment,
    },
    BoolSetting {
        key: "meetingSuggestions",
        default: true,
        field: |s| &mut s.meeting_suggestions,
    },
    BoolSetting {
        key: "conversationView",
        default: true,
        field: |s| &mut s.conversation_view,
    },
    BoolSetting {
        key: "listDateGroups",
        default: false,
        field: |s| &mut s.list_date_groups,
    },
];

/// 按 Go `json.Unmarshal(raw, &v)` 读一个设置: 读不出时保持 `fallback` (Go 里解码失败不改原值),
/// `null` 读成 `None`。
fn decode_setting<T: serde::de::DeserializeOwned>(raw: &str, fallback: Option<T>) -> Option<T> {
    match serde_json::from_str::<Option<T>>(raw) {
        Ok(v) => v,
        Err(_) => fallback,
    }
}

fn get_settings(a: &App) -> AppResult<AppSettings> {
    let store = a.store()?;
    let mut s = AppSettings::default();
    for b in &BOOL_SETTINGS {
        *(b.field)(&mut s) = store.bool_setting(b.key, b.default)?;
    }
    s.mark_read = match store.string_setting(SETTING_MARK_READ) {
        Ok(v) if !v.is_empty() => v,
        _ => "immediate".to_owned(),
    };
    s.default_identities = Some(BTreeMap::new());
    if let Ok(v) = store.string_setting(SETTING_DEFAULT_IDENTITIES) {
        s.default_identities = decode_setting(&v, s.default_identities);
    }
    s.default_compose_account = store
        .string_setting(SETTING_DEFAULT_COMPOSE)
        .unwrap_or_default();
    s.muted_mail_accounts = a.account_list_setting_raw(SETTING_MUTED_ACCOUNTS);
    s.unified_excluded_accounts = a.account_list_setting_raw(SETTING_UNIFIED_EXCLUDED);
    let raw = store.string_setting(SETTING_SMIME).unwrap_or_default();
    s.smime_signing = smime_settings(&raw);
    let style = contact_name_style(&store);
    s.contact_name_order = Some(name_order(style.surname_first));
    s.contact_sort_order = Some(name_order(style.sort_by_surname));
    Ok(s)
}

fn name_order(surname: bool) -> String {
    if surname { "surname" } else { "given" }.to_owned()
}

/// 缓存里的显示名按 `style` 算过时 [`SETTING_CONTACT_NAMES_AS`] 该有的值。
fn contact_names_marker(style: NameStyle) -> String {
    format!(
        "{CONTACT_NAME_RULES}:{}:{}",
        name_order(style.surname_first),
        name_order(style.sort_by_surname)
    )
}

/// 存着的联系人姓名先后; 没存过或读不出时名在前、按名排序。
fn contact_name_style(store: &crate::store::Store) -> NameStyle {
    let surname = |key| store.string_setting(key).is_ok_and(|v| v == "surname");
    NameStyle {
        surname_first: surname(SETTING_CONTACT_NAME_ORDER),
        sort_by_surname: surname(SETTING_CONTACT_SORT_ORDER),
    }
}

fn smime_settings(raw: &str) -> Option<BTreeMap<String, SmimeChoice>> {
    let out = Some(BTreeMap::new());
    if raw.is_empty() {
        return out;
    }
    decode_setting(raw, out)
}

/// 把地址统一成小写, 去掉没选证书的项。
fn normalize_smime(input: BTreeMap<String, SmimeChoice>) -> BTreeMap<String, SmimeChoice> {
    let mut out = BTreeMap::new();
    for (addr, mut c) in input {
        let addr = gostrings::to_lower(addr.trim());
        c.thumbprint = gostrings::to_upper(&c.thumbprint.replace(' ', ""));
        if !addr.is_empty() && !c.thumbprint.is_empty() {
            out.insert(addr, c);
        }
    }
    out
}

fn save_settings(a: &App, mut s: AppSettings) -> AppResult<()> {
    let store = a.store()?;
    store.write(|tx| {
        for b in &BOOL_SETTINGS {
            set_bool_setting(tx, b.key, *(b.field)(&mut s))?;
        }
        Ok(())
    })?;
    if !matches!(s.mark_read.as_str(), "immediate" | "delay" | "never") {
        s.mark_read = "immediate".to_owned();
    }
    store.set_string_setting(SETTING_MARK_READ, &s.mark_read)?;
    let ids = crate::gojson::to_string(&s.default_identities).unwrap_or_default();
    store.set_string_setting(SETTING_DEFAULT_IDENTITIES, &ids)?;
    store.set_string_setting(SETTING_DEFAULT_COMPOSE, &s.default_compose_account)?;
    // 旧前端不认识这个字段, 发来的是 nil: 不覆盖已有设置。
    if let Some(smime) = s.smime_signing {
        let raw = crate::gojson::to_string(&normalize_smime(smime)).unwrap_or_default();
        store.set_string_setting(SETTING_SMIME, &raw)?;
    }
    for (key, order) in [
        (SETTING_CONTACT_NAME_ORDER, &s.contact_name_order),
        (SETTING_CONTACT_SORT_ORDER, &s.contact_sort_order),
    ] {
        if let Some(order) = order {
            let order = if order == "surname" {
                "surname"
            } else {
                "given"
            };
            store.set_string_setting(key, order)?;
        }
    }
    for (key, list) in [
        (SETTING_MUTED_ACCOUNTS, s.muted_mail_accounts),
        (SETTING_UNIFIED_EXCLUDED, s.unified_excluded_accounts),
    ] {
        let raw = crate::gojson::to_string(&list.unwrap_or_default()).unwrap_or_default();
        store.set_string_setting(key, &raw)?;
    }
    a.apply_contact_name_style();
    a.refresh_unread_soon();
    a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
    a.settings_saved();
    Ok(())
}

impl App {
    /// 按存着的设置设定联系人姓名的先后 (启动时与改设置后)。本机缓存里的显示名与排序键不是按它算的
    /// (改了设置, 或是升级前的版本写的) 时重算一遍, 并让通讯录界面与系统通讯录跟着更新。
    ///
    /// 算没算过看 [`SETTING_CONTACT_NAMES_AS`], 不看进程里原来的值: 进程每次启动都从默认值开始,
    /// 那样选了 "姓 名" 的每次启动都要重算, 用默认值的升级后又永远不算。
    pub(super) fn apply_contact_name_style(&self) {
        let Ok(store) = self.store() else {
            return;
        };
        let style = contact_name_style(&store);
        style.apply();
        let marker = contact_names_marker(style);
        if store
            .string_setting(SETTING_CONTACT_NAMES_AS)
            .is_ok_and(|v| v == marker)
        {
            return;
        }
        let accounts = match store.recompute_contact_names(crate::syncer::contact_row_from) {
            Ok(accounts) => accounts,
            Err(err) => {
                tracing::warn!(error = %err, "recompute contact names");
                return;
            }
        };
        if let Err(err) = store.set_string_setting(SETTING_CONTACT_NAMES_AS, &marker) {
            tracing::warn!(error = %err, "save contact names marker");
        }
        if accounts.is_empty() {
            return;
        }
        for account_id in accounts {
            self.emit(
                super::sync_events::EVENT_PIM_CHANGED,
                vec![serde_json::json!({"accountId": account_id, "type": "ContactCard"})],
            );
        }
        self.system_sync_soon(Some(super::system_sync::Kind::Contacts));
    }

    /// 读一个「账号 id 列表」类设置, 读不到或格式不对时是空列表。
    pub(super) fn account_list_setting(&self, key: &str) -> Vec<String> {
        self.account_list_setting_raw(key).unwrap_or_default()
    }

    /// 同 [`App::account_list_setting`], 存的是 `null` 时为 `None` (Go 的 nil 切片, 给界面也是 null)。
    fn account_list_setting_raw(&self, key: &str) -> Option<Vec<String>> {
        let out = Some(Vec::new());
        match self.store().ok().and_then(|s| s.string_setting(key).ok()) {
            Some(v) if !v.is_empty() => decode_setting(&v, out),
            _ => out,
        }
    }

    /// 读一个布尔设置, 读失败时按默认值处理。
    pub(super) fn setting_on(&self, key: &str, default: bool) -> bool {
        self.store()
            .ok()
            .and_then(|s| s.bool_setting(key, default).ok())
            .unwrap_or(default)
    }

    /// 某账号 (通常是共享邮箱) 是否关闭了新邮件通知。
    pub(super) fn mail_muted(&self, account_id: &str) -> bool {
        self.account_list_setting(SETTING_MUTED_ACCOUNTS)
            .iter()
            .any(|a| a == account_id)
    }

    /// 把 `owned` 认领的账号从按账号 id 记的设置 (静音、统一视图排除、「未读」的文件夹、默认身份、默认写信账号) 里去掉。
    pub(crate) fn forget_account_settings(&self, owned: &dyn Fn(&str) -> bool) -> AppResult<()> {
        unread_folders::forget_unread_folders(self, owned)?;
        let store = self.store()?;
        for key in [SETTING_MUTED_ACCOUNTS, SETTING_UNIFIED_EXCLUDED] {
            let list = self.account_list_setting(key);
            let kept: Vec<String> = list.iter().filter(|a| !owned(a)).cloned().collect();
            if kept.len() == list.len() {
                continue;
            }
            store.set_string_setting(key, &crate::gojson::to_string(&kept).unwrap_or_default())?;
        }
        if let Ok(v) = store.string_setting(SETTING_DEFAULT_COMPOSE)
            && !v.is_empty()
            && owned(&v)
        {
            store.set_string_setting(SETTING_DEFAULT_COMPOSE, "")?;
        }
        let mut ids: BTreeMap<String, String> =
            match store.string_setting(SETTING_DEFAULT_IDENTITIES) {
                Ok(v) if !v.is_empty() => serde_json::from_str(&v).unwrap_or_default(),
                _ => BTreeMap::new(),
            };
        let before = ids.len();
        ids.retain(|acc, _| !owned(acc));
        if ids.len() != before {
            store.set_string_setting(
                SETTING_DEFAULT_IDENTITIES,
                &crate::gojson::to_string(&ids).unwrap_or_default(),
            )?;
        }
        Ok(())
    }

    /// 缓存库打开后调用: 界面还没告知时先用上次记住的语言 (没有词典的与源语言不用),
    /// 界面告知以后照常以界面为准; 返回是否换了语言。
    /// 启动与页面加载同时进行, 界面可能在库打开前就告知了, 那次没存进去, 之后告知的语言不变也不会再存, 这里补存。
    pub(super) fn restore_ui_locale(&self) -> bool {
        let Ok(store) = self.store() else {
            return false;
        };
        let saved = match store.string_setting(SETTING_UI_LOCALE) {
            Ok(v) => v,
            Err(StoreError::NotFound) => String::new(),
            Err(err) => {
                tracing::warn!(error = %err, "read ui locale");
                return false;
            }
        };
        let (reported, restored) = {
            let mut st = self.write_state();
            let reported = st.ui_locale.clone();
            let restored =
                reported.is_empty() && saved != super::SOURCE_LOCALE && self.locales.has(&saved);
            if restored {
                st.ui_locale = saved.clone();
            }
            (reported, restored)
        };
        if !reported.is_empty() && reported != saved {
            self.remember_ui_locale();
        }
        restored
    }

    /// 记下界面当前语言, 下次启动时由 restore_ui_locale 读回。缓存库还没打开时什么都不做, 由 restore_ui_locale 补存。
    /// 在锁内重新取语言: 启动补存与界面告知同时发生时以最后一次为准。
    fn remember_ui_locale(&self) {
        let Ok(store) = self.store() else {
            return;
        };
        let _guard = self
            .locale_save
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(err) = store.set_string_setting(SETTING_UI_LOCALE, &self.current_locale()) {
            tracing::warn!(error = %err, "remember ui locale");
        }
    }
}

/// 界面在启动与切换语言时告知当前语言; 没有词典的语言按源语言 (中文) 处理。
/// 语言变了时记下来, 并让宿主刷新托盘文字、重新登记提醒。
fn set_ui_locale(a: &App, locale: &str) {
    let locale = if a.locales.has(locale) {
        locale
    } else {
        super::SOURCE_LOCALE
    };
    let changed = {
        let mut st = a.write_state();
        let changed = locale != st.locale();
        st.ui_locale = locale.to_owned();
        changed
    };
    if changed {
        a.remember_ui_locale();
    }
    // 每次都交给宿主: 原生壳刚装好时还没存过, 只在变化时发会漏掉第一次。
    a.ui_locale_told(locale, changed);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::app::{LocaleCatalog, testing::TestApp};

    /// 升级前的版本写的缓存 (显示名直接取全名, 没有 contactNamesAs 标记) 按现在的规则重算一次;
    /// 标记对得上时不再动。
    #[tokio::test]
    async fn stale_contact_names_are_recomputed_once() {
        let t = TestApp::new();
        let store = t.app.store().unwrap();
        t.app.apply_contact_name_style();
        let marker = store.string_setting(SETTING_CONTACT_NAMES_AS).unwrap();
        assert_eq!(marker, "1:given:given");

        let raw = r#"{"id":"c1","name":{"full":"Nováková Jana","components":[
            {"kind":"given","value":"Jana"},{"kind":"surname","value":"Nováková"}]}}"#;
        let mut row = crate::syncer::contact_row_from(raw).unwrap();
        row.display_name = "Nováková Jana".to_owned();
        row.sort_name = "nováková jana".to_owned();
        store
            .write(|tx| crate::store::upsert_contacts(tx, "a", &[row]))
            .unwrap();
        let names = || {
            let c = store.contacts("a", "", "", 10).unwrap().remove(0);
            (c.display_name, c.sort_name)
        };

        t.app.apply_contact_name_style();
        assert_eq!(names().0, "Nováková Jana");

        store
            .set_string_setting(SETTING_CONTACT_NAMES_AS, "")
            .unwrap();
        t.app.apply_contact_name_style();
        assert_eq!(
            names(),
            ("Jana Nováková".to_owned(), "jana nováková".to_owned())
        );
        assert_eq!(
            store.string_setting(SETTING_CONTACT_NAMES_AS).unwrap(),
            marker
        );
        assert_eq!(store.contacts("", "", "jana nov", 10).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn settings_defaults_and_round_trip() {
        let t = TestApp::new();
        let got = t.app.call("GetSettings", vec![]).await.unwrap();
        assert_eq!(
            got,
            json!({
                "trustAddressBookSenders": true, "senderAvatars": true, "notifyMail": true,
                "notifyEvents": true, "notifyTasks": true, "taskFlags": false, "markRead": "immediate",
                "meetingSuggestions": true, "conversationView": true, "listDateGroups": false, "signatureSeparator": true, "readReceiptDefault": false,
                "warnEmptySubject": true, "warnMissingAttachment": true, "defaultIdentities": {},
                "defaultComposeAccount": "", "mutedMailAccounts": [], "unifiedExcludedAccounts": [],
                "smimeSigning": {}, "contactNameOrder": "given", "contactSortOrder": "given",
            })
        );

        let mut changed = got.clone();
        changed["taskFlags"] = json!(true);
        changed["markRead"] = json!("sometimes");
        changed["defaultIdentities"] = json!({"c": "id1"});
        changed["mutedMailAccounts"] = json!(["shared"]);
        changed["unifiedExcludedAccounts"] = json!(null);
        changed["smimeSigning"] = json!({" Me@Example.COM ": {"thumbprint": "ab cd", "auto": true}, "x@y": {"thumbprint": ""}});
        t.app.call("SaveSettings", vec![changed]).await.unwrap();
        assert!(
            t.events
                .names()
                .contains(&EVENT_SETTINGS_CHANGED.to_owned())
        );
        let got = t.app.call("GetSettings", vec![]).await.unwrap();
        assert_eq!(got["taskFlags"], json!(true));
        assert_eq!(got["markRead"], json!("immediate"));
        assert_eq!(got["defaultIdentities"], json!({"c": "id1"}));
        assert_eq!(got["mutedMailAccounts"], json!(["shared"]));
        assert_eq!(got["unifiedExcludedAccounts"], json!([]));
        assert_eq!(
            got["smimeSigning"],
            json!({"me@example.com": {"thumbprint": "ABCD", "auto": true}})
        );
        assert!(t.app.mail_muted("shared"));

        // 旧前端没有 smimeSigning: 已有设置不被覆盖。
        let mut old = got.clone();
        old.as_object_mut().unwrap().remove("smimeSigning");
        t.app.call("SaveSettings", vec![old]).await.unwrap();
        let got = t.app.call("GetSettings", vec![]).await.unwrap();
        assert_eq!(
            got["smimeSigning"],
            json!({"me@example.com": {"thumbprint": "ABCD", "auto": true}})
        );
    }

    #[test]
    fn forget_account_settings_drops_one_sign_in() {
        let t = TestApp::new();
        let store = t.store();
        store
            .set_string_setting(SETTING_MUTED_ACCOUNTS, r#"["c","s2~a"]"#)
            .unwrap();
        store
            .set_string_setting(SETTING_UNIFIED_EXCLUDED, r#"["c"]"#)
            .unwrap();
        store
            .set_string_setting(SETTING_DEFAULT_COMPOSE, "s2~a")
            .unwrap();
        store
            .set_string_setting(SETTING_DEFAULT_IDENTITIES, r#"{"c":"1","s2~a":"2"}"#)
            .unwrap();
        let owned = |acc: &str| crate::accountid::split(acc).0 == "s2";
        t.app.forget_account_settings(&owned).unwrap();
        assert_eq!(
            store.string_setting(SETTING_MUTED_ACCOUNTS).unwrap(),
            r#"["c"]"#
        );
        assert_eq!(
            store.string_setting(SETTING_UNIFIED_EXCLUDED).unwrap(),
            r#"["c"]"#
        );
        assert_eq!(store.string_setting(SETTING_DEFAULT_COMPOSE).unwrap(), "");
        assert_eq!(
            store.string_setting(SETTING_DEFAULT_IDENTITIES).unwrap(),
            r#"{"c":"1"}"#
        );
    }

    /// 有 en 与 cs 两种词典的目录。
    struct TwoLocales;
    impl LocaleCatalog for TwoLocales {
        fn has(&self, locale: &str) -> bool {
            matches!(locale, "zh-CN" | "en" | "cs")
        }
        fn translate(&self, _: &str, source: &str, _: &[&str]) -> String {
            source.to_owned()
        }
    }

    /// 对应 Go 的 TestRestoreUILocale / TestSetUILocale: 告知的语言记下来, 下次启动先用它; 没有词典的按源语言。
    #[test]
    fn ui_locale_is_remembered_and_restored() {
        let t = TestApp::new();
        let app = crate::App::new(crate::AppOptions {
            data_dir: t.dir.path().to_path_buf(),
            version: "dev".into(),
            events: t.events.clone(),
            keychain: crate::keychain::Keychain::new(crate::app::testing::TEST_KEYCHAIN_SERVICE),
            locales: Arc::new(TwoLocales),
        });
        app.startup();
        set_ui_locale(&app, "cs");
        assert_eq!(app.current_locale(), "cs");
        assert_eq!(
            app.store()
                .unwrap()
                .string_setting(SETTING_UI_LOCALE)
                .unwrap(),
            "cs"
        );
        set_ui_locale(&app, "xx");
        assert_eq!(app.current_locale(), "zh-CN");

        set_ui_locale(&app, "en");
        let again = crate::App::new(crate::AppOptions {
            data_dir: t.dir.path().to_path_buf(),
            version: "dev".into(),
            events: t.events.clone(),
            keychain: crate::keychain::Keychain::new(crate::app::testing::TEST_KEYCHAIN_SERVICE),
            locales: Arc::new(TwoLocales),
        });
        // 界面还没告知: 启动时用上次记住的语言。
        again.startup();
        assert_eq!(again.current_locale(), "en");
    }
}
