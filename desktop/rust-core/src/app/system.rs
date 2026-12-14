//! 与会话无关的方法: 版本、页面报到。

use std::sync::Arc;

use serde_json::Value;

use super::{App, Args, args::reply};
use crate::AppResult;

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "GetVersion" => reply(&app.version),
        "ReportPageLoad" => report_page_load(args),
        "ReportPageLeave" => Ok(Value::Null),
        _ => return None,
    })
}

fn report_page_load(args: &Args) -> AppResult<Value> {
    let kind: String = args.get(0)?;
    let url: String = args.get(1)?;
    tracing::info!(kind, url, "frontend mounted");
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{App, AppOptions, EventSink};

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: Vec<serde_json::Value>) {}
    }

    fn app() -> std::sync::Arc<App> {
        App::new(AppOptions {
            data_dir: std::env::temp_dir(),
            version: "v2026.12.0".to_owned(),
            events: std::sync::Arc::new(NoEvents),
        })
    }

    #[tokio::test]
    async fn version_and_unknown_method() {
        let app = app();
        assert_eq!(
            app.call("GetVersion", vec![]).await,
            Ok(json!("v2026.12.0"))
        );
        let err = app.call("NoSuchMethod", vec![]).await.unwrap_err();
        assert_eq!(err.to_string(), "2999 method not implemented: NoSuchMethod");
    }

    #[tokio::test]
    async fn wrong_argument_type_is_a_contract_error() {
        let err = app()
            .call("ReportPageLoad", vec![json!(1)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2998);
    }
}
