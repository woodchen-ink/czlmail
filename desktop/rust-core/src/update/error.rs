//! 更新的错误。码沿用 Go 版 `api_update.go` 给界面的区段: 2150 检查失败、2153 下载或校验失败、
//! 2154 启动安装失败、2155 macOS 的 .app 所在目录写不进去、2156 Linux 上是系统安装包装的 (程序里换不了)。

use crate::AppError;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// 仓库还没有可用的发布 (或仓库不可访问, 私有仓库 GitHub 回 404)。调用方按「暂无发布版本」处理, 不当错误显示。
    #[error("no published release")]
    NoRelease,
    #[error("check release")]
    Check(#[source] reqwest::Error),
    #[error("check release: HTTP {0}")]
    CheckStatus(u16),
    #[error("decode release")]
    Decode(#[source] serde_json::Error),

    #[error("this release has no installer for this platform")]
    NoAsset,
    #[error("release has no SHA256SUMS; refusing to install an unverified file")]
    NoChecksums,
    #[error("download checksums")]
    Checksums(#[source] reqwest::Error),
    #[error("download checksums: HTTP {0}")]
    ChecksumsStatus(u16),
    #[error("no checksum listed for {0}")]
    ChecksumNotListed(String),
    #[error("download")]
    Download(#[source] reqwest::Error),
    #[error("download: HTTP {0}")]
    DownloadStatus(u16),
    #[error("download: write file")]
    DownloadIo(#[source] std::io::Error),
    #[error("checksum mismatch for {0}")]
    ChecksumMismatch(String),

    /// 本平台没有程序内安装 (Android 由宿主交给系统安装器, iOS 不检查更新)。
    #[error("installing updates is not supported on this platform")]
    InstallUnsupported,
    #[error("start installer")]
    Install(#[source] std::io::Error),
    #[error("unzip update: {0}")]
    Unzip(String),
    #[error("no .app in update archive")]
    NoAppInArchive,
    #[error("not running from an .app bundle")]
    NotAppBundle,
    /// 从 DMG 或下载目录直接运行时会被 App Translocation 挪到只读的随机路径, 替换不了。
    #[error("app is running from a read-only location; move it to Applications first")]
    ReadOnlyLocation,
    /// .app 所在目录当前用户写不进去 (如非管理员装在 /Applications), 新版本已在访达中显示, 需要用户手动拖入。
    #[error("application folder is not writable")]
    AppDirNotWritable,
    /// Linux 上不是以 AppImage 运行 (deb / rpm 装进系统目录, 替换要 root), 下载页已在浏览器里打开, 需要用户自己装。
    #[error("installed from a system package")]
    SystemPackage,
}

impl UpdateError {
    pub fn code(&self) -> u16 {
        match self {
            Self::NoRelease | Self::Check(_) | Self::CheckStatus(_) | Self::Decode(_) => 2150,
            Self::NoAsset
            | Self::NoChecksums
            | Self::Checksums(_)
            | Self::ChecksumsStatus(_)
            | Self::ChecksumNotListed(_)
            | Self::Download(_)
            | Self::DownloadStatus(_)
            | Self::DownloadIo(_)
            | Self::ChecksumMismatch(_) => 2153,
            Self::InstallUnsupported
            | Self::Install(_)
            | Self::Unzip(_)
            | Self::NoAppInArchive
            | Self::NotAppBundle
            | Self::ReadOnlyLocation => 2154,
            Self::AppDirNotWritable => 2155,
            Self::SystemPackage => 2156,
        }
    }

    /// 给界面的固定英文短语: 底层原因 (HTTP 原文、IO 错误) 只进日志。
    fn message(&self) -> &'static str {
        match self {
            Self::NoRelease => "no published release",
            Self::Check(_) | Self::CheckStatus(_) | Self::Decode(_) => "check release failed",
            Self::NoAsset => "this release has no installer for this platform",
            Self::NoChecksums => {
                "release has no SHA256SUMS; refusing to install an unverified file"
            }
            Self::Checksums(_) | Self::ChecksumsStatus(_) => "download checksums failed",
            Self::ChecksumNotListed(_) => "no checksum listed for the installer",
            Self::Download(_) | Self::DownloadStatus(_) | Self::DownloadIo(_) => "download failed",
            Self::ChecksumMismatch(_) => "checksum mismatch",
            Self::InstallUnsupported => "installing updates is not supported on this platform",
            Self::Install(_) | Self::Unzip(_) | Self::NoAppInArchive => "start installer failed",
            Self::NotAppBundle => "not running from an .app bundle",
            Self::ReadOnlyLocation => {
                "app is running from a read-only location; move it to Applications first"
            }
            Self::AppDirNotWritable => {
                "the app folder is not writable; the new version was revealed in Finder, drag it into Applications"
            }
            Self::SystemPackage => {
                "installed from a system package; the download page was opened, install the new package from there"
            }
        }
    }
}

impl From<UpdateError> for AppError {
    fn from(err: UpdateError) -> Self {
        tracing::warn!(error = %err, source = ?std::error::Error::source(&err), "update");
        AppError::new(err.code(), err.message())
    }
}
