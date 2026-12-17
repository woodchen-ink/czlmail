//! 系统集成的界面接口 (Go `api_integration.go` 的设置部分、`links.go`、`window_frame.go`):
//! 开机自启、默认应用、协议与文件关联的登记, 以及用系统程序打开邮件里的链接。

use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use serde_json::Value;

use super::{App, LocalMethod, args::reply};
use crate::{
    AppError,
    platform::{Integration, PlatformError},
};

/// 系统集成的状态。
#[derive(Default)]
pub(crate) struct IntegrationState {
    /// 本机的系统集成; 第一次用时建 (测试里是独立的注册表根)。
    integration: OnceLock<Integration>,
    /// 本进程登记过协议与文件关联 (启动或打开默认应用设置时)。换语言只刷新登记过的,
    /// 没走启动的进程 (测试) 不会把注册表指向自己。
    registered: AtomicBool,
    /// 让启动时与换语言后的登记依次进行: 后一次总用当时的语言写, 不会被前一次的旧文字盖掉。
    register: Mutex<()>,
}

#[cfg(not(test))]
fn default_integration() -> Integration {
    Integration::app()
}

/// 测试不碰真实的注册表项: Windows 上换成 `HKCU\Software\czlmail-rust-test\<名字>`。
#[cfg(all(test, windows))]
fn default_integration() -> Integration {
    use std::sync::atomic::AtomicUsize;
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    crate::platform::test_integration(&format!("app-{}-{n}", std::process::id()))
}

#[cfg(all(test, not(windows)))]
fn default_integration() -> Integration {
    Integration::app()
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetIntegrationStatus" => |a, _| reply(a.integration().status()),
        "SetAutostart" => |a, args| {
            let on: bool = args.get(0)?;
            a.integration().set_autostart(on)?;
            reply(a.integration().status())
        },
        "OpenDefaultAppsSettings" => |a, _| {
            a.register_handlers()?;
            a.integration().open_default_apps_settings()?;
            Ok(Value::Null)
        },
        "OpenLink" => |a, args| {
            let raw: String = args.get(0)?;
            let Some(url) = external_url(&raw) else {
                tracing::warn!("open link: rejected");
                return Err(link_not_allowed());
            };
            a.open_url(&url);
            Ok(Value::Null)
        },
        // 界面自绘的关闭按钮: 壳直接处理 (投递 WM_CLOSE, 与点系统标题栏的关闭按钮相同), 不经内核。
        // 这里只为方法清单完整, 走到内核时什么也不做。
        "CloseWindow" => |_, _| Ok(Value::Null),
        // 在新窗口中打开邮件、写信: 同样由桌面壳处理; 手机上没有这个入口。
        "OpenWindow" => |_, _| Ok(Value::Null),
        "FocusWindow" => |_, _| Ok(Value::Bool(false)),
        _ => return None,
    })
}

fn link_not_allowed() -> AppError {
    AppError::new(2227, "link not allowed")
}

impl App {
    pub(crate) fn integration(&self) -> &Integration {
        self.integration_state
            .integration
            .get_or_init(default_integration)
    }

    /// 按界面当前语言登记协议与文件关联。启动与打开默认应用设置时调用。在阻塞线程上调用 (写注册表)。
    pub(crate) fn register_handlers(&self) -> Result<(), PlatformError> {
        let state = &self.integration_state;
        let _guard = state
            .register
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.registered.store(true, Ordering::Release);
        self.integration()
            .register_handlers(&|s: &str| self.t(s, &[]))
    }

    /// 界面换语言后重新登记, 让系统「默认应用」里的说明跟着换语言。只刷新本进程登记过的。
    pub(crate) fn refresh_handlers(self: &Arc<Self>) {
        if !self.integration_state.registered.load(Ordering::Acquire) {
            return;
        }
        let app = Arc::clone(self);
        std::thread::spawn(move || {
            if let Err(err) = app.register_handlers() {
                tracing::warn!(%err, "register handlers");
            }
        });
    }

    /// 用系统浏览器 / 邮件程序打开已校验过的地址; 没有宿主 (测试、移动端) 时只记日志。
    pub(crate) fn open_url(&self, url: &str) {
        match self.desktop_host() {
            Some(host) => host.open_url(url),
            None => tracing::warn!("open url: no host"),
        }
    }
}

/// 打开日程里的会议链接用: 在 [`external_url`] 之外再放行常见会议程序的协议,
/// 让「加入」能直接拉起客户端; file / javascript / ms-settings 等照旧拒绝。
/// 日历领域的 OpenMeetingLink 用它校验后经 [`App::open_url`] 打开。
pub(crate) fn meeting_url(raw: &str) -> Option<String> {
    if let Some(u) = external_url(raw) {
        return Some(u);
    }
    if !clean_url_text(raw) {
        return None;
    }
    let u = parse_url(raw)?;
    let scheme = u.scheme.to_ascii_lowercase();
    if !MEETING_SCHEMES.contains(&scheme.as_str())
        || (u.host.as_deref().is_none_or(str::is_empty) && u.opaque.is_empty() && u.path.is_empty())
    {
        return None;
    }
    Some(format!("{scheme}:{}", u.rest))
}

/// 会议链接额外放行的程序协议, 全部小写, 写死不开放配置。
const MEETING_SCHEMES: &[&str] = &["msteams", "zoommtg", "zoomus", "webex", "wemeet", "skype"];

/// mailto 链接允许保留的参数。链接由发件人控制, 其余参数
/// (如 attach= 会让部分邮件程序附上本机文件) 一律丢弃。
const MAILTO_PARAMS: &[&str] = &["to", "cc", "bcc", "subject", "body"];

/// 地址里不能有控制字符与空白: 正常的地址里它们都已被百分号编码。
fn clean_url_text(raw: &str) -> bool {
    !raw.is_empty() && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// 校验一个要交给系统打开的地址, 返回规范化后的形式。
///
/// 链接来自邮件正文或邮件头, 完全由发件人控制, 所以只认 http / https (必须有主机) 与 mailto。
///
/// 界面不直接调宿主的打开链接: Wails 的 BrowserOpenURL 凡是含 ~ ! ( ) * ; $ [ ] { } | 的地址一律丢弃,
/// 这些字符在 URL 里完全合法, 不少通知与 newsletter 的跟踪链接都带。这里只放行 http / https / mailto,
/// 其余协议拒绝并返回错误, 由界面提示。
pub(crate) fn external_url(raw: &str) -> Option<String> {
    if !clean_url_text(raw) {
        return None;
    }
    let u = parse_url(raw)?;
    let scheme = u.scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            u.host.as_deref().filter(|h| !h.is_empty())?;
            Some(format!("{scheme}:{}", u.rest))
        }
        "mailto" => {
            if u.opaque.is_empty() {
                return None;
            }
            let kept: Vec<&str> = u
                .query
                .split('&')
                .filter(|pair| {
                    let key = pair.split_once('=').map_or(*pair, |(k, _)| k);
                    MAILTO_PARAMS.contains(&key.to_ascii_lowercase().as_str())
                })
                .collect();
            let mut out = format!("mailto:{}", u.opaque);
            if !kept.is_empty() || u.force_query {
                out.push('?');
                out.push_str(&kept.join("&"));
            }
            if let Some(f) = u.fragment {
                out.push('#');
                out.push_str(f);
            }
            Some(out)
        }
        _ => None,
    }
}

/// 按 Go `net/url.Parse` 的规则拆出来的地址各部分 (只取校验要用的)。
struct ParsedUrl<'a> {
    scheme: &'a str,
    /// 协议名之后的全部原文。
    rest: &'a str,
    /// `//` 之后的主机 (含端口, 不含用户信息); 没有 `//` 时为 None。
    host: Option<String>,
    opaque: &'a str,
    path: &'a str,
    query: &'a str,
    force_query: bool,
    fragment: Option<&'a str>,
}

fn parse_url(raw: &str) -> Option<ParsedUrl<'_>> {
    let (scheme, rest) = split_scheme(raw)?;
    let (body, fragment) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (rest, None),
    };
    let (path_part, query, force_query) = if body.ends_with('?') && body.matches('?').count() == 1 {
        (&body[..body.len() - 1], "", true)
    } else {
        match body.split_once('?') {
            Some((p, q)) => (p, q, false),
            None => (body, "", false),
        }
    };
    let mut u = ParsedUrl {
        scheme,
        rest,
        host: None,
        opaque: "",
        path: "",
        query,
        force_query,
        fragment,
    };
    if !path_part.starts_with('/') {
        u.opaque = path_part;
        return Some(u);
    }
    if let Some(after) = path_part.strip_prefix("//") {
        let end = after.find('/').unwrap_or(after.len());
        let authority = &after[..end];
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if !valid_host(host) {
            return None;
        }
        u.host = Some(host.to_owned());
        u.path = &after[end..];
    } else {
        u.path = path_part;
    }
    Some(u)
}

/// 地址开头的协议名 (Go `getScheme`): 字母开头, 之后字母、数字、`+ - .`, 以 `:` 结束。
/// 没有协议名或以 `:` 开头时为 None。
fn split_scheme(raw: &str) -> Option<(&str, &str)> {
    for (i, c) in raw.char_indices() {
        match c {
            'a'..='z' | 'A'..='Z' => {}
            '0'..='9' | '+' | '-' | '.' if i > 0 => {}
            ':' if i > 0 => return Some((&raw[..i], &raw[i + 1..])),
            _ => return None,
        }
    }
    None
}

/// 主机部分 (Go `parseHost` 的要点): 端口只能是数字, 不允许主机名里不该出现的 ASCII 字符。
fn valid_host(host: &str) -> bool {
    let (name, port) = if let Some(rest) = host.strip_prefix('[') {
        match rest.split_once(']') {
            Some((_, after)) => ("", after.strip_prefix(':').unwrap_or(after)),
            None => return false,
        }
    } else {
        match host.rsplit_once(':') {
            Some((n, p)) => (n, p),
            None => (host, ""),
        }
    };
    if !port.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    name.chars().all(|c| {
        !c.is_ascii() || c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:[]<>\"%".contains(c)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    #[test]
    fn external_url_cases() {
        for raw in [
            "https://example.com/",
            "http://example.com/a?b=1&c=2",
            // Wails 的 BrowserOpenURL 会丢弃下面这些, 但它们都是合法地址。
            "https://example.com/~user/",
            "https://example.com/#!/page",
            "https://example.com/a(1)?q=a;b&x=*&y=$",
            "https://example.com/p?u=[1]&v={x}|y",
            "HTTPS://Example.com/",
            "mailto:someone@example.com?subject=Hi",
        ] {
            assert!(external_url(raw).is_some(), "{raw:?} rejected");
        }
        for raw in [
            "",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,x",
            "ms-settings:",
            "C:\\Windows\\System32\\calc.exe",
            "\\\\server\\share\\x.exe",
            "https:///nohost",
            "https://example.com/a b",
            "https://example.com/\0",
            "https://example.com/\n",
            "mailto:",
            "//example.com/",
        ] {
            assert_eq!(external_url(raw), None, "{raw:?} accepted");
        }
        assert_eq!(
            external_url("HTTPS://Example.com/").as_deref(),
            Some("https://Example.com/")
        );
    }

    #[test]
    fn external_url_mailto_params() {
        assert_eq!(
            external_url(
                "mailto:a@b.com?Subject=Hi&attach=C:/secret.txt&BODY=x&cc=c@d.com&ATTACH=y"
            )
            .as_deref(),
            Some("mailto:a@b.com?Subject=Hi&BODY=x&cc=c@d.com")
        );
        assert_eq!(
            external_url("mailto:a@b.com?attach=x").as_deref(),
            Some("mailto:a@b.com")
        );
    }

    #[test]
    fn meeting_url_cases() {
        for raw in [
            "https://teams.microsoft.com/l/meetup-join/x",
            "msteams://teams.microsoft.com/l/meetup-join/x",
            "MSTEAMS:/l/meetup-join/x",
            "zoommtg://zoom.us/join?confno=123",
            "webex://meet/abc",
        ] {
            assert!(meeting_url(raw).is_some(), "{raw:?} rejected");
        }
        for raw in [
            "",
            "file:///C:/x.exe",
            "javascript:alert(1)",
            "data:text/html,x",
            "ms-settings:",
            r"\\server\share",
            "msteams:",
            "zoommtg://",
            "msteams://a b",
        ] {
            assert_eq!(meeting_url(raw), None, "{raw:?} accepted");
        }
        assert_eq!(external_url("msteams://x/y"), None);
    }

    #[tokio::test]
    async fn open_link_through_call() {
        let t = TestApp::new();
        let err = t
            .app
            .call("OpenLink", vec![json!("javascript:alert(1)")])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "2227 link not allowed");
        // 没有宿主时只记日志。
        assert_eq!(
            t.app
                .call("OpenLink", vec![json!("https://example.com/")])
                .await
                .unwrap(),
            Value::Null
        );
        assert_eq!(
            t.app.call("CloseWindow", vec![]).await.unwrap(),
            Value::Null
        );
    }

    #[tokio::test]
    async fn integration_status_shape() {
        let t = TestApp::new();
        let got = t.app.call("GetIntegrationStatus", vec![]).await.unwrap();
        let obj = got.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "autostart",
                "defaultCalendar",
                "defaultEml",
                "defaultMail",
                "platform",
                "supported"
            ]
        );
        assert_eq!(got["autostart"], false);
    }

    /// Windows 上开关开机自启 (独立的测试注册表根)。
    #[cfg(windows)]
    #[tokio::test]
    async fn set_autostart_round_trip() {
        let t = TestApp::new();
        let on = t.app.call("SetAutostart", vec![json!(true)]).await.unwrap();
        assert_eq!(on["autostart"], true);
        let off = t
            .app
            .call("SetAutostart", vec![json!(false)])
            .await
            .unwrap();
        assert_eq!(off["autostart"], false);
        // 登记协议与文件关联用界面当前语言的文字。
        t.app.register_handlers().unwrap();
        assert!(t.app.integration_state.registered.load(Ordering::Acquire));
    }
}
