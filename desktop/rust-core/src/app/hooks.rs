//! 内核对还没移植 (或属于宿主) 的部分的依赖, 各是一个窄 trait。
//!
//! 钩子都在锁外调用, 实现不能阻塞: 要联网或等待的事自己放到后台任务里做 (Go 里这些调用点都是 `go ...`)。
//! 没有挂上实现时等同 Go 里"没有网盘可同步" (`errNoDriveSync`) 或桌面端没有宿主请求的情形: 只记调试日志。

use std::sync::{Arc, PoisonError, RwLock};

/// 界面的源语言, 词典的 key 就是这种语言的原文。
pub const SOURCE_LOCALE: &str = "zh-CN";

/// 后端自己展示的文案用的词典 (Go 的 `internal/i18n.Catalog`), 词典模块接入前用 [`SourceLocale`]。
pub trait LocaleCatalog: Send + Sync {
    /// 有没有这种语言的词典; 源语言总是有。
    fn has(&self, locale: &str) -> bool;
    /// 按语言翻译原文, `{0}` `{1}` … 换成 `values` 里对应的值, 规则同界面的 `t()`。
    fn translate(&self, locale: &str, source: &str, values: &[&str]) -> String;
}

/// 只有源语言的词典: 原文照样输出, 只替换占位符。
#[derive(Debug, Default, Clone, Copy)]
pub struct SourceLocale;

impl LocaleCatalog for SourceLocale {
    fn has(&self, locale: &str) -> bool {
        locale == SOURCE_LOCALE
    }

    fn translate(&self, _locale: &str, source: &str, values: &[&str]) -> String {
        fill_placeholders(source, values)
    }
}

/// 把 `{N}` 换成第 N 个值; 没有对应值的占位符原样保留。
pub(crate) fn fill_placeholders(template: &str, values: &[&str]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let value = (digits > 0 && after[digits..].starts_with('}'))
            .then(|| after[..digits].parse::<usize>().ok())
            .flatten()
            .and_then(|i| values.get(i));
        match value {
            Some(v) => {
                out.push_str(v);
                rest = &after[digits + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 个人网盘里的同步文件 (Go 的 `drive_sync.go` 及各 `sync*Once`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DriveFile {
    /// `email-templates.json`
    Templates,
    /// `ai-settings.json` (AI、MCP 与日记设置, 含 API Key)
    AiSettings,
    /// `account-settings.json` (账号名与颜色、先后、收藏的文件夹)
    AccountSettings,
    /// `message-tags.json`
    MessageTags,
    /// `sign-ins.json` (附加登录)
    SignIns,
    /// `signatures.json`
    Signatures,
    /// `smart-folders.json`
    SmartFolders,
}

impl DriveFile {
    /// 全部同步文件, 网盘有变化时各合并一次 (Go 的 `syncDriveSoon`)。
    pub(crate) const ALL: [DriveFile; 7] = [
        DriveFile::Templates,
        DriveFile::AiSettings,
        DriveFile::AccountSettings,
        DriveFile::MessageTags,
        DriveFile::SignIns,
        DriveFile::SmartFolders,
        DriveFile::Signatures,
    ];
}

/// 本机改了要同步到服务器的数据时调用 (由会话侧实现)。
/// 网盘同步文件的合并由内核自己做 ([`super::drive_sync`]), 不经这里。
pub(crate) trait ServerHooks: Send + Sync {
    /// 信任或撤销了一个发件人: 在后台写进个人账号的「Trusted Senders」通讯录 (Go 的 `syncTrustToServer`)。
    /// 本机名单已经生效。
    fn trust_changed(&self, address: &str, trusted: bool);
}

/// 宿主 (托盘、移动端原生壳、系统登记) 对设置与语言变化的反应。
pub(crate) trait HostHooks: Send + Sync {
    /// 应用设置保存了: 推送订阅重新对齐、日程提醒重新登记 (Go `SaveSettings` 末尾的
    /// `pushSettingsChanged` 与 `planRemindersSoon`)。未读角标内核自己重算。
    fn settings_saved(&self);
    /// 界面告知了语言 (每次都调, 原生壳刚装好时还没存过); `changed` 为真时语言变了:
    /// 刷新托盘文字、按新文案重新登记提醒、重新登记系统里的处理程序名称。
    fn ui_locale(&self, locale: &str, changed: bool);
}

/// 挂上的钩子。启动后由装载内核的一方设置, 之后很少变。
#[derive(Default)]
pub(crate) struct Hooks {
    server: RwLock<Option<Arc<dyn ServerHooks>>>,
    host: RwLock<Option<Arc<dyn HostHooks>>>,
    /// 网盘同步文件的后台合并与附加登录同步要用的会话能力。
    pub(crate) drive: super::drive_sync::DriveSync,
}

impl Hooks {
    /// `app` 是 App 自己的弱引用: 本机改了同步文件时由这里在后台合并。
    pub(crate) fn new(app: std::sync::Weak<super::App>) -> Self {
        Self {
            drive: super::drive_sync::DriveSync::new(app),
            ..Self::default()
        }
    }

    pub(crate) fn set_server(&self, hooks: Arc<dyn ServerHooks>) {
        *self.server.write().unwrap_or_else(PoisonError::into_inner) = Some(hooks);
    }

    pub(crate) fn set_host(&self, hooks: Arc<dyn HostHooks>) {
        *self.host.write().unwrap_or_else(PoisonError::into_inner) = Some(hooks);
    }

    pub(crate) fn server(&self) -> Option<Arc<dyn ServerHooks>> {
        self.server
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn host(&self) -> Option<Arc<dyn HostHooks>> {
        self.host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 本机改了同步文件里的设置: 稍后在后台与网盘合并 (Go 的 `sync*Soon`), 失败只记日志。
    pub(crate) fn drive_file_changed(&self, file: DriveFile) {
        self.drive.changed(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_by_index() {
        assert_eq!(fill_placeholders("{0} 到期", &["3月1日"]), "3月1日 到期");
        assert_eq!(fill_placeholders("{1}-{0}-{2}", &["a", "b"]), "b-a-{2}");
        assert_eq!(fill_placeholders("{x} {", &[]), "{x} {");
    }
}
