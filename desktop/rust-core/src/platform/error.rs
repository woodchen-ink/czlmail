use crate::AppError;

/// 系统集成的错误。2170–2174 与 Go 版相同; Go 版直接返回系统错误、不带码的几处
/// (写注册表 / LaunchAgent、用系统程序打开、在文件夹中显示) 新编 2179 / 2241 / 2242。
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("not supported on this platform")]
    Unsupported,
    #[error("CZL Mail is not running from its .app bundle")]
    NotBundled,
    #[error("move CZL Mail into the Applications folder before turning on launch at login")]
    Translocated,
    #[error("register with LaunchServices: OSStatus {0}")]
    RegisterLaunchServices(i32),
    #[error("set default handlers: OSStatus {0}")]
    SetDefaultHandlers(i32),
    /// 写注册表、写 LaunchAgent 文件或找不到本程序的可执行文件。
    #[error("update system integration")]
    Integration(#[source] std::io::Error),
    #[error("open with system app")]
    Open(#[source] std::io::Error),
    #[error("show in folder")]
    Reveal(#[source] std::io::Error),
    /// 移动端: 原生壳还没有登记打开文件的回调。
    #[error("native shell not ready")]
    NativeOpenerMissing,
}

impl PlatformError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Unsupported => 2170,
            Self::NotBundled => 2171,
            Self::Translocated => 2172,
            Self::RegisterLaunchServices(_) => 2173,
            Self::SetDefaultHandlers(_) => 2174,
            Self::Integration(_) => 2179,
            Self::Open(_) => 2241,
            Self::Reveal(_) => 2242,
            Self::NativeOpenerMissing => 2261,
        }
    }
}

impl From<PlatformError> for AppError {
    fn from(err: PlatformError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::error!(error = %err, %cause, "platform");
        }
        AppError::new(err.code(), err.to_string())
    }
}
