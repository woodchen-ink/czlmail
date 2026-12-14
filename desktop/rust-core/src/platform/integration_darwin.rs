//! macOS 系统集成: 开机自启 (LaunchAgent)、默认邮件与日历应用 (LaunchServices)。
//!
//! 协议与 .ics 的声明在 `build/darwin/Info.plist`。与 Windows 不同, macOS 允许程序
//! 直接把自己设为默认处理程序, 所以「设为默认」一步完成, 不用跳系统设置。
//!
//! **本文件只在 macOS 上编译**, 在 Windows 上写成, 由 Mac 上的构建验证。

use std::path::PathBuf;

use czlmail_platform_ffi::launch_services;

use super::{PlatformError, launch_agent};

pub const INTEGRATION_SUPPORTED: bool = true;

/// 本机的系统集成。
#[derive(Debug)]
pub struct Integration {
    exe: Option<PathBuf>,
    /// LaunchAgent 文件; 找不到用户主目录时为 None。
    launch_agent: Option<PathBuf>,
    instance_id: String,
}

impl Integration {
    pub fn app() -> Self {
        let instance_id = crate::paths::instance_id();
        Self {
            exe: super::exe_path().ok(),
            launch_agent: dirs::home_dir()
                .map(|home| launch_agent::launch_agent_path(&home, &instance_id)),
            instance_id,
        }
    }

    fn exe(&self) -> Option<String> {
        self.exe.as_ref().map(|p| p.to_string_lossy().into_owned())
    }

    pub fn autostart_enabled(&self) -> bool {
        match (&self.launch_agent, self.exe()) {
            (Some(path), Some(exe)) => launch_agent::enabled(path, &exe),
            _ => false,
        }
    }

    pub fn set_autostart(&self, on: bool) -> Result<(), PlatformError> {
        let missing = |what: &str| {
            PlatformError::Integration(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                what.to_owned(),
            ))
        };
        let path = self
            .launch_agent
            .as_ref()
            .ok_or_else(|| missing("locate home dir"))?;
        if !on {
            return launch_agent::set(path, "", &self.instance_id, false);
        }
        let exe = self.exe().ok_or_else(|| missing("locate executable"))?;
        launch_agent::set(path, &exe, &self.instance_id, true)
    }

    /// 让 LaunchServices 登记本程序的协议与文件类型。每次启动执行, 程序挪位置后自动更新。
    /// 说明文字来自 Info.plist, 用不到 `t`。
    pub fn register_handlers(&self, _t: &dyn Fn(&str) -> String) -> Result<(), PlatformError> {
        if launch_services::main_bundle_id().is_none() {
            return Ok(());
        }
        launch_services::register_main_bundle().map_err(PlatformError::RegisterLaunchServices)
    }

    fn is_default(&self, calendar: bool) -> bool {
        launch_services::main_bundle_id()
            .is_some_and(|id| launch_services::is_default_handler(calendar, &id))
    }

    pub fn is_default_mail(&self) -> bool {
        self.is_default(false)
    }

    pub fn is_default_calendar(&self) -> bool {
        self.is_default(true)
    }

    /// macOS 上不判断: .eml 的默认程序由用户在访达「显示简介」里选, 「设为默认」也不改它 (不抢「邮件」)。
    pub fn is_default_eml(&self) -> bool {
        false
    }

    /// 在 macOS 上直接把本程序设为 mailto、webcal 与 .ics 的默认处理程序。
    pub fn open_default_apps_settings(&self) -> Result<(), PlatformError> {
        let id = launch_services::main_bundle_id().ok_or(PlatformError::NotBundled)?;
        launch_services::set_default_handlers(&id).map_err(PlatformError::SetDefaultHandlers)
    }

    /// 协议声明随 .app 包一起删除, 无需处理。
    pub fn unregister_handlers(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}
