//! Windows toast。
//!
//! AppUserModelID 决定通知归属哪个应用; 操作中心里显示的名字与图标取自
//! `HKCU\Software\Classes\AppUserModelId\<ID>` 下的 DisplayName 与 IconUri, 每次启动都写,
//! 程序换了位置或升级后的旧记录也随之更正。Windows 上不登记 AppUserModelID 的话 toast 根本不会显示 ——
//! 不是报错, 是静默地什么都不发生, 这是最容易踩进去的坑。
//!
//! 与 Go 版 (go-toast) 的差异: go-toast 在本进程注册 COM 激活器 (`CustomActivator` + `CLSID\<guid>\LocalServer32`),
//! 程序没在运行时点通知也能把它拉起并收到 ActionID。这里不用 unsafe, 实现不了 COM 类工厂,
//! 点击经 WinRT 的 `ToastNotification.Activated` 事件在进程内回传: 程序在运行时与 Go 版一致,
//! 程序退出后从操作中心点旧通知不会回传 ActionID。为此登记时删掉 Go 版留下的 `CustomActivator` 与类 ID,
//! 否则 Windows 会按它去拉起一个收不到参数的新进程。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tauri_winrt_notification::{Duration, Toast};
use windows_registry::CURRENT_USER;

use super::appid::{DEFAULT_APP_ID, activator_guid};
use super::error::NotifyError;
use super::{ActivationSlot, App, Callback, Notification};

const APP_MODEL_KEY: &str = r"Software\Classes\AppUserModelId\";
const CLSID_KEY: &str = r"Software\Classes\CLSID\";

/// HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND): 注册表项不存在。
const NOT_FOUND: u32 = 0x8007_0002;

pub(super) struct Platform {
    app_id: String,
    slot: Arc<ActivationSlot>,
}

impl Platform {
    pub(super) fn new(app: &App) -> Result<Self, NotifyError> {
        // 与 Go 版相同: 找不到自己的可执行文件时不登记 (那样的进程也没法被点击唤起)。
        std::env::current_exe().map_err(NotifyError::LocateExecutable)?;
        let mut app = app.clone();
        if app.id.is_empty() {
            app.id = DEFAULT_APP_ID.to_owned();
        }
        let icon_dir = crate::paths::data_dir().ok();
        register_app(&app, icon_dir.as_deref()).map_err(NotifyError::Register)?;
        Ok(Self {
            app_id: app.id,
            slot: Arc::default(),
        })
    }

    pub(super) fn notify(&self, n: &Notification) -> Result<(), NotifyError> {
        let slot = Arc::clone(&self.slot);
        let action = n.action_id.clone();
        Toast::new(&self.app_id)
            .title(&n.title)
            .text1(&n.body)
            .duration(Duration::Short)
            // 点通知本体时事件参数为空 (没有按钮), ActionID 由每条通知自己的回调带着。
            .on_activated(move |_| {
                slot.fire(&action);
                Ok(())
            })
            .show()
            .map_err(NotifyError::Push)
    }

    pub(super) fn on_activated(&self, f: Callback) {
        self.slot.set(f);
    }
}

/// 写入通知上显示的名字与图标, 并清掉 Go 版登记的 COM 唤起 (见模块说明)。
fn register_app(app: &App, icon_dir: Option<&Path>) -> windows_result::Result<()> {
    let key = CURRENT_USER.create(format!("{APP_MODEL_KEY}{}", app.id))?;
    let name = if app.name.is_empty() {
        &app.id
    } else {
        &app.name
    };
    key.set_string("DisplayName", name)?;
    // 图标写不出来只是少个图标, 不影响通知本身。
    if let Some(icon) = icon_dir.and_then(|dir| write_icon(&app.icon, dir)) {
        key.set_string("IconUri", icon.to_string_lossy())?;
    }
    ignore_not_found(key.remove_value("CustomActivator"))?;
    ignore_not_found(CURRENT_USER.remove_tree(format!("{CLSID_KEY}{}", activator_guid(&app.id))))
}

/// 把图标存进数据目录: IconUri 只接受磁盘上的文件。内容没变时不重写。
fn write_icon(png: &[u8], dir: &Path) -> Option<PathBuf> {
    if png.is_empty() {
        return None;
    }
    let path = dir.join("notification-icon.png");
    if std::fs::read(&path).is_ok_and(|old| old == png) {
        return Some(path);
    }
    match std::fs::write(&path, png) {
        Ok(()) => Some(path),
        Err(err) => {
            tracing::debug!(%err, "write notification icon");
            None
        }
    }
}

/// 删掉 [`register_app`] 与 Go 版写进注册表的通知登记。不存在的项不算错。
pub(super) fn unregister(app_id: &str) -> Result<(), NotifyError> {
    let app_id = if app_id.is_empty() {
        DEFAULT_APP_ID
    } else {
        app_id
    };
    let model = ignore_not_found(CURRENT_USER.remove_tree(format!("{APP_MODEL_KEY}{app_id}")));
    let clsid = ignore_not_found(
        CURRENT_USER.remove_tree(format!("{CLSID_KEY}{}", activator_guid(app_id))),
    );
    model.and(clsid).map_err(NotifyError::Register)
}

fn ignore_not_found(result: windows_result::Result<()>) -> windows_result::Result<()> {
    match result {
        Err(err) if err.code().0.cast_unsigned() == NOT_FOUND => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exists(path: &str) -> bool {
        match CURRENT_USER.open(path) {
            Ok(_) => true,
            Err(err) => {
                assert_eq!(err.code().0.cast_unsigned(), NOT_FOUND, "{path}: {err}");
                false
            }
        }
    }

    /// 「删除所有数据」要把通知登记 (显示名、唤起路径) 从注册表里删干净。用测试专用的 ID, 不碰正式版的登记。
    #[test]
    fn unregister_removes_registration() {
        const ID: &str = "net.czl.mail.rust-test-unregister";
        let app = App {
            id: ID.into(),
            name: "test".into(),
            icon: Vec::new(),
        };
        // Go 版留下的 COM 唤起登记: 登记时清掉。
        let clsid = format!("{CLSID_KEY}{}", activator_guid(ID));
        CURRENT_USER
            .create(format!(r"{clsid}\LocalServer32"))
            .unwrap()
            .set_string("", r"C:\nowhere\czlmail.exe")
            .unwrap();
        CURRENT_USER
            .create(format!("{APP_MODEL_KEY}{ID}"))
            .unwrap()
            .set_string("CustomActivator", activator_guid(ID))
            .unwrap();

        register_app(&app, None).unwrap();
        let key = CURRENT_USER.open(format!("{APP_MODEL_KEY}{ID}")).unwrap();
        assert_eq!(key.get_string("DisplayName").unwrap(), "test");
        assert!(key.get_string("CustomActivator").is_err());
        assert!(!exists(&clsid));

        unregister(ID).unwrap();
        for path in [format!("{APP_MODEL_KEY}{ID}"), clsid] {
            assert!(!exists(&path), "{path} still exists");
        }
        // 再删一次: 不存在不算错。
        unregister(ID).unwrap();
    }

    #[test]
    fn icon_written_once() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(write_icon(&[], dir.path()), None);
        let path = write_icon(b"png", dir.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        assert_eq!(write_icon(b"png", dir.path()), Some(path));
    }
}
