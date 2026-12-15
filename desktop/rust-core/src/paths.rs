//! 数据目录。位置与 Go 版一致, 升级后沿用原有的缓存库与配置。

use std::path::{Path, PathBuf};

use crate::{AppError, AppResult};

/// 构建时可注入的默认实例名 (环境变量 `CZLMAIL_DEFAULT_INSTANCE`): 测试构建双击启动时没有 shell 环境,
/// 靠它与日常使用的正式版隔离。对应 Go 版用 ldflags 注入的 `defaultInstance`。
const BUILD_INSTANCE: Option<&str> = option_env!("CZLMAIL_DEFAULT_INSTANCE");

/// 开发实例名: 设了 `CZLMAIL_INSTANCE` 时使用独立的数据目录、钥匙串服务名与单实例标识,
/// 可与已安装的正式版同时运行。没设时取构建注入的默认实例名。
pub fn instance_name() -> Option<String> {
    resolve_instance(std::env::var("CZLMAIL_INSTANCE").ok(), BUILD_INSTANCE)
}

/// 显式设置的实例名优先于构建默认; 空串视同没设。
fn resolve_instance(env: Option<String>, build_default: Option<&str>) -> Option<String> {
    env.filter(|v| !v.is_empty())
        .or_else(|| build_default.filter(|v| !v.is_empty()).map(str::to_owned))
}

/// 单实例锁、通知登记与 macOS LaunchAgent 的标识。
pub fn instance_id() -> String {
    instance_id_for(instance_name().as_deref())
}

fn instance_id_for(instance: Option<&str>) -> String {
    match instance {
        Some(name) => format!("net.czl.mail.{name}"),
        None => "net.czl.mail".to_owned(),
    }
}

/// 用户配置目录下的目录名, 也是钥匙串服务名。设置了实例名的开发实例用独立目录,
/// 缓存库、配置、日志、MCP 连接信息都与正式版分开, 测试不会影响日常使用的数据。
pub fn dir_name() -> String {
    dir_name_for(instance_name().as_deref())
}

fn dir_name_for(instance: Option<&str>) -> String {
    match instance {
        Some(name) => format!("czlmail-{name}"),
        None => "czlmail".to_owned(),
    }
}

/// 数据目录 (`%APPDATA%\czlmail` 等), 不存在时创建。
pub fn data_dir() -> AppResult<PathBuf> {
    let base = dirs::config_dir().ok_or_else(|| AppError::new(2010, "locate user config dir"))?;
    let dir = base.join(dir_name());
    create_private_dir(&dir).map_err(|err| {
        tracing::error!(%err, dir = %dir.display(), "create data dir");
        AppError::new(2011, "create data dir")
    })?;
    Ok(dir)
}

/// 建目录, Unix 上权限 0700 (与 Go 版 `os.MkdirAll(dir, 0o700)` 相同): 目录里有邮件缓存。
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// 连接配置 `config.json` 的位置。
pub fn config_path() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("config.json"))
}

/// 缓存数据库的位置。
pub fn database_path() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("cache.db"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 对应 Go 的 TestBuildInstanceKeepsDoubleClickIsolated: 没有 shell 环境时构建默认仍隔离,
    /// 显式设置的实例名优先, 两者都没有时是日常使用的正式版。
    #[test]
    fn build_instance_keeps_double_click_isolated() {
        let build = resolve_instance(Some(String::new()), Some("notes-test"));
        assert_eq!(dir_name_for(build.as_deref()), "czlmail-notes-test");
        assert_eq!(instance_id_for(build.as_deref()), "net.czl.mail.notes-test");

        let explicit = resolve_instance(Some("other-test".to_owned()), Some("notes-test"));
        assert_eq!(dir_name_for(explicit.as_deref()), "czlmail-other-test");

        let daily = resolve_instance(Some(String::new()), None);
        assert_eq!(dir_name_for(daily.as_deref()), "czlmail");
        assert_eq!(instance_id_for(daily.as_deref()), "net.czl.mail");
        assert_eq!(resolve_instance(None, Some("")), None);
    }
}
