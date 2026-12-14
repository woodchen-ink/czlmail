//! Windows 系统集成: 开机自启、注册为邮件 (mailto: / .eml) 与日历 (.ics / webcal:) 应用。
//!
//! 全部写在 HKCU, 不需要管理员权限。Windows 10 起程序不能自己把自己设为默认应用,
//! 只能登记"能处理哪些协议与文件", 再打开系统的默认应用设置页由用户确认。

use std::path::PathBuf;

use super::registry::Hive;
use super::{BACKGROUND_FLAG, LINK_SCHEME, PlatformError, open_path};

pub const INTEGRATION_SUPPORTED: bool = true;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_REG_NAME: &str = "CZL Mail";
const CAPABILITY_KEY: &str = r"Software\Clients\Mail\CZL Mail\Capabilities";
const PROG_MAILTO: &str = "CZLMail.mailto";
const PROG_ICS: &str = "CZLMail.ics";
const PROG_EML: &str = "CZLMail.eml";
const PROG_WEBCAL: &str = "CZLMail.webcal";
/// 直接以协议名作为类名: 自有协议不需要用户在默认应用里确认。
const PROG_LINK: &str = LINK_SCHEME;

/// 本机的系统集成。程序里用 [`Integration::app`], 测试换成独立的注册表根与假的程序路径。
#[derive(Debug)]
pub struct Integration {
    /// 本程序的可执行文件; 找不到时为 None, 需要它的操作报错。
    exe: Option<PathBuf>,
    hive: Hive,
}

impl Integration {
    pub fn app() -> Self {
        Self {
            exe: super::exe_path().ok(),
            hive: Hive::current_user(),
        }
    }

    #[cfg(test)]
    pub(super) fn with(exe: &str, hive: Hive) -> Self {
        Self {
            exe: Some(PathBuf::from(exe)),
            hive,
        }
    }

    fn exe(&self) -> Result<String, PlatformError> {
        self.exe
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| {
                PlatformError::Integration(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "locate executable",
                ))
            })
    }

    pub fn autostart_enabled(&self) -> bool {
        let Some(value) = self.hive.get_string(RUN_KEY, APP_REG_NAME) else {
            return false;
        };
        // 程序挪了位置 (重装到别处) 时旧记录指向不存在的路径, 视为未开启。
        match self.exe() {
            Ok(exe) => !exe.is_empty() && value.to_lowercase().contains(&exe.to_lowercase()),
            Err(_) => false,
        }
    }

    pub fn set_autostart(&self, on: bool) -> Result<(), PlatformError> {
        if !on {
            return self
                .hive
                .delete_value(RUN_KEY, APP_REG_NAME)
                .map_err(PlatformError::Integration);
        }
        let exe = self.exe()?;
        self.hive
            .set_values(
                RUN_KEY,
                &[(APP_REG_NAME, &format!("\"{exe}\" {BACKGROUND_FLAG}"))],
            )
            .map_err(PlatformError::Integration)
    }

    /// 登记协议与文件关联的能力。每次启动都执行, 程序路径变化后自动更新;
    /// 界面换了语言时再执行一次, 系统「默认应用」里显示的说明随之换成 `t` 给出的语言。
    pub fn register_handlers(&self, t: &dyn Fn(&str) -> String) -> Result<(), PlatformError> {
        let exe = self.exe()?;
        self.write_handlers(&exe, t)
            .map_err(PlatformError::Integration)
    }

    fn write_handlers(&self, exe: &str, t: &dyn Fn(&str) -> String) -> std::io::Result<()> {
        let command = format!("\"{exe}\" \"%1\"");
        let icon = format!("\"{exe}\",0");
        let link_name = format!("URL:{}", t("CZL Mail 邮件链接"));
        let prog_ids = [
            (PROG_MAILTO, t("CZL Mail 邮件链接")),
            (PROG_ICS, t("CZL Mail 日历文件")),
            (PROG_EML, t("CZL Mail 邮件文件")),
            (PROG_WEBCAL, t("CZL Mail 日历订阅")),
            (PROG_LINK, link_name),
        ];
        let hive = &self.hive;
        for (id, name) in &prog_ids {
            let class = format!(r"Software\Classes\{id}");
            hive.set_values(&class, &[("", name)])?;
            if *id != PROG_ICS && *id != PROG_EML {
                hive.set_values(&class, &[("URL Protocol", "")])?;
            }
            hive.set_values(&format!(r"{class}\DefaultIcon"), &[("", &icon)])?;
            hive.set_values(&format!(r"{class}\shell\open\command"), &[("", &command)])?;
        }

        let description = t("JMAP 邮件、日历、通讯录客户端");
        hive.set_values(
            CAPABILITY_KEY,
            &[
                ("ApplicationName", APP_REG_NAME),
                ("ApplicationDescription", &description),
                ("ApplicationIcon", &icon),
            ],
        )?;
        hive.set_values(
            &format!(r"{CAPABILITY_KEY}\URLAssociations"),
            &[("mailto", PROG_MAILTO), ("webcal", PROG_WEBCAL)],
        )?;
        hive.set_values(
            &format!(r"{CAPABILITY_KEY}\FileAssociations"),
            &[(".ics", PROG_ICS), (".eml", PROG_EML)],
        )?;
        // 让 .ics 与 .eml 出现在"打开方式"列表里; 不抢已有的默认程序, 由用户在打开方式或默认应用里选。
        hive.set_values(r"Software\Classes\.ics\OpenWithProgids", &[(PROG_ICS, "")])?;
        hive.set_values(r"Software\Classes\.eml\OpenWithProgids", &[(PROG_EML, "")])?;
        hive.set_values(
            r"Software\RegisteredApplications",
            &[(APP_REG_NAME, CAPABILITY_KEY)],
        )
    }

    /// 当前用户是否已把某协议 / 扩展名的默认程序选为本程序。
    fn default_for(&self, file: bool, name: &str, prog_id: &str) -> bool {
        let path = if file {
            format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{name}\UserChoice"
            )
        } else {
            format!(
                r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{name}\UserChoice"
            )
        };
        self.hive
            .get_string(&path, "ProgId")
            .is_some_and(|v| v.eq_ignore_ascii_case(prog_id))
    }

    pub fn is_default_mail(&self) -> bool {
        self.default_for(false, "mailto", PROG_MAILTO)
    }

    pub fn is_default_calendar(&self) -> bool {
        self.default_for(true, ".ics", PROG_ICS)
    }

    pub fn is_default_eml(&self) -> bool {
        self.default_for(true, ".eml", PROG_EML)
    }

    /// 打开系统默认应用设置, 直接定位到本程序 (Windows 11 支持 registeredAppUser 参数)。
    pub fn open_default_apps_settings(&self) -> Result<(), PlatformError> {
        let uri = format!(
            "ms-settings:defaultapps?registeredAppUser={}",
            APP_REG_NAME.replace(' ', "%20")
        );
        open_path(std::path::Path::new(&uri))
    }

    /// 删除 [`Integration::register_handlers`] 写入的协议、文件关联与应用登记。尽力而为, 不报错。
    pub fn unregister_handlers(&self) -> Result<(), PlatformError> {
        for key in [
            format!(r"Software\Classes\{PROG_MAILTO}"),
            format!(r"Software\Classes\{PROG_ICS}"),
            format!(r"Software\Classes\{PROG_EML}"),
            format!(r"Software\Classes\{PROG_WEBCAL}"),
            format!(r"Software\Classes\{PROG_LINK}"),
            r"Software\Clients\Mail\CZL Mail".to_owned(),
        ] {
            let _ = self.hive.delete_tree(&key);
        }
        let _ = self
            .hive
            .delete_value(r"Software\RegisteredApplications", APP_REG_NAME);
        for (ext, prog) in [(".ics", PROG_ICS), (".eml", PROG_EML)] {
            let _ = self
                .hive
                .delete_value(&format!(r"Software\Classes\{ext}\OpenWithProgids"), prog);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\CZL Mail\czlmail.exe";

    fn translate(s: &str) -> String {
        format!("[{s}]")
    }

    #[test]
    fn autostart_round_trip() {
        let it = Integration::with(EXE, Hive::scratch("autostart"));
        assert!(!it.autostart_enabled());
        it.set_autostart(true).unwrap();
        assert_eq!(
            it.hive.get_string(RUN_KEY, APP_REG_NAME).as_deref(),
            Some(r#""C:\Program Files\CZL Mail\czlmail.exe" --background"#)
        );
        assert!(it.autostart_enabled());

        // 程序挪了位置后, 旧记录视为未开启。
        let moved = Integration {
            exe: Some(PathBuf::from(r"D:\czlmail.exe")),
            hive: Hive::scratch("autostart-moved"),
        };
        moved
            .hive
            .set_values(
                RUN_KEY,
                &[(APP_REG_NAME, r#""C:\old\czlmail.exe" --background"#)],
            )
            .unwrap();
        assert!(!moved.autostart_enabled());

        it.set_autostart(false).unwrap();
        assert!(!it.autostart_enabled());
        // 关两次也不报错。
        it.set_autostart(false).unwrap();
    }

    #[test]
    fn register_and_unregister_handlers() {
        let it = Integration::with(EXE, Hive::scratch("handlers"));
        it.register_handlers(&translate).unwrap();
        let h = &it.hive;
        let cmd = r#""C:\Program Files\CZL Mail\czlmail.exe" "%1""#;
        let icon = r#""C:\Program Files\CZL Mail\czlmail.exe",0"#;
        assert_eq!(
            h.get_string(r"Software\Classes\CZLMail.mailto", "")
                .as_deref(),
            Some("[CZL Mail 邮件链接]")
        );
        assert_eq!(
            h.get_string(r"Software\Classes\czlmail", "").as_deref(),
            Some("URL:[CZL Mail 邮件链接]")
        );
        // 协议类有 URL Protocol, 文件类型没有。
        assert!(
            h.get_string(r"Software\Classes\CZLMail.webcal", "URL Protocol")
                .is_some()
        );
        assert!(
            h.get_string(r"Software\Classes\CZLMail.ics", "URL Protocol")
                .is_none()
        );
        assert_eq!(
            h.get_string(r"Software\Classes\CZLMail.eml\shell\open\command", "")
                .as_deref(),
            Some(cmd)
        );
        assert_eq!(
            h.get_string(r"Software\Classes\CZLMail.ics\DefaultIcon", "")
                .as_deref(),
            Some(icon)
        );
        assert_eq!(
            h.get_string(CAPABILITY_KEY, "ApplicationDescription")
                .as_deref(),
            Some("[JMAP 邮件、日历、通讯录客户端]")
        );
        assert_eq!(
            h.get_string(&format!(r"{CAPABILITY_KEY}\FileAssociations"), ".eml")
                .as_deref(),
            Some(PROG_EML)
        );
        assert_eq!(
            h.get_string(r"Software\Classes\.eml\OpenWithProgids", PROG_EML)
                .as_deref(),
            Some("")
        );
        // 不抢默认: 扩展名的默认值不写。
        assert!(h.get_string(r"Software\Classes\.eml", "").is_none());
        assert_eq!(
            h.get_string(r"Software\RegisteredApplications", APP_REG_NAME)
                .as_deref(),
            Some(CAPABILITY_KEY)
        );

        it.unregister_handlers().unwrap();
        assert!(
            h.get_string(r"Software\Classes\CZLMail.mailto", "")
                .is_none()
        );
        assert!(h.get_string(r"Software\Classes\czlmail", "").is_none());
        assert!(h.get_string(CAPABILITY_KEY, "ApplicationName").is_none());
        assert!(
            h.get_string(r"Software\RegisteredApplications", APP_REG_NAME)
                .is_none()
        );
        assert!(
            h.get_string(r"Software\Classes\.ics\OpenWithProgids", PROG_ICS)
                .is_none()
        );
        // 删两次也不报错。
        it.unregister_handlers().unwrap();
    }

    #[test]
    fn default_apps_follow_user_choice() {
        let it = Integration::with(EXE, Hive::scratch("defaults"));
        assert!(!it.is_default_mail() && !it.is_default_calendar() && !it.is_default_eml());
        it.hive
            .set_values(
                r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\mailto\UserChoice",
                &[("ProgId", "czlmail.MAILTO")],
            )
            .unwrap();
        it.hive
            .set_values(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.ics\UserChoice",
                &[("ProgId", "Outlook.File.ics.15")],
            )
            .unwrap();
        assert!(it.is_default_mail());
        assert!(!it.is_default_calendar());
        let status = it.status();
        assert_eq!(status.platform, "windows");
        assert!(status.supported && status.default_mail && !status.autostart);
    }
}
