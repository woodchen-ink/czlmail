//! 同邮局用户目录 (Go `api_directory.go`): JMAP Principals (RFC 9670) 列出服务器上的个人与群组,
//! 写信时可以直接搜到同事。
//!
//! 按 会话地址 + 服务器账号 id 记各登录的目录: 每个登录是一个邮局, 换了登录也不能沿用上一个邮局的目录。
//! 锁只保护这张表, 查询在锁外做: 一个登录的服务器连不上时, 别的登录的目录与正在输入的收件人框都不跟着等。

use std::{
    collections::HashSet,
    future::Future,
    sync::{Arc, PoisonError},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::Value;
use tokio::task::JoinSet;

use super::{App, Args, args::reply, mail_server::jmap_do, session::list_accounts};
use crate::{
    AppError, AppResult,
    jmap::{Call, DataType, GetResponse, Request, capability},
    store::Recipient,
    syncer::Syncer,
};

/// 这段时间内复用上次取回的目录; 目录变化很少, 每次按键都请求服务器没有必要。
const DIRECTORY_TTL: Duration = Duration::from_secs(10 * 60);
/// 查询失败后的负缓存: 连不上的服务器不该每敲一个字重试一次。
const DIRECTORY_RETRY: Duration = Duration::from_secs(60);
/// 一次目录查询的上限。
const DIRECTORY_TIMEOUT: Duration = Duration::from_secs(8);
/// 一次搜索最多给出的候选。
const MAX_RESULTS: usize = 8;

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["SearchDirectory"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SearchDirectory" => search_directory(app, args).await,
        _ => return None,
    })
}

/// 一个邮局的目录缓存。
#[derive(Debug, Default)]
pub(crate) struct DirectoryEntry {
    /// 上次查询完成的时刻, 从没查过时为 None。
    at: Option<Instant>,
    list: Vec<Recipient>,
    /// 上一次查询失败 (`list` 是更早一次成功的结果, 可能为空); 失败后 DIRECTORY_RETRY 内不再查。
    failed: bool,
    /// 正有一次查询在路上, 别的调用方直接用 `list`, 不另起一次。
    fetching: bool,
}

/// 在服务器用户目录里按姓名或地址搜索。服务器不支持或请求失败时返回空列表。
async fn search_directory(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let query: String = args.get(0)?;
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(Value::Null);
    }
    let out: Vec<Recipient> = app
        .directory()
        .await
        .into_iter()
        .filter(|r| r.email.to_lowercase().contains(&q) || r.name.to_lowercase().contains(&q))
        .take(MAX_RESULTS)
        .collect();
    // Go 里没有命中时是 nil 切片。
    if out.is_empty() {
        return Ok(Value::Null);
    }
    reply(out)
}

impl App {
    /// 合并各登录的同邮局目录 (每个登录取一个有目录能力的个人账号, 并行), 主登录在前, 同一地址只列一次。
    /// 目录是整台服务器的, 同一登录下有多个个人账号 (czlmail 网关) 时取一个就够。
    async fn directory(self: &Arc<Self>) -> Vec<Recipient> {
        let Ok(accounts) = self.blocking(list_accounts).await else {
            return Vec::new();
        };
        let mut sign_ins = HashSet::new();
        let targets: Vec<String> = accounts
            .into_iter()
            .filter(|a| a.is_personal && a.features.directory && sign_ins.insert(a.sign_in.clone()))
            .map(|a| a.id)
            .collect();
        let mut tasks = JoinSet::new();
        for (i, acc) in targets.into_iter().enumerate() {
            let app = Arc::clone(self);
            tasks.spawn(async move { (i, app.directory_of(&acc).await) });
        }
        let mut lists = Vec::new();
        while let Some(r) = tasks.join_next().await {
            if let Ok(r) = r {
                lists.push(r);
            }
        }
        lists.sort_by_key(|(i, _)| *i);
        let mut seen = HashSet::new();
        lists
            .into_iter()
            .flat_map(|(_, list)| list)
            .filter(|r| seen.insert(r.email.to_lowercase()))
            .collect()
    }

    /// 一个账号所在邮局的目录。
    async fn directory_of(&self, account_id: &str) -> Vec<Recipient> {
        // 不等启动时的会话恢复: 填收件人时不该卡住。
        let Ok(route) = self.route_within(account_id, Duration::ZERO).await else {
            return Vec::new();
        };
        let Ok(s) = route.syncer() else {
            return Vec::new();
        };
        // 服务器没有成员目录 (Principals) 时不查: 否则每敲一个字都发一次注定失败的请求。
        if s.lacks(account_id, capability::PRINCIPALS) {
            return Vec::new();
        }
        let key = format!("{} {}", s.client().session_url(), route.server_id);
        let server_id = route.server_id.clone();
        self.directory_cached(&key, async move {
            match tokio::time::timeout(DIRECTORY_TIMEOUT, load_directory(&s, &server_id)).await {
                Ok(r) => r,
                Err(_) => Err(AppError::new(2133, "jmap request timed out")),
            }
        })
        .await
    }

    /// 缓存新鲜 (或刚失败过、正有查询在路上) 时直接用缓存, 否则在锁外查一次。
    async fn directory_cached(
        &self,
        key: &str,
        fetch: impl Future<Output = AppResult<Vec<Recipient>>>,
    ) -> Vec<Recipient> {
        {
            let mut cache = self
                .mail
                .directory
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let e = cache.entry(key.to_owned()).or_default();
            let fresh = e.at.is_some_and(|at| {
                let age = at.elapsed();
                (!e.failed && age < DIRECTORY_TTL) || (e.failed && age < DIRECTORY_RETRY)
            });
            if fresh || e.fetching {
                return e.list.clone();
            }
            e.fetching = true;
        }
        let result = fetch.await;
        let mut cache = self
            .mail
            .directory
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let e = cache.entry(key.to_owned()).or_default();
        e.fetching = false;
        e.at = Some(Instant::now());
        match result {
            Ok(list) => {
                e.list = list;
                e.failed = false;
            }
            Err(err) => {
                tracing::warn!(key, error = %err, "load principal directory");
                // 沿用更早一次成功的结果。
                e.failed = true;
            }
        }
        e.list.clone()
    }
}

/// 用 Principal/get 取邮局里能收信的个人与群组。
async fn load_directory(s: &Syncer, server_id: &str) -> AppResult<Vec<Recipient>> {
    let mut req = Request::new();
    let h = req.invoke(
        Call::get(DataType::Principal, server_id)
            .arg("ids", Value::Null)
            .properties(["id", "type", "name", "email", "description"]),
    );
    let resp = jmap_do(s, &req).await?;
    let got: GetResponse = resp.get(&h).map_err(|err| {
        tracing::warn!(error = %err, "Principal/get response");
        AppError::new(2133, "unexpected response to Principal/get")
    })?;
    Ok(principals_to_recipients(&got.list))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Principal {
    #[serde(rename = "type", deserialize_with = "crate::gojson::null_default")]
    kind: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    name: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    email: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    description: String,
}

/// 个人与群组 (共享邮箱、分发组) 都能收信; 资源、地点这类不列, 没有地址的不列。
fn principals_to_recipients(list: &[Value]) -> Vec<Recipient> {
    list.iter()
        .filter_map(|raw| Principal::deserialize(raw).ok())
        .filter(|p| p.email.contains('@'))
        .filter(|p| p.kind.is_empty() || p.kind == "individual" || p.kind == "group")
        .map(|p| Recipient {
            name: principal_name(&p.name, &p.description, &p.email),
            email: p.email,
            recent: false,
        })
        .collect()
}

/// 选显示名: Stalwart 的 name 是登录名 (通常就是地址), 真实姓名多写在 description 里;
/// 但 description 也常被当备注用 ("仅程序使用"之类), 太长的不当姓名。
fn principal_name(name: &str, description: &str, email: &str) -> String {
    let d = description.trim();
    if !d.is_empty() && d.chars().count() <= 20 && !d.contains(['(', ')', '（', '）', ',', '，'])
    {
        return d.to_owned();
    }
    if !name.is_empty() && !name.eq_ignore_ascii_case(email) {
        return name.to_owned();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{app::mail_testing::MailServer, jmaptest};

    #[test]
    fn principals_become_recipients() {
        let list = vec![
            json!({"type": "individual", "name": "zn@example.test", "email": "zn@example.test", "description": "Zuzana Nováková"}),
            json!({"type": "group", "name": "team", "email": "team@example.test", "description": "仅程序使用 (不要删)"}),
            json!({"type": "resource", "name": "room", "email": "room@example.test"}),
            json!({"type": "individual", "name": "nomail", "email": null}),
            json!({"name": "Old", "email": "old@example.test", "description": null}),
        ];
        let got: Vec<(String, String)> = principals_to_recipients(&list)
            .into_iter()
            .map(|r| (r.name, r.email))
            .collect();
        assert_eq!(
            got,
            [
                ("Zuzana Nováková".to_owned(), "zn@example.test".to_owned()),
                ("team".to_owned(), "team@example.test".to_owned()),
                ("Old".to_owned(), "old@example.test".to_owned()),
            ]
        );
        assert_eq!(principal_name("A@x.test", "", "a@x.test"), "");
    }

    #[tokio::test]
    async fn directory_cache_and_negative_cache() {
        let t = crate::app::testing::TestApp::new();
        let one = || Recipient {
            name: "Zuzana".into(),
            email: "zn@example.test".into(),
            recent: false,
        };
        let got = t.app.directory_cached("k", async { Ok(vec![one()]) }).await;
        assert_eq!(got, [one()]);
        // 新鲜的缓存不再查。
        let got = t
            .app
            .directory_cached("k", async { panic!("must not fetch") })
            .await;
        assert_eq!(got, [one()]);
        // 失败沿用更早的结果, 并在一分钟内不再查。
        t.app
            .mail
            .directory
            .lock()
            .unwrap()
            .get_mut("k")
            .unwrap()
            .at = Instant::now().checked_sub(DIRECTORY_TTL + Duration::from_secs(1));
        let got = t
            .app
            .directory_cached("k", async { Err(AppError::new(2133, "x")) })
            .await;
        assert_eq!(got, [one()]);
        let got = t
            .app
            .directory_cached("k", async { panic!("negative cache") })
            .await;
        assert_eq!(got, [one()]);
    }

    #[tokio::test]
    async fn search_directory_asks_the_server() {
        let m =
            MailServer::start_with(&[jmaptest::MAIL, jmaptest::SUBMISSION, jmaptest::PRINCIPALS])
                .await;
        let app = &m.t.app;
        assert_eq!(
            app.call("SearchDirectory", vec![json!(" ")]).await,
            Ok(json!(null))
        );
        // 假服务器的目录是空的: 没有命中。
        assert_eq!(
            app.call("SearchDirectory", vec![json!("zn")]).await,
            Ok(json!(null))
        );
        let calls = m.srv.calls_to("Principal/get");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].account_id, "a");
        // 十分钟内再搜不再请求。
        app.call("SearchDirectory", vec![json!("x")]).await.unwrap();
        assert_eq!(m.srv.calls_to("Principal/get").len(), 1);
    }
}
