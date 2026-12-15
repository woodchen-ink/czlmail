//! 邮件模板跨设备同步 (Go 的 `template_sync.go`)。
//!
//! 模板存成个人账号网盘里的 `CZL Mail/email-templates.json` (读写见 [`super::drive_sync`]), 格式沿用 Bulwark 的导出格式
//! (type = webmail-templates), 两边的导出文件可以直接互相导入。在此基础上多一个 deletedAt 字段表示墓碑,
//! Bulwark 导入时会忽略它。文件格式与合并规则 (逐条"最后修改者胜") 在 [`crate::store::merge_templates`]。

use std::sync::Arc;

use serde::Serialize;

use super::{
    App,
    drive_sync::{
        DRIVE_SYNC_FOLDER, DRIVE_SYNC_TIMEOUT, go_json_indent, now_iso, retry_drive_sync,
        with_timeout,
    },
};
use crate::{
    AppError, AppResult,
    store::{
        TEMPLATE_FILE_NAME, TEMPLATE_FILE_TYPE, TOMBSTONE_TTL, TemplateEntry, UNTITLED_TEMPLATE,
        merge_templates, parse_template_file, purge_deleted_templates, put_synced_template,
    },
};

/// 模板被同步改动, 界面应重新读取。
pub(super) const EVENT_TEMPLATES_CHANGED: &str = "templates:changed";

/// 写回网盘的文件。Go 版没有模板时写 `"templates": null` (nil 切片), 这里同样。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TemplateFileOut<'a> {
    version: i64,
    #[serde(rename = "type")]
    kind: &'a str,
    exported_at: String,
    templates: Option<&'a [TemplateEntry]>,
}

impl App {
    /// 立即与服务端合并模板。
    pub(super) async fn sync_templates(self: &Arc<Self>) -> AppResult<()> {
        retry_drive_sync(|| self.sync_templates_once()).await
    }

    async fn sync_templates_once(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.hooks.drive.lock().await;
        self.store()?;
        with_timeout(DRIVE_SYNC_TIMEOUT, async {
            let (mut file, data) = self.open_drive_sync_file(TEMPLATE_FILE_NAME).await?;
            let remote = match data {
                Some(data) => parse_template_file(&data).ok_or_else(|| {
                    AppError::new(
                        2161,
                        format!("{DRIVE_SYNC_FOLDER}/{TEMPLATE_FILE_NAME} is not a template file"),
                    )
                })?,
                None => Vec::new(),
            };
            let untitled = self.t(UNTITLED_TEMPLATE, &[]);
            let merge = self
                .blocking(move |a| {
                    let store = a.store()?;
                    let local = store.templates_for_sync()?;
                    let now = jiff::Timestamp::now();
                    let merge = merge_templates(local, remote, now, crate::i18n::catalog());
                    // 过期的墓碑每轮都清: 只在有远端改动时清的话, 本机留着的过期墓碑会让合并每轮都认为要上传。
                    store.write(|tx| {
                        for t in &merge.local_changes {
                            // 同步文件里没有名字的模板在本机补一个界面语言的名字, 上传时再还原为空。
                            let mut t = t.clone();
                            if t.template.name.is_empty() {
                                t.template.name = untitled.clone();
                            }
                            put_synced_template(tx, &t)?;
                        }
                        purge_deleted_templates(tx, now - TOMBSTONE_TTL)
                    })?;
                    Ok(merge)
                })
                .await?;
            if !merge.local_changes.is_empty() {
                self.emit(EVENT_TEMPLATES_CHANGED, Vec::new());
            }
            if !merge.remote_changed && file.exists() {
                return Ok(());
            }
            let body = go_json_indent(&TemplateFileOut {
                version: 1,
                kind: TEMPLATE_FILE_TYPE,
                exported_at: now_iso(),
                templates: (!merge.merged.is_empty()).then_some(merge.merged.as_slice()),
            })?;
            file.write(body).await
        })
        .await
    }

    /// 导入模板导出文件的内容: 同 id 的模板按修改时间合并, 不会产生重复。返回写进本机的条数。
    pub(super) fn import_templates(&self, data: &[u8]) -> AppResult<i64> {
        let store = self.store()?;
        let entries = parse_template_file(data)
            .ok_or_else(|| AppError::new(2162, "not a template export file"))?;
        let local = store.templates_for_sync()?;
        let merge = merge_templates(
            local,
            entries,
            jiff::Timestamp::now(),
            crate::i18n::catalog(),
        );
        store.write(|tx| {
            for t in &merge.local_changes {
                put_synced_template(tx, t)?;
            }
            Ok(())
        })?;
        Ok(i64::try_from(merge.local_changes.len()).unwrap_or(i64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::EVENT_TEMPLATES_CHANGED;
    use crate::app::{
        drive_sync::tests::{device, drive_file, drive_server},
        testing::TestApp,
    };

    // 两台设备交替改模板: 一边新建、另一边读到; 另一边删除, 墓碑传回来。合并结果与远端一致时不再上传。
    #[tokio::test(flavor = "multi_thread")]
    async fn templates_sync_between_devices() {
        let srv = drive_server().await;
        let a = device(&srv).await;
        let b = device(&srv).await;

        let id = a
            .app
            .call(
                "SaveTemplate",
                vec![json!({"name": "Weekly", "subject": "Report", "body": "<p>Hi & bye</p>", "isHTML": true})],
            )
            .await
            .unwrap();
        assert_eq!(
            a.app.call("SyncTemplates", Vec::new()).await.unwrap(),
            Value::Null
        );
        let raw = drive_file(&a, "email-templates.json").await.unwrap();
        assert!(
            raw.starts_with(
                "{\n  \"version\": 1,\n  \"type\": \"webmail-templates\",\n  \"exportedAt\": "
            ),
            "{raw}"
        );
        assert!(
            raw.contains(r#""body": "\u003cp\u003eHi \u0026 bye\u003c/p\u003e""#),
            "Go escapes HTML: {raw}"
        );

        b.app.call("SyncTemplates", Vec::new()).await.unwrap();
        let list = b.app.call("ListTemplates", Vec::new()).await.unwrap();
        assert_eq!(list[0]["name"], "Weekly");
        assert_eq!(list[0]["body"], "<p>Hi & bye</p>");
        assert!(
            b.events
                .names()
                .contains(&EVENT_TEMPLATES_CHANGED.to_owned())
        );

        // 等本机改动触发的后台合并做完, 之后两边再合并都不该写网盘。
        a.app.hooks.drive.settled().await;
        b.app.hooks.drive.settled().await;
        a.app.call("SyncTemplates", Vec::new()).await.unwrap();
        b.app.call("SyncTemplates", Vec::new()).await.unwrap();
        let writes = srv.calls_to("FileNode/set").len();
        a.app.call("SyncTemplates", Vec::new()).await.unwrap();
        b.app.call("SyncTemplates", Vec::new()).await.unwrap();
        assert_eq!(
            srv.calls_to("FileNode/set").len(),
            writes,
            "steady state must not upload"
        );

        // b 删除 (删除时间要晚于修改时间才胜出: 按秒比较)。
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        b.app.call("DeleteTemplate", vec![id]).await.unwrap();
        b.app.call("SyncTemplates", Vec::new()).await.unwrap();
        a.app.call("SyncTemplates", Vec::new()).await.unwrap();
        assert_eq!(
            a.app.call("ListTemplates", Vec::new()).await.unwrap(),
            json!([])
        );
        let raw = drive_file(&a, "email-templates.json").await.unwrap();
        assert!(
            raw.contains("\"deletedAt\""),
            "tombstone must stay in the file: {raw}"
        );
    }

    // 网盘里的模板文件坏了: 报 2161, 不覆盖它。
    #[tokio::test(flavor = "multi_thread")]
    async fn damaged_template_file() {
        let srv = drive_server().await;
        let a = device(&srv).await;
        crate::app::drive_sync::tests::put_drive_file(&a, "email-templates.json", "{oops").await;
        let err = a.app.call("SyncTemplates", Vec::new()).await.unwrap_err();
        assert_eq!(err.code, 2161);
        assert_eq!(
            drive_file(&a, "email-templates.json").await.as_deref(),
            Some("{oops")
        );
    }

    // 导入同 id 的模板按修改时间合并, 不重复; 不是模板文件报 2162。
    #[test]
    fn import_templates_merges_by_id() {
        let t = TestApp::new();
        let file = br#"{"version":1,"type":"webmail-templates","templates":[
            {"id":"t1","name":"Weekly","subject":"Report","body":"<p>hi</p>","isHTML":true,"updatedAt":"2026-09-17T00:00:00Z"},
            {"id":"t2","name":"Old","updatedAt":"2026-09-16T00:00:00Z","deletedAt":"2026-09-16T00:00:00Z"}]}"#;
        assert_eq!(t.app.import_templates(file).unwrap(), 2);
        let list = t.store().templates().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].id.as_str(), list[0].body.as_str()),
            ("t1", "<p>hi</p>")
        );
        // 再导入同一份: 没有更新的条目。
        assert_eq!(t.app.import_templates(file).unwrap(), 0);
        assert_eq!(
            t.app
                .import_templates(br#"{"type":"other"}"#)
                .unwrap_err()
                .code,
            2162
        );
    }
}
