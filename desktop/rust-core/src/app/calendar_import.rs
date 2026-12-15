//! 导入 .ics / .vcf (Go `api_import_pim.go`)。解析交给服务端的 T/parse (能力 calendars:parse / contacts:parse),
//! 客户端不自带 iCalendar / vCard 解析器: 两种格式的边角情况太多, 服务端已经实现过一遍。

use std::{path::Path, sync::Arc, time::Duration};

use serde_json::{Map, Value};

use super::{
    App, Args,
    args::reply,
    calendar_support::{
        CALENDAR_EVENT, CONTACT_CARD, Creates, Updates, id_set, jmap_do, parsed_objects, set_pim,
    },
};
use crate::{
    AppError, AppResult, capability,
    jmap::{Call, DataType, ParseResponse, Request},
    shell::{FileDialog, FileFilter},
};

/// 单个导入文件的上限, 防止误选一个巨大文件卡住上传。
const MAX_IMPORT_FILE_BYTES: usize = 20 << 20;
/// 一次 /set 受 maxObjectsInSet 限制, 分批提交。
const IMPORT_BATCH: usize = 200;
/// 下载订阅地址的上限。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "ImportCalendarFile" => {
            async {
                let (account, calendar): (String, String) = (args.get(0)?, args.get(1)?);
                let title = app.t("导入日历", &[]);
                reply(
                    app.import_pim_file(
                        &account,
                        CALENDAR_EVENT,
                        title,
                        "*.ics;*.ical;*.ifb",
                        &calendar,
                    )
                    .await?,
                )
            }
            .await
        }
        "ImportContactsFile" => {
            async {
                let (account, book): (String, String) = (args.get(0)?, args.get(1)?);
                let title = app.t("导入联系人", &[]);
                reply(
                    app.import_pim_file(&account, CONTACT_CARD, title, "*.vcf;*.vcard", &book)
                        .await?,
                )
            }
            .await
        }
        // 从本地 .ics 路径或 https 地址 (webcal 订阅) 导入到日历。
        "ImportCalendarSource" => {
            async {
                let (account, calendar, source): (String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?);
                let data = read_import_source(&source).await?;
                reply(
                    app.import_pim_data(&account, CALENDAR_EVENT, data, &calendar)
                        .await?,
                )
            }
            .await
        }
        _ => return None,
    })
}

/// 读本地文件或下载 http(s) 地址, 超过上限报 2130。
async fn read_import_source(source: &str) -> AppResult<Vec<u8>> {
    let limit = MAX_IMPORT_FILE_BYTES + 1;
    let data = if source.starts_with("https://") || source.starts_with("http://") {
        download(source, limit).await?
    } else {
        let path = Path::new(source);
        let name = super::files::base_name(path);
        let f = tokio::fs::File::open(path).await.map_err(|err| {
            tracing::warn!(%err, "open import file");
            AppError::new(2074, format!("read {name}"))
        })?;
        use tokio::io::AsyncReadExt;
        let mut data = Vec::new();
        f.take(limit as u64)
            .read_to_end(&mut data)
            .await
            .map_err(|err| {
                tracing::warn!(%err, "read import file");
                AppError::new(2074, format!("read {name}"))
            })?;
        data
    };
    if data.len() > MAX_IMPORT_FILE_BYTES {
        return Err(AppError::new(2130, "file is too large to import"));
    }
    Ok(data)
}

/// 下载订阅地址, 最多读 `limit` 字节。地址由用户自己填写, 与 Go 相同不限制内网地址 (局域网里的日历服务)。
async fn download(url: &str, limit: usize) -> AppResult<Vec<u8>> {
    let failed = |what: &str| {
        tracing::warn!(what, "download calendar");
        AppError::new(2135, "download calendar")
    };
    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|err| failed(&err.to_string()))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|err| failed(&err.to_string()))?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(AppError::new(
            2135,
            format!("download calendar: HTTP {}", resp.status().as_u16()),
        ));
    }
    let mut data = Vec::new();
    while data.len() < limit {
        match resp.chunk().await {
            Ok(Some(chunk)) => data.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(err) => return Err(failed(&err.to_string())),
        }
    }
    data.truncate(limit);
    Ok(data)
}

impl App {
    /// 选择文件导入, 返回导入的条数; 用户取消时为 0。
    async fn import_pim_file(
        &self,
        account_id: &str,
        type_name: &str,
        title: String,
        pattern: &str,
        container: &str,
    ) -> AppResult<usize> {
        let dialog = FileDialog {
            filters: vec![FileFilter {
                name: title.clone(),
                pattern: pattern.to_owned(),
            }],
            title,
            ..FileDialog::default()
        };
        let picked = match self.desktop_host() {
            Some(h) => h.open_file_dialog(dialog).await,
            None => Err(crate::shell::DialogError::failed()),
        };
        let Some(path) = picked? else {
            return Ok(0);
        };
        let data = read_import_source(&path.to_string_lossy()).await?;
        self.import_pim_data(account_id, type_name, data, container)
            .await
    }

    /// 上传文件让服务器解析, 再把解析出的对象建进日历 / 通讯录 `container`。返回建成的条数。
    pub(super) async fn import_pim_data(
        &self,
        account_id: &str,
        type_name: &str,
        data: Vec<u8>,
        container: &str,
    ) -> AppResult<usize> {
        let route = self.route(account_id).await?;
        let s = route.syncer()?;
        let contacts = type_name == CONTACT_CARD;
        let parse_uri = if contacts {
            capability::CONTACTS_PARSE_URI
        } else {
            capability::CALENDARS_PARSE_URI
        };
        s.require(account_id, parse_uri)?;
        let media_type = if contacts {
            "text/vcard"
        } else {
            "text/calendar"
        };
        let blob_id = s.upload_blob(account_id, media_type, data).await?.blob_id;

        let data_type = if contacts {
            DataType::ContactCard
        } else {
            DataType::CalendarEvent
        };
        let mut req = Request::new();
        let h = req.invoke(Call::parse(
            data_type,
            &route.server_id,
            vec![blob_id.clone()],
        ));
        let resp = jmap_do(&s, &req).await?;
        let parsed: ParseResponse = resp.get(&h).map_err(|err| {
            tracing::warn!(%err, "parse import");
            AppError::new(2131, "unexpected parse response")
        })?;
        let unparsable = || AppError::new(2132, "file could not be parsed");
        let raw = parsed.parsed.get(&blob_id).ok_or_else(unparsable)?;
        let objs = parsed_objects(raw).ok_or_else(unparsable)?;

        let field = if contacts {
            "addressBookIds"
        } else {
            "calendarIds"
        };
        let mut count = 0;
        let mut batch = Creates::new();
        let total = objs.len();
        for (i, mut obj) in objs.into_iter().enumerate() {
            obj.remove("id");
            obj.insert(field.into(), id_set(container));
            batch.insert(format!("i{i}"), Value::Object(obj));
            if batch.len() >= IMPORT_BATCH || i + 1 == total {
                let created = set_pim(
                    &s,
                    account_id,
                    type_name,
                    &std::mem::take(&mut batch),
                    &Updates::new(),
                    &[],
                    &Map::new(),
                )
                .await?;
                count += created.len();
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn import_source_limits() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.ics");
        std::fs::write(&big, vec![b'x'; MAX_IMPORT_FILE_BYTES + 1]).unwrap();
        let err = read_import_source(&big.to_string_lossy())
            .await
            .unwrap_err();
        assert_eq!(err.code, 2130);
        let err = read_import_source(&dir.path().join("missing.ics").to_string_lossy())
            .await
            .unwrap_err();
        assert_eq!(err.code, 2074);
        let ok = dir.path().join("ok.ics");
        std::fs::write(&ok, b"BEGIN:VCALENDAR").unwrap();
        assert_eq!(
            read_import_source(&ok.to_string_lossy())
                .await
                .unwrap()
                .len(),
            15
        );
    }

    #[tokio::test]
    async fn import_needs_a_session() {
        let t = TestApp::new();
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok.ics");
        std::fs::write(&ok, b"BEGIN:VCALENDAR").unwrap();
        let err = t
            .app
            .call(
                "ImportCalendarSource",
                vec![json!("acc"), json!("cal"), json!(ok.to_string_lossy())],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2002);
        // 没有宿主时选不了文件。
        let err = t
            .app
            .call("ImportContactsFile", vec![json!("acc"), json!("book")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2993);
    }
}
