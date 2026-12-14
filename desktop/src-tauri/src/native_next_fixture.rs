//! Hooks the optional boundary into Tauri lifecycle only, not into IPC.
use czlmail_preview::offline_fixture_host::{FixtureRegistration, WINDOW};
use std::{io, sync::Mutex};
use tauri::{Builder, Manager, WindowEvent, Wry, webview::PageLoadEvent};

struct NextFixture(Mutex<FixtureRegistration>);

fn invalidate<T: Manager<Wry>>(manager: &T) {
    if let Some(state) = manager.try_state::<NextFixture>()
        && let Ok(mut fixture) = state.0.lock()
    {
        fixture.invalidate();
    }
}

pub fn attach_disabled_boundary(builder: Builder<Wry>) -> io::Result<Builder<Wry>> {
    let fixture = FixtureRegistration::shipped().map_err(io::Error::other)?;
    if fixture.enabled() {
        // Fail closed even if a future patch supplies an embed before adding
        // a dedicated immutable protocol and per-request frame proof.
        return Err(io::Error::other("offline fixture transport is not registered"));
    }
    Ok(builder
        .manage(NextFixture(Mutex::new(fixture)))
        .plugin(
            tauri::plugin::Builder::new("offline-next-boundary")
                .on_navigation(|view, _url| view.label() != WINDOW)
                .on_page_load(|view, payload| {
                    if view.label() == WINDOW && matches!(payload.event(), PageLoadEvent::Started) {
                        invalidate(view.app_handle());
                    }
                })
                .build(),
        )
        .on_window_event(|window, event| {
            if window.label() == WINDOW
                && matches!(event, WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed)
            {
                invalidate(window.app_handle());
            }
        }))
}
