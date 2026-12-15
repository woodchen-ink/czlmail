//! 退订与已读回执 (Go `api_mail_extras.go` 的 `Unsubscribe` / `SendReadReceipt`)。
//!
//! 退订邮件与回执都是一封纯文本邮件, 与 Go 一样经写信的发送流程 (`compose` 的 `send_email`) 发出。

use std::{sync::Arc, time::Duration};

use serde_json::Value;

use super::{App, Args, args::reply, eml, integration::external_url, open_requests::parse_mailto};
use crate::{
    AppError, AppResult,
    jmap::Identity,
    store::{Address, EmailDetail},
};

const ONE_CLICK_TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["Unsubscribe", "SendReadReceipt"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "Unsubscribe" => unsubscribe(app, args).await,
        "SendReadReceipt" => send_read_receipt(app, args).await.map(|()| Value::Null),
        _ => return None,
    })
}

/// 按邮件的退订头退订, 返回采用的方式: posted (一键退订) / sent (发退订邮件) / opened (打开网页)。
///
/// 优先级按 RFC 8058: 有一键退订就直接 POST, 用户不必离开客户端; 其次发 mailto 退订邮件; 最后才打开网页。
async fn unsubscribe(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    let no_link = || AppError::new(2220, "this email has no unsubscribe link");
    // 文件里的邮件不提供退订 (见 eml_detail): 会替原收件人退订。
    if eml::is_eml_id(&id) {
        return Err(no_link());
    }
    let d = app.stored_email(&account, &id).await?;
    let u = match &d.unsubscribe {
        Some(u) if *u != Default::default() => u.clone(),
        _ => return Err(no_link()),
    };
    if u.one_click {
        match one_click_unsubscribe(&u.http).await {
            Ok(()) => return reply("posted"),
            Err(err) if u.mailto.is_empty() => return Err(err),
            Err(err) => tracing::info!(error = %err, "one-click unsubscribe failed, sending mail"),
        }
    }
    if !u.mailto.is_empty() {
        app.send_unsubscribe_mail(&account, &d, &u.mailto).await?;
        return reply("sent");
    }
    // 地址完全由发件人控制: 同打开链接一样只放行带主机的 http / https (与 mailto)。
    let target =
        external_url(&u.http).ok_or_else(|| AppError::new(2227, "unsubscribe link not allowed"))?;
    app.open_url(&target);
    reply("opened")
}

async fn one_click_unsubscribe(target: &str) -> AppResult<()> {
    let failed = |err: &dyn std::fmt::Display| {
        tracing::warn!(error = %err, "one-click unsubscribe");
        AppError::new(2221, "unsubscribe failed")
    };
    let client = reqwest::Client::builder()
        .timeout(ONE_CLICK_TIMEOUT)
        .build()
        .map_err(|e| failed(&e))?;
    let resp = client
        .post(target)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("List-Unsubscribe=One-Click")
        .send()
        .await
        .map_err(|e| failed(&e))?;
    let status = resp.status().as_u16();
    if status >= 300 {
        return Err(failed(&format!("HTTP {status}")));
    }
    Ok(())
}

/// 回复发件人的已读回执请求, 并打上 $mdnsent 避免重复提示。
///
/// 服务器没有 JMAP MDN 扩展 (RFC 9007), 这里发一封纯文本回执; 主流客户端都能看懂。
async fn send_read_receipt(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    let d = app.stored_email(&account, &id).await?;
    let receipt_to = d
        .unsubscribe
        .as_ref()
        .map(|u| u.receipt_to.clone())
        .unwrap_or_default();
    if receipt_to.is_empty() {
        return Err(AppError::new(
            2226,
            "this email did not request a read receipt",
        ));
    }
    let identity = app.receiving_identity(&account, &d).await?;
    let read_at = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string();
    let (subject, body) = read_receipt_text(
        |s, v| app.t(s, v),
        &app.current_locale(),
        &d.summary.subject,
        &identity.email,
        &read_at,
    );
    app.send_plain(
        &account,
        &identity,
        &receipt_to,
        subject,
        body,
        &d.message_id,
    )
    .await?;
    app.ignore_read_receipt(&account, &id).await
}

/// 按界面语言写回执的主题与正文。对方未必懂这门语言, 所以非英文时正文后再附一段英文。
fn read_receipt_text(
    t: impl Fn(&str, &[&str]) -> String,
    locale: &str,
    subject: &str,
    reader: &str,
    read_at: &str,
) -> (String, String) {
    let mut body = format!(
        "{}\n\n{}\n{}\n{}\n",
        t("您发送的邮件已被阅读。", &[]),
        t("主题：{0}", &[subject]),
        t("收件人：{0}", &[reader]),
        t("阅读时间：{0}", &[read_at]),
    );
    if !locale.starts_with("en") {
        body.push_str(&format!(
            "\nThis is a receipt for the mail you sent.\nSubject: {subject}\nRead at: {read_at}\n"
        ));
    }
    (t("已读：{0}", &[subject]), body)
}

impl App {
    /// 缓存库里的一封邮件。
    async fn stored_email(self: &Arc<Self>, account: &str, id: &str) -> AppResult<EmailDetail> {
        let (account, id) = (account.to_owned(), id.to_owned());
        self.blocking(move |a| Ok(a.store()?.email(&account, &id)?))
            .await
    }

    /// 用收到这封邮件的地址回信: 收件人、抄送、密送里有自己的哪个身份就用哪个, 都没有时用第一个身份。
    async fn receiving_identity(&self, account: &str, d: &EmailDetail) -> AppResult<Identity> {
        let s = self.mail_syncer(account).await?;
        let ids = s.identities(account).await?;
        let recipients: Vec<String> = d
            .summary
            .to
            .iter()
            .chain(&d.cc)
            .chain(&d.bcc)
            .map(|r| r.email.to_lowercase())
            .collect();
        let own = ids
            .iter()
            .find(|id| recipients.contains(&id.email.to_lowercase()));
        own.or_else(|| ids.first())
            .cloned()
            .ok_or_else(|| AppError::new(2223, "no sender identity"))
    }

    /// 用收到这封邮件的地址发退订邮件。
    async fn send_unsubscribe_mail(
        self: &Arc<Self>,
        account: &str,
        d: &EmailDetail,
        mailto: &str,
    ) -> AppResult<()> {
        let req = parse_mailto(mailto);
        if req.to.is_empty() {
            return Err(AppError::new(2222, "invalid unsubscribe address"));
        }
        let identity = self.receiving_identity(account, d).await?;
        let or = |s: String| {
            if s.is_empty() {
                "unsubscribe".to_owned()
            } else {
                s
            }
        };
        self.send_plain(
            account,
            &identity,
            &req.to,
            or(req.subject),
            or(req.body),
            "",
        )
        .await
    }

    /// 发一封纯文本邮件 (Go 里经 `SendEmail` 发出的退订邮件与回执): 与写信走同一个发送流程。
    async fn send_plain(
        self: &Arc<Self>,
        account: &str,
        identity: &Identity,
        to: &str,
        subject: String,
        text_body: String,
        in_reply_to: &str,
    ) -> AppResult<()> {
        self.send_email(super::compose::ComposeRequest {
            account_id: account.to_owned(),
            identity_id: identity.id.clone(),
            to: vec![Address {
                email: to.to_owned(),
                ..Address::default()
            }],
            subject,
            text_body,
            in_reply_to: in_reply_to.to_owned(),
            ..Default::default()
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        app::mail_testing::MailServer,
        jmaptest,
        store::{Unsubscribe, set_email_unsubscribe},
    };

    /// Go `TestReadReceiptText`: 回执按界面语言写, 不是英文时另附英文。
    #[test]
    fn read_receipt_text_cases() {
        let cases = [
            (
                crate::app::SOURCE_LOCALE,
                "已读：Nabídka",
                "您发送的邮件已被阅读。",
            ),
            ("cs", "Přečteno: Nabídka", "Vaše zpráva byla přečtena."),
            ("en", "Read: Nabídka", "Your message has been read."),
            ("ru", "Прочитано: Nabídka", "Ваше сообщение прочитано."),
        ];
        let catalog = crate::i18n::catalog();
        for (locale, want_subject, first) in cases {
            let tr = |s: &str, v: &[&str]| {
                let v: Vec<&dyn std::fmt::Display> =
                    v.iter().map(|x| x as &dyn std::fmt::Display).collect();
                catalog.t(locale, s, &v)
            };
            let (subject, body) =
                read_receipt_text(tr, locale, "Nabídka", "me@example.com", "2026-11-25 18:40");
            assert_eq!(subject, want_subject, "{locale}");
            assert!(
                body.starts_with(&format!("{first}\n\n")),
                "{locale}: {body}"
            );
            assert!(body.contains("me@example.com") && body.contains("2026-11-25 18:40"));
            let english = body.contains("This is a receipt for the mail you sent.");
            assert_eq!(english, locale != "en", "{locale}: {body}");
        }
    }

    #[test]
    fn parse_mailto_and_links() {
        let m = parse_mailto(
            "mailto:list%2Bunsub@example.test?subject=stop&body=please&to=b@example.test",
        );
        assert_eq!(
            (m.to.as_str(), m.subject.as_str(), m.body.as_str()),
            ("list+unsub@example.test, b@example.test", "stop", "please")
        );
        assert_eq!(parse_mailto("mailto:").to, "");
        assert_eq!(
            external_url("https://example.test/u?id=1").as_deref(),
            Some("https://example.test/u?id=1")
        );
        assert!(external_url("https://example.test/a b").is_none());
        assert!(external_url("javascript:alert(1)").is_none());
        assert!(external_url("file:///etc/passwd").is_none());
    }

    /// 写进缓存的邮件带上退订信息 (正文取过时由同步器写入)。
    fn set_unsubscribe(m: &MailServer, id: &str, u: Unsubscribe) {
        m.t.store()
            .write(|tx| set_email_unsubscribe(tx, "a", id, &u))
            .unwrap();
    }

    #[tokio::test]
    async fn unsubscribe_by_mail_and_read_receipt() {
        let m = MailServer::start().await;
        let id = m.acc.add_email(jmaptest::Email {
            subject: "Nabídka".into(),
            from: "news@example.test".into(),
            to: vec!["me@example.test".into()],
            ..Default::default()
        });
        m.sync().await;
        let app = &m.t.app;
        let err = app
            .call("Unsubscribe", vec![json!("a"), json!(id)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2220);
        let err = app
            .call("SendReadReceipt", vec![json!("a"), json!(id)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2226);

        set_unsubscribe(
            &m,
            &id,
            Unsubscribe {
                mailto: "mailto:leave@example.test?subject=bye".into(),
                receipt_to: "news@example.test".into(),
                ..Unsubscribe::default()
            },
        );
        assert_eq!(
            app.call("Unsubscribe", vec![json!("a"), json!(id)]).await,
            Ok(json!("sent"))
        );
        app.call("SendReadReceipt", vec![json!("a"), json!(id)])
            .await
            .unwrap();
        let sent = m.srv.submissions();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(
            (sent[0].to.clone(), sent[0].subject.as_str()),
            (vec!["leave@example.test".to_owned()], "bye")
        );
        assert_eq!(sent[1].to, ["news@example.test"]);
        assert_eq!(sent[1].subject, "已读：Nabídka");
        assert_eq!(sent[1].from, ["me@example.test"]);
        assert!(
            m.acc
                .email_by_id(&id)
                .unwrap()
                .keywords
                .contains(&"$mdnsent".to_owned())
        );

        assert_eq!(
            app.call("MaxDelayedSend", vec![json!("a")]).await,
            Ok(json!(0))
        );
        assert_eq!(
            app.call("MaxDelayedSend", vec![json!("s9~a")]).await,
            Ok(json!(0))
        );
    }
}
