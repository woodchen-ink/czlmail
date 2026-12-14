//! 其它平台 (Linux、iOS、Android) 暂不支持开机自启与默认应用登记。

use super::PlatformError;

pub const INTEGRATION_SUPPORTED: bool = false;

#[derive(Debug)]
pub struct Integration;

impl Integration {
    pub fn app() -> Self {
        Self
    }

    pub fn autostart_enabled(&self) -> bool {
        false
    }

    pub fn set_autostart(&self, _on: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    pub fn register_handlers(&self, _t: &dyn Fn(&str) -> String) -> Result<(), PlatformError> {
        Ok(())
    }

    pub fn is_default_mail(&self) -> bool {
        false
    }

    pub fn is_default_calendar(&self) -> bool {
        false
    }

    pub fn is_default_eml(&self) -> bool {
        false
    }

    pub fn open_default_apps_settings(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    pub fn unregister_handlers(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}
