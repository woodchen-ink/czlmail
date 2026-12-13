#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use czlmail_preview::{Preview, Request};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::{State, WebviewWindow};

type Shared = Arc<Mutex<Preview>>;

#[tauri::command]
async fn mail_preview(
    window: WebviewWindow,
    preview: State<'_, Shared>,
    request: Request,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("2251 unknown preview window".to_owned());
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
    tauri::Builder::default()
        .manage(model)
        .invoke_handler(tauri::generate_handler![mail_preview])
        .run(tauri::generate_context!())?;
    Ok(())
}
