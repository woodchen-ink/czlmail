//! 桌面壳: 把内核装进 Tauri。只做组装, 业务都在 `czlmail-core`。

mod bridge;
mod logging;

use std::sync::Arc;

use czlmail_core::{App, AppOptions};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// 构建时由发版脚本注入 (git tag), 本地构建为 `dev`。
const VERSION: &str = match option_env!("CZLMAIL_VERSION") {
    Some(version) => version,
    None => "dev",
};

pub fn run() {
    logging::init();
    let outcome = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            bridge::czl_call,
            bridge::czl_window,
            bridge::czl_open_url
        ])
        .setup(|app| {
            let data_dir = czlmail_core::paths::data_dir()?;
            let core = App::new(AppOptions::new(
                data_dir,
                VERSION.to_owned(),
                Arc::new(bridge::WebviewEvents::new(app.handle().clone())),
            ));
            // 读配置、开缓存库放在窗口之外; 界面查会话状态时会等它就绪。要恢复的会话等接上同步器后再连。
            let starting = Arc::clone(&core);
            tauri::async_runtime::spawn_blocking(move || {
                starting.startup();
            });
            app.manage(core);
            // 窗口在这里建而不写进配置: 绑定脚本要赶在页面脚本之前注入。
            WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("CZL Mail")
                .inner_size(1280.0, 820.0)
                .min_inner_size(380.0, 480.0)
                .initialization_script(bridge::BOOT_SCRIPT)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(err) = outcome {
        tracing::error!(%err, "tauri runtime exited with an error");
        std::process::exit(1);
    }
}
