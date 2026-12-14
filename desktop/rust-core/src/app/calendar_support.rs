//! 日历、通讯录、网盘的方法共用的小工具: 表单参数的解码、本机时间、写入服务器、按 id 补取、
//! 当前用户的地址与直接拼 JMAP 请求 (Go `api_calendar*.go` / `api.go` / `signins.go` 里的同名辅助函数)。

use std::{collections::BTreeMap, collections::HashSet, sync::Arc, time::Duration};

use jiff::{ZonedDateTime, tz::TimeZone};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::{App, Args};
use crate::{
    AppError, AppResult, gostrings,
    jmap::{Identity, Request, Response},
    pim::{self, datetime::parse_local_in},
    shell::DesktopHost,
    store::Store,
    syncer::Syncer,
};

/// 按 id 补取时增量同步的上限 (Go `resyncPIM` 的 20 秒)。
const RESYNC_TIMEOUT: Duration = Duration::from_secs(20);

/// 写入服务器的对象类型名 (Go 的 `jmapx.*`)。
pub(super) const CALENDAR: &str = "Calendar";
pub(super) const CALENDAR_EVENT: &str = "CalendarEvent";
pub(super) const ADDRESS_BOOK: &str = "AddressBook";
pub(super) const CONTACT_CARD: &str = "ContactCard";
pub(super) const FILE_NODE: &str = "FileNode";

/// 按 Go `encoding/json` 的宽松规则解码界面传来的表单: `null` 与缺的字段都是零值。
/// 做法是先去掉对象里值为 `null` 的键, 再交给带 `#[serde(default)]` 的结构体。
pub(super) fn go_arg<T: DeserializeOwned + Default>(
    args: &Args,
    index: usize,
    method: &str,
) -> AppResult<T> {
    let value: Value = args.get(index)?;
    if value.is_null() {
        return Ok(T::default());
    }
    Args::new(method, vec![strip_nulls(value)]).get(0)
}

/// 去掉对象里值为 `null` 的键 (逐层)。数组里的 `null` 保留。
pub(super) fn strip_nulls(value: Value) -> Value {
    match value {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_nulls).collect()),
        other => other,
    }
}

/// 本机时区 (Go 的 `time.Local`)。
pub(super) fn local() -> TimeZone {
    TimeZone::system()
}

/// 墙上时间写成 LocalDateTime, 先换到本机时区。
pub(super) fn local_text(t: &ZonedDateTime) -> String {
    pim::format_local(&t.with_time_zone(local()))
}

/// 按 Go `time.ParseInLocation("2006-01-02T15:04:05", s, time.Local)` 读表单里的本机时间:
/// 只认这一种写法 (秒后可带小数), 不收只写日期或带时区的。
pub(super) fn parse_form_time(s: &str) -> Option<ZonedDateTime> {
    let bytes = s.as_bytes();
    // 小时可以只写一位 (Go 的 "15"), 所以最短 18 个字符; 日期之后不能再有时区。
    let time_part = s.get(10..)?;
    if bytes.len() < 18
        || bytes.get(10) != Some(&b'T')
        || time_part.contains(['Z', 'z', '+', '-'])
        || s.trim() != s
    {
        return None;
    }
    parse_local_in(s, &local()).ok()
}

/// 本机 IANA 时区名。jiff 在 Windows 上也能给出 IANA 名 (Go 的 `time.Local` 那里叫 "Local",
/// 要按偏移去猜); 取不到时按偏移匹配常见时区, 都对不上时为空 (写成不带时区的浮动时间)。
pub(super) fn local_time_zone() -> String {
    let tz = local();
    if let Some(name) = tz.iana_name()
        && !name.is_empty()
        && name != "Local"
    {
        return name.to_owned();
    }
    let now = jiff::Timestamp::now();
    let offset = tz.to_offset(now);
    [
        "Asia/Shanghai",
        "Asia/Tokyo",
        "Asia/Seoul",
        "Asia/Singapore",
        "Asia/Kolkata",
        "Asia/Dubai",
        "Europe/London",
        "Europe/Paris",
        "Europe/Moscow",
        "America/New_York",
        "America/Chicago",
        "America/Denver",
        "America/Los_Angeles",
        "Australia/Sydney",
        "UTC",
    ]
    .into_iter()
    .find(|name| TimeZone::get(name).is_ok_and(|z| z.to_offset(now) == offset))
    .unwrap_or_default()
    .to_owned()
}

/// 8 字节随机数的十六进制 (参加者的 key)。
pub(super) fn random_id() -> String {
    let mut b = [0u8; 8];
    fill_random(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 随机 UUID (v4), 小写带连字符。
pub(super) fn new_uuid() -> String {
    let mut b = [0u8; 16];
    fill_random(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = |r: &[u8]| r.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..])
    )
}

fn fill_random(buf: &mut [u8]) {
    if getrandom::fill(buf).is_err() {
        // 系统随机源不可用时退回 fastrand: 这里只要求不重复, 不要求不可预测。
        for x in buf.iter_mut() {
            *x = fastrand::u8(..);
        }
    }
}

/// /set 的 create 部分 (创建 id → 对象)。
pub(super) type Creates = Map<String, Value>;
/// /set 的 update 部分 (对象 id → 补丁)。
pub(super) type Updates = BTreeMap<String, Map<String, Value>>;

/// 把 `json!({...})` 写成的对象取出来; 不是对象时为空 (只在本文件的调用里出现对象字面量)。
pub(super) fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// `{"<id>": true}`: calendarIds / addressBookIds 的写法。
pub(super) fn id_set(id: &str) -> Value {
    Value::Object(Map::from_iter([(id.to_owned(), Value::Bool(true))]))
}

/// 去掉值为 `null` 的顶层属性 (新建对象时不发它们, 同 Go 的 `clean`)。
pub(super) fn without_nulls(props: &Map<String, Value>) -> Map<String, Value> {
    props
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

impl App {
    /// 在阻塞线程上读写缓存库: async 方法里不能占着运行时的线程跑 SQLite。
    pub(super) async fn with_store<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> AppResult<T> + Send + 'static,
    ) -> AppResult<T> {
        let store = self.store()?;
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|err| {
                tracing::error!(%err, "local task failed");
                AppError::new(2996, "internal task failed")
            })?
    }

    /// 某账号所属会话的同步器 (Go 的 `syncerFor`): 会话正在恢复时等它连上。
    pub(super) async fn pim_syncer(&self, account_id: &str) -> AppResult<Arc<Syncer>> {
        self.route(account_id).await?.syncer()
    }

    /// 增量同步某账号的一类对象, 供按 id 读取时本机缺失的兜底; 返回是否在时限内做完
    /// (Go 的 `resyncPIM`: 同步本身失败也算做完, 只是读不到)。
    pub(super) async fn resync_pim_type(&self, account_id: &str, type_name: &str) -> bool {
        let Ok(s) = self.pim_syncer(account_id).await else {
            return false;
        };
        tokio::time::timeout(RESYNC_TIMEOUT, s.resync_pim(account_id, type_name))
            .await
            .is_ok()
    }

    /// 某账号可用的发件身份 (Go 的 `ListIdentities`); 没有会话时报错。
    pub(super) async fn pim_identities(&self, account_id: &str) -> AppResult<Vec<Identity>> {
        // 待接: compose.ListIdentities (那边还会做身份缓存), 这里直接问同步器。
        let s = self.pim_syncer(account_id).await?;
        Ok(s.identities(account_id).await?)
    }

    /// 当前用户在该账号下的地址 (小写): 登录名与全部发件身份, 用于认出"我"是组织者还是受邀者。
    pub(super) async fn my_addresses(&self, account_id: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        let user = gostrings::to_lower(&self.username_for(account_id));
        if !user.is_empty() {
            out.insert(user);
        }
        if let Ok(ids) = self.pim_identities(account_id).await {
            out.extend(ids.iter().map(|id| gostrings::to_lower(&id.email)));
        }
        out
    }

    /// 宿主的文件对话框与打开链接 (Go 的 `openFileDialog` / `openURL` 等)。
    /// 待接: shell 把 [`DesktopHost`] 挂到 App 上 (目前内核还拿不到宿主), 没有时按对话框打不开处理。
    pub(super) fn pim_desktop(&self) -> Option<Arc<dyn DesktopHost>> {
        None
    }
}

/// 一次 /set, 成功后同步器立即增量同步该类型并发 `pim:changed`。返回新建对象的服务器 id。
pub(super) async fn set_pim(
    s: &Syncer,
    account_id: &str,
    type_name: &str,
    create: &Creates,
    update: &Updates,
    destroy: &[String],
    extra: &Map<String, Value>,
) -> AppResult<BTreeMap<String, String>> {
    Ok(
        s.set_pim(account_id, type_name, create, update, destroy, extra)
            .await?,
    )
}

/// 在会话上直接发一次请求, 方法错误转成错误 (Go `accountRoute.do`: 2133 请求失败, 2134 方法失败)。
/// 请求里的账号 id 必须是服务器账号 id。
pub(super) async fn jmap_do(s: &Syncer, req: &Request) -> AppResult<Response> {
    let resp = s.client().call(req).await.map_err(|err| {
        tracing::warn!(error = %err, "jmap request");
        AppError::new(2133, "jmap request failed")
    })?;
    s.note_session_state(resp.session_state());
    match resp.first_method_error() {
        Ok(None) => Ok(resp),
        Ok(Some((name, me))) => {
            tracing::warn!(method = name, error = %me, "jmap method failed");
            Err(AppError::new(2134, format!("{name} failed")))
        }
        Err(err) => {
            tracing::warn!(error = %err, "jmap response");
            Err(AppError::new(2133, "jmap request failed"))
        }
    }
}

/// 服务器 parse 的结果可能是一个对象或一个数组, 统一成对象列表; 都不是时为 `None`。
pub(super) fn parsed_objects(raw: &Value) -> Option<Vec<Map<String, Value>>> {
    match raw {
        // Go 解进 []map 时有一个元素不是对象就整体失败。
        Value::Array(items) => items.iter().map(|v| v.as_object().cloned()).collect(),
        Value::Object(m) => Some(vec![m.clone()]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn form_time_is_strict_like_go() {
        assert!(parse_form_time("2031-03-03T10:00:00").is_some());
        assert!(parse_form_time("2031-03-03T1:00:00").is_some());
        assert!(parse_form_time("2031-03-03T10:00:00.5").is_some());
        for bad in [
            "2031-03-03",
            "2031-03-03T10:00:00Z",
            "2031-03-03T10:00:00+08:00",
            " 2031-03-03T10:00:00",
            "x",
        ] {
            assert!(parse_form_time(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn nulls_are_stripped_from_objects() {
        assert_eq!(
            strip_nulls(json!({"a": null, "b": {"c": null, "d": 1}, "e": [null, {"f": null}]})),
            json!({"b": {"d": 1}, "e": [null, {}]})
        );
    }

    #[test]
    fn ids_have_go_shapes() {
        assert_eq!(random_id().len(), 16);
        let u = new_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(u.as_bytes()[14], b'4');
        assert_ne!(new_uuid(), u);
        assert!(!local_time_zone().is_empty() || local().iana_name().is_none());
    }

    #[test]
    fn parsed_objects_accepts_one_or_many() {
        assert_eq!(parsed_objects(&json!({"a": 1})).unwrap().len(), 1);
        assert_eq!(
            parsed_objects(&json!([{"a": 1}, {"b": 2}])).unwrap().len(),
            2
        );
        assert!(parsed_objects(&json!("x")).is_none());
    }
}
