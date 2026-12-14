//! 邮件过滤器 (Sieve) 与假期自动回复的界面方法 (Go `api_filters.go`)。都在服务端执行, 客户端关着也生效。
//! 脚本与规则互转在 `filters`。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    App, Args,
    args::reply,
    filters::{filter_script, filter_state},
    mail_server::jmap_do,
};
use crate::{
    AppError, AppResult,
    jmap::{Call, DataType, GetResponse, Request, SetResponse, ValidateResponse, capability},
    sieve::Rule,
    syncer::Syncer,
};

/// 规则编辑器生成的脚本名。
const FILTER_SCRIPT_NAME: &str = "filters";
/// 读脚本内容的上限; 正常的过滤脚本只有几 KB。
const MAX_SCRIPT_BYTES: usize = 1 << 20;

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "GetFilters",
    "SaveFilters",
    "SaveSieveScript",
    "GetVacation",
    "SaveVacation",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "GetFilters" => get_filters(app, args).await,
        "SaveFilters" => save_filters(app, args).await.map(|()| Value::Null),
        "SaveSieveScript" => save_sieve_script(app, args).await.map(|()| Value::Null),
        "GetVacation" => get_vacation(app, args).await,
        "SaveVacation" => save_vacation(app, args).await.map(|()| Value::Null),
        _ => return None,
    })
}

/// 服务器上的 SieveScript 对象。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SieveScript {
    #[serde(deserialize_with = "crate::gojson::null_default")]
    id: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    name: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    blob_id: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    is_active: bool,
}

/// 当前生效的脚本 (没有时取同名脚本, 都没有为 None) 及其内容。
async fn active_script(s: &Syncer, account_id: &str) -> AppResult<(Option<SieveScript>, String)> {
    s.require(account_id, capability::SIEVE)?;
    let mut req = Request::new();
    let h = req.invoke(Call::get(DataType::SieveScript, &s.server_id(account_id)));
    let resp = jmap_do(s, &req).await?;
    let got: GetResponse = resp.get(&h).map_err(|err| {
        tracing::warn!(error = %err, "SieveScript/get response");
        AppError::new(2180, "unexpected response to SieveScript/get")
    })?;
    let mut chosen: Option<SieveScript> = None;
    for raw in &got.list {
        let Ok(sc) = SieveScript::deserialize(raw) else {
            continue;
        };
        if sc.is_active {
            chosen = Some(sc);
            break;
        }
        if chosen.is_none() && sc.name == FILTER_SCRIPT_NAME {
            chosen = Some(sc);
        }
    }
    let Some(chosen) = chosen else {
        return Ok((None, String::new()));
    };
    let mut dl = s.download_blob(account_id, &chosen.blob_id).await?;
    let mut data = Vec::new();
    while data.len() < MAX_SCRIPT_BYTES {
        match dl.chunk().await {
            Ok(Some(chunk)) => data.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(err) => return Err(err.into()),
        }
    }
    data.truncate(MAX_SCRIPT_BYTES);
    Ok((Some(chosen), String::from_utf8_lossy(&data).into_owned()))
}

/// 读取过滤规则。
async fn get_filters(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account: String = args.get(0)?;
    let s = app.mail_syncer(&account).await?;
    let (_, script) = active_script(&s, &account).await?;
    reply(filter_state(script)?)
}

/// 按规则生成脚本并启用。
async fn save_filters(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let account: String = args.get(0)?;
    let rules: Vec<Rule> = args.get::<Option<Vec<Rule>>>(1)?.unwrap_or_default();
    let script = filter_script(&rules)?;
    app.save_sieve_script(&account, &script).await
}

/// 校验并保存原始脚本, 保存后立即生效。
async fn save_sieve_script(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, script): (String, String) = (args.get(0)?, args.get(1)?);
    app.save_sieve_script(&account, &script).await
}

impl App {
    async fn save_sieve_script(&self, account_id: &str, script: &str) -> AppResult<()> {
        let s = self.mail_syncer(account_id).await?;
        s.require(account_id, capability::SIEVE)?;
        let sid = s.server_id(account_id);
        let up = s
            .upload_blob(account_id, "application/sieve", script.as_bytes().to_vec())
            .await?;

        let mut check = Request::new();
        let h = check.invoke(Call::sieve_validate(&sid, &up.blob_id));
        let resp = jmap_do(&s, &check).await?;
        if let Ok(v) = resp.get::<ValidateResponse>(&h)
            && let Some(err) = v.error
        {
            let desc = err.description.unwrap_or_default();
            return Err(AppError::new(
                2182,
                format!("invalid sieve script: {}", desc.trim()),
            ));
        }

        let (existing, _) = active_script(&s, account_id).await?;
        let mut call = Call::set(DataType::SieveScript, &sid);
        call = match existing {
            Some(sc) => call
                .update(&sc.id, json!({"blobId": up.blob_id}))
                .arg("onSuccessActivateScript", sc.id.clone()),
            None => call
                .create(
                    "s",
                    json!({"name": FILTER_SCRIPT_NAME, "blobId": up.blob_id}),
                )
                .arg("onSuccessActivateScript", "#s"),
        };
        let mut req = Request::new();
        let h = req.invoke(call);
        let resp = jmap_do(&s, &req).await?;
        if let Ok(set) = resp.get::<SetResponse>(&h)
            && let Some((id, err)) = set.first_error()
        {
            tracing::warn!(id, error = %err, "SieveScript/set rejected");
            return Err(AppError::new(
                2183,
                format!("save sieve script: {}", err.error_type),
            ));
        }
        Ok(())
    }
}

/// 假期自动回复。日期为 RFC 3339 或空。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Vacation {
    #[serde(deserialize_with = "crate::gojson::null_default")]
    enabled: bool,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    from_date: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    to_date: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    subject: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    text_body: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    html_body: String,
}

/// 服务器上的 VacationResponse 对象。
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct VacationResponse {
    #[serde(deserialize_with = "crate::gojson::null_default")]
    is_enabled: bool,
    from_date: Option<String>,
    to_date: Option<String>,
    subject: Option<String>,
    text_body: Option<String>,
    html_body: Option<String>,
}

/// 服务器的 UTCDate 按 Go 的 `2006-01-02T15:04:05Z07:00` 重新写 (不带小数秒); 读不懂时原样给界面。
fn vacation_date(raw: Option<String>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    match raw.parse::<jiff::Timestamp>() {
        Ok(t) => t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
        Err(_) => raw,
    }
}

async fn get_vacation(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account: String = args.get(0)?;
    let s = app.mail_syncer(&account).await?;
    s.require(&account, capability::VACATION_RESPONSE)?;
    let mut req = Request::new();
    let h = req.invoke(Call::get(
        DataType::VacationResponse,
        &s.server_id(&account),
    ));
    let resp = jmap_do(&s, &req).await?;
    let Ok(got) = resp.get::<GetResponse<VacationResponse>>(&h) else {
        return reply(Vacation::default());
    };
    let Some(v) = got.list.into_iter().next() else {
        return reply(Vacation::default());
    };
    reply(Vacation {
        enabled: v.is_enabled,
        from_date: vacation_date(v.from_date),
        to_date: vacation_date(v.to_date),
        subject: v.subject.unwrap_or_default(),
        text_body: v.text_body.unwrap_or_default(),
        html_body: v.html_body.unwrap_or_default(),
    })
}

async fn save_vacation(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let account: String = args.get(0)?;
    let v: Vacation = args.get::<Option<Vacation>>(1)?.unwrap_or_default();
    let blank = |s: &str| {
        if s.trim().is_empty() {
            Value::Null
        } else {
            Value::String(s.to_owned())
        }
    };
    let patch = json!({
        "isEnabled": v.enabled,
        "subject": blank(&v.subject),
        "textBody": blank(&v.text_body),
        "htmlBody": blank(&v.html_body),
        "fromDate": blank(&v.from_date),
        "toDate": blank(&v.to_date),
    });
    let s = app.mail_syncer(&account).await?;
    s.require(&account, capability::VACATION_RESPONSE)?;
    let mut req = Request::new();
    let h = req.invoke(
        Call::set(DataType::VacationResponse, &s.server_id(&account)).update("singleton", patch),
    );
    let resp = jmap_do(&s, &req).await?;
    if let Ok(set) = resp.get::<SetResponse>(&h)
        && let Some(err) = set.not_updated.get("singleton")
    {
        tracing::warn!(error = %err, "VacationResponse/set rejected");
        return Err(AppError::new(
            2184,
            format!("save vacation: {}", err.error_type),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        app::mail_testing::{MailServer, attach},
        jmaptest,
    };

    #[tokio::test]
    async fn filters_round_trip_on_the_server() {
        let m =
            MailServer::start_with(&[jmaptest::MAIL, jmaptest::SUBMISSION, jmaptest::SIEVE]).await;
        let app = &m.t.app;
        assert_eq!(
            app.call("GetFilters", vec![json!("a")]).await.unwrap(),
            json!({"managed": true, "rules": [], "script": ""})
        );
        let rules = json!([{
            "id": "r1", "name": "Faktury", "enabled": true, "matchType": "all",
            "conditions": [{"field": "from", "comparator": "contains", "value": "billing@"}],
            "actions": [{"type": "move", "value": "Faktury"}], "stopProcessing": false,
        }]);
        app.call("SaveFilters", vec![json!("a"), rules.clone()])
            .await
            .unwrap();
        let got = app.call("GetFilters", vec![json!("a")]).await.unwrap();
        assert_eq!(got["managed"], json!(true));
        assert_eq!(got["rules"], rules);
        // 第二次保存改写同一个脚本, 不新建。
        app.call("SaveSieveScript", vec![json!("a"), json!("keep;")])
            .await
            .unwrap();
        let got = app.call("GetFilters", vec![json!("a")]).await.unwrap();
        assert_eq!(
            got,
            json!({"managed": false, "rules": null, "script": "keep;"})
        );
        let sets = m.srv.calls_to("SieveScript/set");
        assert!(sets[0].args["create"].is_object());
        assert!(sets[1].args["update"].is_object());
    }

    #[tokio::test]
    async fn vacation_and_unsupported_accounts() {
        let m = MailServer::start_with(&[
            jmaptest::MAIL,
            jmaptest::SUBMISSION,
            jmaptest::VACATION_RESPONSE,
        ])
        .await;
        let app = &m.t.app;
        assert_eq!(
            app.call("GetVacation", vec![json!("a")]).await.unwrap(),
            json!({"enabled": false, "fromDate": "", "toDate": "", "subject": "", "textBody": "", "htmlBody": ""})
        );
        app.call(
            "SaveVacation",
            vec![
                json!("a"),
                json!({"enabled": true, "subject": "away", "toDate": "2026-12-31T00:00:00Z"}),
            ],
        )
        .await
        .unwrap();
        let v = m.acc.object("VacationResponse", "singleton").unwrap();
        assert_eq!(
            (v["isEnabled"].clone(), v["textBody"].clone()),
            (json!(true), json!(null))
        );
        let got = app.call("GetVacation", vec![json!("a")]).await.unwrap();
        assert_eq!(got["subject"], json!("away"));
        assert_eq!(got["toDate"], json!("2026-12-31T00:00:00Z"));

        // 附加登录的同号账号: 请求带服务器的账号 id, 落在那台服务器上。
        let two = jmaptest::Server::new().await.unwrap();
        let u = two.add_user("me2@example.test", "pw");
        let acc2 = two.add_account("a", "me2@example.test", &[jmaptest::MAIL]);
        u.grant(&acc2, true);
        m.t.set_sign_ins(
            "https://mail.example/jmap",
            "me@example.test",
            &[("s2", "x", "me2@example.test")],
        );
        attach(&m.t, &m.srv, "", "me@example.test", "pw").await;
        attach(&m.t, &two, "s2", "me2@example.test", "pw").await;
        for (method, extra) in [
            ("GetFilters", vec![]),
            ("SaveSieveScript", vec![json!("keep;")]),
            ("GetVacation", vec![]),
            ("SaveVacation", vec![json!({"enabled": true})]),
        ] {
            let mut args = vec![json!("s2~a")];
            args.extend(extra);
            let err = app.call(method, args).await.unwrap_err();
            assert_eq!(err.code, 2280, "{method}");
        }
        assert!(
            two.calls()
                .iter()
                .all(|c| c.account_id.is_empty() || c.account_id == "a")
        );
    }
}
