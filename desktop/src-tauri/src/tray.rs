//! 托盘 (Windows) / 菜单栏图标 (macOS)。
//!
//! 关闭窗口只是隐藏, 邮件客户端要常驻才能实时收信与弹通知; 托盘是用户找回窗口与真正退出的入口。
//! Windows: 左键恢复窗口, 右键菜单「打开 / 退出」; 有未读时内核换上带角标的图标。
//! macOS: 点击出菜单, 未读数显示在图标右侧与 Dock 角标, 图标本身是模板图不换。
//! Linux 暂无托盘 (见 [`crate::window::HIDE_ON_CLOSE`])。

use std::sync::Mutex;

use tauri::{
    AppHandle, WebviewWindow, Wry,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{TrayIcon, TrayIconBuilder},
};

use crate::window;

const TRAY_ID: &str = "main";
const MENU_OPEN: &str = "open";
const MENU_QUIT: &str = "quit";
const TOOLTIP: &str = "CZL Mail";

/// Windows 托盘图标: 小尺寸符号的多帧 ico (16 / 20 / 24 / 32, 覆盖 100%-200% 缩放)。
#[cfg(windows)]
const DEFAULT_ICON: &[u8] = include_bytes!("../../build/tray/tray.ico");
/// macOS 菜单栏的模板图 (2x)。
#[cfg(not(windows))]
const DEFAULT_ICON: &[u8] = include_bytes!("../../build/tray/menubar@2x.png");

struct Parts {
    icon: TrayIcon<Wry>,
    open: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

/// 托盘就绪前为空; 锁同时保护建菜单与改文字。
#[derive(Default)]
pub(crate) struct Tray {
    parts: Mutex<Option<Parts>>,
}

impl Tray {
    /// 建托盘。菜单文字先用中文, 内核恢复界面语言后经 [`Tray::set_labels`] 改掉。
    pub(crate) fn install(&self, app: &AppHandle<Wry>) -> tauri::Result<()> {
        let open = MenuItem::with_id(app, MENU_OPEN, "打开 CZL Mail", true, None::<&str>)?;
        let quit = MenuItem::with_id(app, MENU_QUIT, "退出 CZL Mail", true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let menu = Menu::with_items(app, &[&open, &separator, &quit])?;
        let mut builder = TrayIconBuilder::with_id(TRAY_ID)
            .tooltip(TOOLTIP)
            .menu(&menu)
            // Windows 左键恢复窗口、右键出菜单; macOS 菜单栏图标点一下就出菜单。
            .show_menu_on_left_click(cfg!(target_os = "macos"))
            .on_menu_event(|app, event| match event.id().as_ref() {
                MENU_OPEN => window::show(app),
                MENU_QUIT => app.exit(0),
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                if cfg!(windows)
                    && let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                {
                    window::show(tray.app_handle());
                }
            });
        if let Some(image) = icon_image(app, DEFAULT_ICON) {
            // macOS 菜单栏图标是模板图, 随系统明暗变色。
            builder = if cfg!(target_os = "macos") {
                builder.icon_templated(image)
            } else {
                builder.icon(image)
            };
        }
        let icon = builder.build(app)?;
        if let Ok(mut parts) = self.parts.lock() {
            *parts = Some(Parts { icon, open, quit });
        }
        Ok(())
    }

    /// 换托盘图标; `None` 换回默认。macOS 的菜单栏图标是模板图, 不换 (未读数见 [`Tray::set_unread`])。
    pub(crate) fn set_icon(&self, app: &AppHandle<Wry>, bytes: Option<&[u8]>) {
        if cfg!(target_os = "macos") {
            return;
        }
        let Some(image) = icon_image(app, bytes.unwrap_or(DEFAULT_ICON)) else {
            return;
        };
        self.with(|parts| {
            if let Err(err) = parts.icon.set_icon(Some(image)) {
                tracing::warn!(%err, "set tray icon");
            }
        });
    }

    pub(crate) fn set_tooltip(&self, text: &str) {
        self.with(|parts| {
            let _ = parts.icon.set_tooltip(Some(text));
        });
    }

    pub(crate) fn set_labels(&self, open: &str, quit: &str) {
        self.with(|parts| {
            let _ = parts.open.set_text(open);
            let _ = parts.quit.set_text(quit);
        });
    }

    /// macOS: 未读数显示在菜单栏图标右侧与 Dock 角标。其它平台的角标画在图标里, 忽略。
    pub(crate) fn set_unread(&self, window: Option<&WebviewWindow<Wry>>, count: u32) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let label = (count > 0).then(|| count.to_string());
        self.with(|parts| {
            let _ = parts.icon.set_title(label.as_deref());
        });
        if let Some(window) = window {
            let _ = window.set_badge_count((count > 0).then_some(i64::from(count)));
        }
    }

    fn with(&self, f: impl FnOnce(&Parts)) {
        if let Ok(parts) = self.parts.lock()
            && let Some(parts) = parts.as_ref()
        {
            f(parts);
        }
    }
}

/// 解出托盘用的图。ICO 按主显示器的缩放挑最合适的一帧 (系统小图标 16px × 缩放),
/// 不交给解码器挑: 它总是取最大的一帧, 100% 缩放下 32px 缩成 16px 会糊掉专门画的小尺寸符号。
fn icon_image(app: &AppHandle<Wry>, bytes: &[u8]) -> Option<Image<'static>> {
    let scale = app
        .primary_monitor()
        .ok()
        .flatten()
        .map_or(1.0, |monitor| monitor.scale_factor());
    let wanted = (16.0 * scale).round().clamp(16.0, 256.0) as u32;
    let frame = ico_frame(bytes, wanted).unwrap_or(bytes);
    Image::from_bytes(frame)
        .inspect_err(|err| tracing::warn!(%err, "decode tray icon"))
        .ok()
}

/// 从内嵌 PNG 的 ICO 里取不小于 `wanted` 的最小一帧, 都比它小就取最大的。
/// 不是 ICO、或挑中的帧不是 PNG 时返回 `None`, 由调用方按整个文件解码。
fn ico_frame(ico: &[u8], wanted: u32) -> Option<&[u8]> {
    let header = ico.get(..6)?;
    if header[..4] != [0, 0, 1, 0] {
        return None;
    }
    let count = usize::from(u16::from_le_bytes([header[4], header[5]]));
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let entry = ico.get(6 + i * 16..6 + (i + 1) * 16)?;
        // 宽度 0 表示 256。
        let size = match entry[0] {
            0 => 256,
            px => u32::from(px),
        };
        let len = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        frames.push((size, ico.get(start..end)?));
    }
    let pick = frames
        .iter()
        .filter(|(size, _)| *size >= wanted)
        .min_by_key(|(size, _)| *size)
        .or_else(|| frames.iter().max_by_key(|(size, _)| *size))?;
    pick.1.starts_with(b"\x89PNG").then_some(pick.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAY_ICO: &[u8] = include_bytes!("../../build/tray/tray.ico");

    fn png_width(png: &[u8]) -> u32 {
        u32::from_be_bytes([png[16], png[17], png[18], png[19]])
    }

    #[test]
    fn picks_the_frame_for_the_scale() {
        assert_eq!(png_width(ico_frame(TRAY_ICO, 16).unwrap()), 16);
        assert_eq!(png_width(ico_frame(TRAY_ICO, 20).unwrap()), 20);
        assert_eq!(png_width(ico_frame(TRAY_ICO, 18).unwrap()), 20);
        assert_eq!(png_width(ico_frame(TRAY_ICO, 32).unwrap()), 32);
        // 比所有帧都大时取最大的。
        assert_eq!(png_width(ico_frame(TRAY_ICO, 48).unwrap()), 32);
    }

    #[test]
    fn not_an_ico() {
        assert_eq!(ico_frame(b"\x89PNG\r\n\x1a\n", 16), None);
        assert_eq!(ico_frame(&[0, 0, 1, 0, 1], 16), None);
        // 目录项指到文件外面。
        let mut broken = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
        broken.extend_from_slice(&100u32.to_le_bytes());
        broken.extend_from_slice(&22u32.to_le_bytes());
        assert_eq!(ico_frame(&broken, 16), None);
    }
}
