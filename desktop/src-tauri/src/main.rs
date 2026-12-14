#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod native_page_lifecycle;
#[cfg(feature = "offline-next-host")]
mod native_next_fixture;

use czlmail_preview::{Preview, Request, page_lifecycle::is_home};
use native_page_lifecycle::NativeWatchdog;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::{Manager, State, WebviewWindow, WindowEvent, webview::PageLoadEvent};

type Shared = Arc<Mutex<Preview>>;
struct Lifecycle(Option<Arc<NativeWatchdog>>);

#[tauri::command]
async fn mail_preview(
    window: WebviewWindow,
    preview: State<'_, Shared>,
    lifecycle: State<'_, Lifecycle>,
    request: Request,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("2251 unknown preview window".to_owned());
    }
    if let Some(lifecycle) = &lifecycle.0 {
        lifecycle.on_report(&window, &request);
    }
    let state = Arc::clone(preview.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let guard = state
            .lock()
            .map_err(|_| "1001 preview unavailable".to_owned())?;
        guard.dispatch(request).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "1003 preview interrupted".to_owned())?
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let model: Shared = Arc::new(Mutex::new(Preview::synthetic()?));
    // One explicit synthetic-only flag; the existing default and assets stay put.
    let enabled = std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--offline-watchdog");
    let lifecycle = enabled.then(|| Arc::new(NativeWatchdog::new()));

    let builder = tauri::Builder::default();
    #[cfg(feature = "offline-next-host")]
    let builder = native_next_fixture::attach_disabled_boundary(builder)?;

    builder
        .manage(model)
        .manage(Lifecycle(lifecycle.clone()))
        .plugin(
            tauri::plugin::Builder::new("offline-home")
                .on_navigation(move |view, url| {
                    !enabled || view.label() != "main" || is_home(url.as_str())
                })
                .build(),
        )
        .on_page_load(|view, payload| {
            if view.label() != "main" {
                return;
            }
            let app = view.app_handle();
            let Some(state) = app.try_state::<Lifecycle>() else {
                return;
            };
            let Some(lifecycle) = &state.0 else {
                return;
            };
            let url = payload.url().as_str();
            if matches!(payload.event(), PageLoadEvent::Started) {
                lifecycle.started(url);
            } else if matches!(payload.event(), PageLoadEvent::Finished)
                && let Some(window) = app.get_webview_window("main")
            {
                lifecycle.finished(window, url);
            }
        })
        .on_window_event(move |window, event| {
            if window.label() == "main"
                && matches!(
                    event,
                    WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
                )
                && let Some(lifecycle) = &lifecycle
            {
                lifecycle.closed();
            }
        })
        .invoke_handler(tauri::generate_handler![mail_preview])
        .run(tauri::generate_context!())?;
    Ok(())
}
