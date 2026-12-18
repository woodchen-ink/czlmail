//! 进程里唯一的内核实例与它的运行时 (Go 版 `mobile_core.go` 的 `mobile` 全局量与 `CzlStart`)。
//!
//! C ABI 与 JNI 两套入口都只做编解码, 落到这里的同一组方法上。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use czlmail_core::local_http::{LocalHttp, LocalResponse};
use czlmail_core::shell::ShellHooks;
use czlmail_core::{App, AppError, AppOptions, EventSink};
use serde_json::Value;

use crate::bridge::{BRIDGE, Bridge, Native};
use crate::{host, local, logging, platform};

/// 构建时由发版脚本注入 (git tag), 本地构建为 `dev`。
const VERSION: &str = match option_env!("CZLMAIL_VERSION") {
    Some(version) => version,
    None => "dev",
};

/// 内核还没启动 (或启动失败) 时调用的报错, 同 Go 版。
const NOT_STARTED: &str = "2261 core not started";

pub(crate) struct Kernel {
    runtime: tokio::runtime::Runtime,
    app: Arc<App>,
}

static KERNEL: OnceLock<Option<Kernel>> = OnceLock::new();

/// 启动内核 (读配置、开缓存库、恢复会话)。只有第一次调用生效; 并发调用等第一次完成后返回,
/// 同 Go 版 `sync.Once`。原生壳在后台线程调用, 启动完成前到达的调用在原生壳那边排队。
pub(crate) fn start(native: Arc<dyn Native>) {
    KERNEL.get_or_init(|| {
        if !BRIDGE.set_native(native) {
            tracing::warn!("native callbacks registered twice");
        }
        match boot(&BRIDGE) {
            Ok(kernel) => Some(kernel),
            Err(err) => {
                tracing::error!(%err, "start core");
                None
            }
        }
    });
}

/// 已启动的内核。
pub(crate) fn get() -> Option<&'static Kernel> {
    KERNEL.get().and_then(Option::as_ref)
}

// 以下是 C ABI 与 JNI 共用的入口: 内核没启动时按约定报错, panic 一律截在这里, 不越过 FFI 边界
// (越过 C ABI 是未定义行为; 越过 JNI 会变成 Java 异常让整个程序退出)。panic 的内容由 `logging` 装的钩子记进日志。

/// 启动内核; 启动中的 panic 只记日志, 之后的调用按「没启动」报错。
pub(crate) fn start_guarded(native: Arc<dyn Native>) {
    if catch_unwind(AssertUnwindSafe(|| start(native))).is_err() {
        tracing::error!("panic while starting core");
    }
}

/// 调界面方法; panic 时报 `2996 <方法>: panic`。
pub(crate) fn call(method: &str, args: &str) -> Result<String, String> {
    catch_unwind(AssertUnwindSafe(|| match get() {
        Some(k) => k.call(method, args),
        None => Err(NOT_STARTED.to_owned()),
    }))
    .unwrap_or_else(|_| Err(format!("2996 {method}: panic")))
}

/// 处理一次本地路径请求; panic 时答 500。
pub(crate) fn serve(method: &str, url: &str, headers: &str) -> LocalResponse {
    catch_unwind(AssertUnwindSafe(|| match get() {
        Some(k) => k.serve(method, url, headers),
        None => local::not_started(),
    }))
    .unwrap_or_else(|_| LocalResponse::empty(500))
}

/// 系统交来的链接。
pub(crate) fn open_url(url: &str) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(k) = get() {
            k.open_url(url);
        }
    }));
}

/// 程序回到前台。
pub(crate) fn resume() {
    let _ = catch_unwind(|| {
        if let Some(k) = get() {
            k.resume();
        }
    });
}

/// 用户点开了本程序发出的通知。
pub(crate) fn notification_activated(action_id: &str) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(k) = get() {
            k.notification_activated(action_id);
        }
    }));
}

/// 原生壳答复宿主请求。
pub(crate) fn host_reply(id: i64, reply: &str) {
    let _ = catch_unwind(AssertUnwindSafe(|| BRIDGE.deliver(id, reply)));
}

#[derive(Debug, thiserror::Error)]
enum BootError {
    #[error("{0}")]
    DataDir(AppError),
    #[error("build async runtime: {0}")]
    Runtime(std::io::Error),
}

fn boot(bridge: &'static Bridge) -> Result<Kernel, BootError> {
    let data_dir = czlmail_core::paths::data_dir().map_err(BootError::DataDir)?;
    logging::init(&data_dir);
    tracing::info!(version = VERSION, "starting mobile core");
    // 平台专属的原生实现要在内核第一次读凭据之前登记。
    platform::install(bridge);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("czl-core")
        .build()
        .map_err(BootError::Runtime)?;
    let app = App::new(AppOptions::new(
        data_dir,
        VERSION.to_owned(),
        Arc::new(NativeEvents { bridge }),
    ));
    app.init_notifier(&czlmail_core::notify::App {
        id: czlmail_core::paths::instance_id(),
        name: "CZL Mail".to_owned(),
        icon: Vec::new(),
    });
    app.set_browser(Arc::new(host::MobileBrowser::new(bridge)));
    let desktop = host::desktop_host(bridge);
    app.set_desktop_host(desktop.clone());

    // Go 版 `CzlStart` 里同步跑完 `startup`: 读配置、开缓存库; 之后会话在后台恢复。
    let restore = app.startup();
    runtime.block_on(async {
        // 提醒登记、推送、界面语言、安装更新的宿主请求; 要在恢复会话之前接上 (会话连上时就要对齐推送)。
        // 同时启动日程提醒轮询 (Go `startup` 里的 `go a.runReminders`)。
        app.attach_mobile(Arc::new(host::NativeRequests::new(bridge)));
        app.restore_sign_ins(restore);
        // 未读角标、在线更新检查 (Android; iOS 由内核跳过)、按设置启动 MCP (手机上内核静默不启动)。
        app.attach_desktop(desktop).await;
    });
    tracing::info!("mobile core started");
    Ok(Kernel { runtime, app })
}

impl Kernel {
    /// 按方法名调界面方法 (Go 版 `CzlCall` → `internal/rpc`)。`args` 是参数数组的 JSON;
    /// 成功返回结果 JSON, 失败返回 `<码> <英文>`, 与 Wails 绑定 reject 的内容相同。
    fn call(&self, method: &str, args: &str) -> Result<String, String> {
        let args = parse_args(method, args).map_err(|err| err.to_string())?;
        let value = self
            .runtime
            .block_on(self.app.call(method, args))
            .map_err(|err| err.to_string())?;
        Ok(value.to_string())
    }

    /// 处理一次本地路径请求 (Go 版 `CzlServe`)。
    fn serve(&self, method: &str, url: &str, headers: &str) -> LocalResponse {
        match local::request(method, url, headers) {
            Some(request) => self.runtime.block_on(self.app.serve(request)),
            None => local::bad_request(),
        }
    }

    /// 系统交来的链接 (`czlmail://`、`mailto:`), 由内核排进打开请求队列 (Go 版 `CzlOpenURL` → `handleArgs`)。
    fn open_url(&self, url: &str) {
        let _guard = self.runtime.enter();
        ShellHooks::handle_args(&*self.app, &[url.to_owned()]);
    }

    /// 程序回到前台 (Go 版 `CzlResume`: 续期推送订阅、笔记立刻同步一轮、重新登记日程提醒)。
    fn resume(&self) {
        let _guard = self.runtime.enter();
        self.app.resume();
    }

    /// 用户点开了本程序发出的通知 (Go 版 `CzlNotificationActivated`)。
    fn notification_activated(&self, action_id: &str) {
        let _guard = self.runtime.enter();
        platform::notification_activated(action_id);
    }
}

/// 参数数组; 空串当作没有参数 (JSON.stringify 不会给出空串, 只防原生壳传空)。
fn parse_args(method: &str, args: &str) -> Result<Vec<Value>, AppError> {
    if args.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(args).map_err(|err| {
        tracing::warn!(%err, method, "arguments must be a JSON array");
        AppError::bad_arguments(method)
    })
}

/// 内核的事件出口: 参数编成 JSON 数组交给原生壳 (Go 版 `emit`)。
struct NativeEvents {
    bridge: &'static Bridge,
}

impl EventSink for NativeEvents {
    fn emit(&self, name: &str, args: Vec<Value>) {
        let args = Value::Array(args).to_string();
        self.bridge.emit(name, &args);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::bridge::tests::bridge_with;

    #[test]
    fn args_must_be_array() {
        assert_eq!(parse_args("X", "").unwrap(), Vec::<Value>::new());
        assert_eq!(
            parse_args("X", r#"[1,"a",null]"#).unwrap(),
            vec![json!(1), json!("a"), Value::Null]
        );
        let err = parse_args("ListEmails", "{}").unwrap_err();
        assert_eq!(err.code, 2998);
    }

    #[test]
    fn events_are_json_arrays() {
        let (bridge, rec) = bridge_with(&[]);
        let sink = NativeEvents { bridge };
        sink.emit("mail:changed", vec![json!("c"), json!({"n": 1})]);
        sink.emit("session:connected", Vec::new());
        let events = rec.events.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![
                ("mail:changed".to_owned(), r#"["c",{"n":1}]"#.to_owned()),
                ("session:connected".to_owned(), "[]".to_owned()),
            ]
        );
    }

    #[test]
    fn not_started_before_boot() {
        // 测试进程里没人启动内核。
        assert!(get().is_none());
        assert_eq!(
            call("GetVersion", "[]").unwrap_err(),
            "2261 core not started"
        );
        assert_eq!(serve("GET", "czl-local://app/czl-blob", "{}").status, 503);
    }
}
