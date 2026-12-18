//! 检查并安装新版本。
//!
//! 版本来源是 GitHub Releases: CI 按 tag 构建安装包并附带 SHA256SUMS。
//! 下载后必须校验哈希才会运行安装包 —— 自更新是以用户权限执行一个从网上拉下来的程序,
//! 没有校验就等于给中间人留了一个任意代码执行的口子。
//!
//! 与安装包形态有关的假设 (文件名、安装程序参数、macOS 的 zip 包) 都在 [`package`] 子模块里。

mod download;
mod error;
#[cfg(target_os = "linux")]
mod install_linux;
#[cfg(target_os = "macos")]
mod install_macos;
mod package;
mod release;
mod version;

pub use download::download;
pub use error::UpdateError;
pub use package::{ANDROID_ASSET, asset_name, install, manual_install_only};
pub use release::{CHECKSUM_ASSET, REPO, Release, latest};
pub use version::newer;
