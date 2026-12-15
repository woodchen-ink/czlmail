//! 邮件模板 (Go `api_template.go`)。本地存储, 服务器文件存储作为跨设备同步的真相 (同步由会话侧做)。

use std::collections::{BTreeMap, HashMap};

use jiff::ZonedDateTime;
use serde::Serialize;
use serde_json::Value;

use super::{App, LocalMethod, args::reply, hooks::DriveFile};
use crate::{
    AppError, AppResult,
    notes::format_date,
    store::{
        BUILTIN_PLACEHOLDERS, PlaceholderContext, Template, apply_placeholders, delete_template,
        extract_placeholders, save_template,
    },
};

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListTemplates" => |a, _| reply(a.store()?.templates()?),
        "SaveTemplate" => |a, args| reply(save(a, args.get(0)?)?),
        "DeleteTemplate" => |a, args| {
            delete(a, &args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        "ApplyTemplate" => |a, args| {
            let values: Option<HashMap<String, String>> = args.get(1)?;
            reply(apply(
                a,
                &args.get::<String>(0)?,
                &values.unwrap_or_default(),
                &args.get::<String>(2)?,
            )?)
        },
        "TemplatePlaceholders" => |a, args| reply(placeholders(a, &args.get::<String>(0)?)?),
        _ => return None,
    })
}

/// 新的随机 id: 12 字节的十六进制 (Go 的 `newID`)。
pub(super) fn new_id() -> AppResult<String> {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).map_err(|err| {
        tracing::error!(%err, "generate id");
        AppError::new(2041, "generate id")
    })?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// 新建或更新模板。ID 为空时自动生成。
fn save(a: &App, mut t: Template) -> AppResult<String> {
    let store = a.store()?;
    if t.name.is_empty() {
        return Err(AppError::new(2040, "template name is required"));
    }
    if t.id.is_empty() {
        t.id = new_id()?;
    }
    store.write(|tx| save_template(tx, &t))?;
    a.hooks.drive_file_changed(DriveFile::Templates);
    Ok(t.id)
}

fn delete(a: &App, id: &str) -> AppResult<()> {
    a.store()?.write(|tx| delete_template(tx, id))?;
    a.hooks.drive_file_changed(DriveFile::Templates);
    Ok(())
}

/// 套用模板后的结果, 直接喂给撰写窗口。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TemplateFill {
    subject: String,
    body: String,
    #[serde(rename = "isHtml")]
    is_html: bool,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    /// 仍未填充的占位符, 界面据此提示用户补齐。
    unresolved: Vec<String>,
}

/// 套用模板, 填充内置占位符与用户提供的值。
fn apply(
    a: &App,
    id: &str,
    values: &HashMap<String, String>,
    recipient_name: &str,
) -> AppResult<TemplateFill> {
    let t = a.store()?.template(id)?;
    let now = ZonedDateTime::now();
    let mut ctx = PlaceholderContext {
        sender_name: a.username(),
        recipient_name: recipient_name.to_owned(),
        now: Some(now.clone()),
        day_of_week: String::new(),
    };
    // {{day_of_week}} 用界面语言; 中文保持原来的「周一」写法。
    let locale = a.current_locale();
    if !locale.starts_with("zh") {
        ctx.day_of_week = format_date("dddd", now.datetime(), &locale);
    }
    let subject = apply_placeholders(&t.subject, values, &ctx);
    let body = apply_placeholders(&t.body, values, &ctx);
    Ok(TemplateFill {
        unresolved: extract_placeholders(&format!("{subject}\n{body}")),
        subject,
        body,
        is_html: t.is_html,
        to: t.default_to,
        cc: t.default_cc,
        bcc: t.default_bcc,
    })
}

/// 模板中的占位符, 以及哪些是自动填充的。
fn placeholders(a: &App, id: &str) -> AppResult<BTreeMap<&'static str, Vec<String>>> {
    let t = a.store()?.template(id)?;
    let (auto, manual): (Vec<String>, Vec<String>) =
        extract_placeholders(&format!("{}\n{}", t.subject, t.body))
            .into_iter()
            .partition(|name| BUILTIN_PLACEHOLDERS.contains(&name.as_str()));
    Ok(BTreeMap::from([("auto", auto), ("manual", manual)]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn templates_round_trip() {
        let t = TestApp::with_sign_ins(&[]);
        let err = t
            .app
            .call("SaveTemplate", vec![json!({"name": ""})])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2040);
        let id = t
            .app
            .call(
                "SaveTemplate",
                vec![json!({
                    "name": "Ahoj", "subject": "Hi {{recipient_name}}", "body": "{{sender_name}} {{company}} {{day}}",
                    "defaultTo": ["a@example"], "isHtml": false,
                })],
            )
            .await
            .unwrap();
        let id = id.as_str().unwrap().to_owned();
        assert_eq!(id.len(), 24);

        let fill = t
            .app
            .call(
                "ApplyTemplate",
                vec![json!(id), json!({"company": "CZL"}), json!("Bob")],
            )
            .await
            .unwrap();
        assert_eq!(fill["subject"], json!("Hi Bob"));
        assert_eq!(fill["body"], json!("me@example CZL {{day}}"));
        assert_eq!(fill["to"], json!(["a@example"]));
        assert_eq!(fill["unresolved"], json!(["day"]));

        let ph = t
            .app
            .call("TemplatePlaceholders", vec![json!(id)])
            .await
            .unwrap();
        assert_eq!(
            ph,
            json!({"auto": ["recipient_name", "sender_name"], "manual": ["company", "day"]})
        );
        let list = t.app.call("ListTemplates", vec![]).await.unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        t.app.call("DeleteTemplate", vec![json!(id)]).await.unwrap();
        assert_eq!(
            t.app.call("ListTemplates", vec![]).await.unwrap(),
            json!([])
        );
        assert_eq!(
            t.app
                .call("ApplyTemplate", vec![json!("nope"), json!(null), json!("")])
                .await
                .unwrap_err()
                .code,
            1007
        );
    }
}
