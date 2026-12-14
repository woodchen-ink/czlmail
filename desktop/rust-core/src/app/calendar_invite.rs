//! 邮件里的日历邀请 (Go `api_mail_extras.go` 的 GetInvite / AddInviteToCalendar) 与打开会议链接
//! (Go `links.go` 的 OpenMeetingLink)。导入 ics / vcf 在 `calendar_import`。

use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{
    App, Args,
    args::reply,
    calendar::{Participant, organizer_of, participants},
    calendar_import,
    calendar_support::{
        CALENDAR_EVENT, Creates, Updates, id_set, jmap_do, local_text, object, parsed_objects,
        set_pim,
    },
    eml,
    integration::meeting_url,
};
use crate::{
    AppError, AppResult, capability, gostrings,
    jmap::{Call, DataType, ParseResponse, Request},
    pim::{self, parse_event},
    store::EmailDetail,
};

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "GetInvite" => {
            async {
                reply(
                    app.get_invite(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "AddInviteToCalendar" => {
            async {
                reply(
                    app.add_invite_to_calendar(
                        &args.get::<String>(0)?,
                        &args.get::<String>(1)?,
                        &args.get::<String>(2)?,
                    )
                    .await?,
                )
            }
            .await
        }
        "OpenMeetingLink" => {
            async {
                app.open_meeting_link(&args.get::<String>(0)?)?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return calendar_import::dispatch(app, method, args).await,
    })
}

/// 邮件里日历邀请的摘要。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Invite {
    uid: String,
    title: String,
    /// 本机 LocalDateTime。
    start: String,
    end: String,
    all_day: bool,
    location: String,
    organizer: String,
    cancelled: bool,
    recurring: bool,
    attendees: Option<Vec<Participant>>,
    /// 日历里已有的同 UID 事件 (服务器收到邀请时可能已自动放进日历)。
    event_id: String,
    my_status: String,
}

/// 邮件里的 iCalendar 附件 blob, 没有时为空。
fn invite_attachment(d: &EmailDetail) -> String {
    d.attachments
        .iter()
        .find(|att| {
            let t = gostrings::to_lower(&att.kind);
            t == "text/calendar"
                || t == "application/ics"
                || gostrings::to_lower(&att.name).ends_with(".ics")
        })
        .map(|att| att.blob_id.clone())
        .unwrap_or_default()
}

impl App {
    /// 让服务器解析邀请附件, 返回第一个不是任务的对象; 没有邀请时为 None。
    async fn parse_invite(
        &self,
        account_id: &str,
        email_id: &str,
    ) -> AppResult<Option<Map<String, Value>>> {
        // 邀请交给服务器的 CalendarEvent/parse 解析, 文件里的邮件不在服务器上。
        if eml::is_eml_id(email_id) {
            return Ok(None);
        }
        let (acc, id) = (account_id.to_owned(), email_id.to_owned());
        let detail = self.with_store(move |st| Ok(st.email(&acc, &id)?)).await?;
        let blob_id = invite_attachment(&detail);
        if blob_id.is_empty() {
            return Ok(None);
        }
        let route = self.route(account_id).await?;
        let s = route.syncer()?;
        // 服务器没有日历时不解析: 邀请附件照常可以下载打开, 只是没有接受/拒绝的横幅。
        if s.lacks(account_id, capability::CALENDARS_URI)
            || s.lacks(account_id, capability::CALENDARS_PARSE_URI)
        {
            return Ok(None);
        }
        let mut req = Request::new();
        let h = req.invoke(Call::parse(
            DataType::CalendarEvent,
            &route.server_id,
            vec![blob_id.clone()],
        ));
        let resp = jmap_do(&s, &req).await?;
        let parsed: ParseResponse = resp.get(&h).map_err(|err| {
            tracing::warn!(%err, "parse invite");
            AppError::new(2131, "unexpected parse response")
        })?;
        let Some(raw) = parsed.parsed.get(&blob_id) else {
            return Ok(None);
        };
        Ok(parsed_objects(raw).and_then(|objs| {
            objs.into_iter().find(|o| {
                !gostrings::equal_fold(o.get("@type").and_then(Value::as_str).unwrap_or(""), "task")
            })
        }))
    }

    /// 解析邮件里的日历邀请; 邮件没有邀请时为 null。
    async fn get_invite(&self, account_id: &str, email_id: &str) -> AppResult<Option<Invite>> {
        let Some(obj) = self.parse_invite(account_id, email_id).await? else {
            return Ok(None);
        };
        let raw = Value::Object(obj.clone()).to_string();
        let Ok(e) = parse_event(&raw) else {
            return Ok(None);
        };
        let mut inv = Invite {
            uid: e.uid.clone(),
            title: e.title.clone(),
            all_day: e.show_without_time,
            location: e.location(),
            cancelled: gostrings::equal_fold(&e.status, "cancelled"),
            recurring: e.is_recurring(),
            ..Invite::default()
        };
        if let Ok(start) = e.start_time() {
            inv.start = local_text(&start);
            inv.end = local_text(&pim::datetime::add(&start, e.duration_value()));
        }
        inv.attendees = participants(obj.get("participants"));
        inv.organizer = organizer_of(&obj);
        if inv.organizer.is_empty()
            && let Some(owner) = inv.attendees.iter().flatten().find(|p| p.role == "owner")
        {
            inv.organizer = gostrings::to_lower(&owner.email);
        }

        let (acc, uid) = (account_id.to_owned(), e.uid.clone());
        let existing = self
            .with_store(move |st| Ok(st.event_id_by_uid(&acc, &uid).unwrap_or_default()))
            .await
            .unwrap_or_default();
        if !e.uid.is_empty() && !existing.is_empty() {
            let id = existing;
            if let Ok(d) = self.get_event(account_id, &id).await {
                inv.my_status = d.my_status;
            }
            inv.event_id = id;
        }
        Ok(Some(inv))
    }

    /// 把邀请加入默认日历, 返回事件 id。已在日历里时直接返回已有的 id。
    /// status 非空时加入后立即回复邀请 (接受/暂定/拒绝)。
    async fn add_invite_to_calendar(
        &self,
        account_id: &str,
        email_id: &str,
        status: &str,
    ) -> AppResult<String> {
        let no_invite = || AppError::new(2224, "this email has no calendar invitation");
        let inv = self
            .get_invite(account_id, email_id)
            .await?
            .ok_or_else(no_invite)?;
        let mut event_id = inv.event_id;
        if event_id.is_empty() {
            let Ok(Some(mut obj)) = self.parse_invite(account_id, email_id).await else {
                return Err(no_invite());
            };
            let acc = account_id.to_owned();
            let cal = self
                .with_store(move |st| default_calendar(st, &acc))
                .await?;
            obj.remove("id");
            obj.insert("calendarIds".into(), id_set(&cal));
            let s = self.pim_syncer(account_id).await?;
            let mut create = Creates::new();
            create.insert("inv".into(), Value::Object(obj));
            // 加入日历本身不发调度消息, 否则服务器可能把自己当组织者重新发邀请。
            let created = set_pim(
                &s,
                account_id,
                CALENDAR_EVENT,
                &create,
                &Updates::new(),
                &[],
                &object(json!({"sendSchedulingMessages": false})),
            )
            .await?;
            event_id = created.get("inv").cloned().unwrap_or_default();
        }
        if !status.is_empty() && !event_id.is_empty() {
            self.respond_event(account_id, &event_id, status).await?;
        }
        Ok(event_id)
    }

    /// 打开日程里的会议链接。在 http / https / mailto 之外再放行常见会议程序的协议
    /// (msteams / zoommtg 等), 让「加入」能直接拉起客户端; file / javascript / ms-settings 等照旧拒绝。
    fn open_meeting_link(&self, raw: &str) -> AppResult<()> {
        let Some(url) = meeting_url(raw) else {
            tracing::warn!("open meeting link: rejected");
            return Err(AppError::new(2227, "link not allowed"));
        };
        self.open_url(&url);
        Ok(())
    }
}

/// 账号的默认日历, 没有标默认的取第一个。
fn default_calendar(store: &crate::store::Store, account_id: &str) -> AppResult<String> {
    let mut first = String::new();
    for c in store.calendars()? {
        if c.account_id != account_id {
            continue;
        }
        if c.is_default {
            return Ok(c.id);
        }
        if first.is_empty() {
            first = c.id;
        }
    }
    if first.is_empty() {
        return Err(AppError::new(2225, "no calendar in this account"));
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        app::testing::TestApp,
        store::{Attachment, Email, set_email_content, upsert_emails},
    };

    #[test]
    fn meeting_links_like_go() {
        for ok in [
            "https://meet.example/abc?x=1",
            "msteams:/l/meetup-join/19%3a",
            "zoommtg://zoom.us/join?confno=1",
            "mailto:a@example.org?subject=hi&attach=/etc/passwd",
        ] {
            assert!(meeting_url(ok).is_some(), "{ok}");
        }
        assert_eq!(
            meeting_url("mailto:a@example.org?subject=hi&attach=x").as_deref(),
            Some("mailto:a@example.org?subject=hi")
        );
        for bad in [
            "javascript:alert(1)",
            "file:///C:/x",
            "ms-settings:privacy",
            "https:///nohost",
            "https://a.example/ x",
            "msteams:",
            "",
        ] {
            assert!(meeting_url(bad).is_none(), "{bad}");
        }
    }

    #[tokio::test]
    async fn open_meeting_link_rejects_unknown_schemes() {
        let t = TestApp::new();
        let err = t
            .app
            .call("OpenMeetingLink", vec![json!("javascript:alert(1)")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2227);
        assert_eq!(
            t.app
                .call("OpenMeetingLink", vec![json!("https://meet.example/x")])
                .await
                .unwrap(),
            json!(null)
        );
    }

    #[tokio::test]
    async fn emails_without_an_invite() {
        let t = TestApp::new();
        t.emails("acc", &[("m1", &["in"], 0, &[])]);
        assert_eq!(
            t.app
                .call("GetInvite", vec![json!("acc"), json!("m1")])
                .await
                .unwrap(),
            json!(null)
        );
        let err = t
            .app
            .call(
                "AddInviteToCalendar",
                vec![json!("acc"), json!("m1"), json!("")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2224);
        // 带 .ics 但没有会话: 要问服务器时报未登录。
        t.store()
            .write(|tx| {
                upsert_emails(
                    tx,
                    "acc",
                    &[Email {
                        id: "m2".into(),
                        ..Email::default()
                    }],
                )?;
                set_email_content(
                    tx,
                    "acc",
                    "m2",
                    "",
                    "",
                    "",
                    &[Attachment {
                        blob_id: "B".into(),
                        name: "invite.ics".into(),
                        ..Attachment::default()
                    }],
                )
            })
            .unwrap();
        let err = t
            .app
            .call("GetInvite", vec![json!("acc"), json!("m2")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2002);
    }
}
