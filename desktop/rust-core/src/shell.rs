//! 内核与桌面壳之间的接口。
//!
//! - [`DesktopHost`] 是壳提供给内核的宿主能力: 唤出窗口、退出、托盘、文件对话框、
//!   用系统浏览器打开链接 (对应 Go 版 `host.go` 列出的宿主方法与 `tray*.go`)。
//! - [`ShellHooks`] 是内核提供给壳的入口: 命令行 / 深链 / 文件打开参数 (Go 版 `handleArgs`)。
//!
//! 内核不依赖窗口框架, 只认这两个 trait; 移动端的原生壳以后实现同一套。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 对话框里的一类文件, `pattern` 形如 `*.eml;*.zip` (同 Go 版 `fileFilter`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFilter {
    pub name: String,
    pub pattern: String,
}

/// 一次文件选择或保存 (同 Go 版 `fileDialog`)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDialog {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_filename: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<FileFilter>,
}

impl FileFilter {
    /// `*.eml;*.zip` 拆成不带 `*.` 的扩展名 (`eml`、`zip`); `*` / `*.*` 这类通配不算扩展名。
    pub fn extensions(&self) -> Vec<String> {
        self.pattern
            .split(';')
            .filter_map(|part| part.trim().strip_prefix("*."))
            .filter(|ext| !ext.is_empty() && *ext != "*")
            .map(str::to_owned)
            .collect()
    }
}

/// 对话框打不开 (用户取消不算错误, 返回 `None` / 空列表)。
///
/// 带着给界面的报错: 桌面壳一律是 2993; 移动端原生壳有自己的码 (2263 选择结果读不懂、2264 找不到保存目录、
/// 2267 选择器不可用、2270 Android 不能选文件夹), 与 Go 版一样原样交给界面。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DialogError(pub crate::AppError);

impl DialogError {
    /// 宿主没给出原因的失败 (2993)。
    pub fn failed() -> Self {
        Self(crate::AppError::new(2993, "open dialog failed"))
    }
}

impl Default for DialogError {
    fn default() -> Self {
        Self::failed()
    }
}

impl From<crate::AppError> for DialogError {
    fn from(err: crate::AppError) -> Self {
        Self(err)
    }
}

impl From<DialogError> for crate::AppError {
    fn from(err: DialogError) -> Self {
        err.0
    }
}

/// 壳提供给内核的宿主能力。实现不能阻塞调用方太久: 同步方法只投递到界面线程就返回。
#[async_trait::async_trait]
pub trait DesktopHost: Send + Sync {
    /// 恢复被隐藏或最小化的主窗口并抢到前台 (Go 版 `showWindow`)。
    fn show_window(&self);
    /// 退出程序 (托盘「退出」、删除全部数据后)。
    fn quit(&self);
    /// 主页面导航回应用首页 (Go 版 `reloadWindow`)。
    fn reload_window(&self);
    /// 用系统浏览器打开链接。调用方先校验地址 (同 Go 版 `openURL` 的约定)。
    fn open_url(&self, url: &str);

    /// 托盘图标。`None` 换回默认图标; 字节是 PNG 或 ICO (Go 版 `badgeIcon` 生成的单帧 ICO)。
    fn set_tray_icon(&self, icon: Option<Vec<u8>>);
    /// 托盘悬停提示。
    fn set_tray_tooltip(&self, text: &str);
    /// 托盘菜单两项的文字 (界面换语言时)。
    fn set_tray_menu_labels(&self, open: &str, quit: &str);
    /// macOS 菜单栏图标旁与 Dock 图标上的未读数; 0 表示不显示。其它平台忽略 (角标画在图标里)。
    fn set_unread_badge(&self, count: u32);

    async fn save_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError>;
    async fn open_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError>;
    async fn open_files_dialog(&self, dialog: FileDialog) -> Result<Vec<PathBuf>, DialogError>;
    async fn open_directory_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Option<PathBuf>, DialogError>;
}

/// 内核提供给壳的入口。
pub trait ShellHooks: Send + Sync {
    /// 处理启动参数或再次启动时转来的参数 (mailto / webcal / `czlmail://` 链接、.eml / .ics 文件)。
    /// 认出了要打开的东西返回 `true` (由内核排进打开请求队列并唤出窗口), 否则返回 `false`,
    /// 再次启动时壳就只唤出窗口。同 Go 版 `handleArgs`。
    fn handle_args(&self, args: &[String]) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_extensions() {
        let filter = FileFilter {
            name: "Mail".to_owned(),
            pattern: "*.eml; *.zip;*.*;*".to_owned(),
        };
        assert_eq!(filter.extensions(), vec!["eml", "zip"]);
    }

    #[test]
    fn dialog_json_matches_go_tags() {
        let dialog: FileDialog = serde_json::from_str(r#"{"title":"Import"}"#).unwrap();
        assert_eq!(dialog.title, "Import");
        assert!(dialog.filters.is_empty());
        let json = serde_json::to_value(FileDialog {
            title: "Save".to_owned(),
            default_filename: "a.eml".to_owned(),
            filters: vec![FileFilter {
                name: "Mail".to_owned(),
                pattern: "*.eml".to_owned(),
            }],
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"title":"Save","defaultFilename":"a.eml","filters":[{"name":"Mail","pattern":"*.eml"}]})
        );
    }
}
