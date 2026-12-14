//! 数据目录。位置与 Go 版一致, 升级后沿用原有的缓存库与配置。

use std::path::PathBuf;

use crate::{AppError, AppResult};

/// 开发实例名: 设了 `CZLMAIL_INSTANCE` 时使用独立的数据目录、钥匙串服务名与单实例标识,
/// 可与已安装的正式版同时运行。
pub fn instance_name() -> Option<String> {
    std::env::var("CZLMAIL_INSTANCE")
        .ok()
        .filter(|v| !v.is_empty())
}

/// 单实例锁、通知登记与 macOS LaunchAgent 的标识。
pub fn instance_id() -> String {
    match instance_name() {
        Some(name) => format!("net.czl.mail.{name}"),
        None => "net.czl.mail".to_owned(),
    }
}

/// 用户配置目录下的目录名, 也是钥匙串服务名。
pub fn dir_name() -> String {
    match instance_name() {
        Some(name) => format!("czlmail-{name}"),
        None => "czlmail".to_owned(),
    }
}

/// 数据目录 (`%APPDATA%\czlmail` 等), 不存在时创建。
pub fn data_dir() -> AppResult<PathBuf> {
    let base = dirs::config_dir().ok_or_else(|| AppError::new(2010, "locate user config dir"))?;
    let dir = base.join(dir_name());
    std::fs::create_dir_all(&dir).map_err(|err| {
        tracing::error!(%err, dir = %dir.display(), "create data dir");
        AppError::new(2011, "create data dir")
    })?;
    Ok(dir)
}
