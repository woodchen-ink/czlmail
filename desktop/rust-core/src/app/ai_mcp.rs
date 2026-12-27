//! 内置 MCP 的开关与状态 (Go `mcp_server.go` 的 App 部分): 让同一台机器上的 Claude 等 AI 客户端读写本地邮件、日历、通讯录。
//!
//! 桌面端在 127.0.0.1 上开 Streamable HTTP 端点 (默认 47830, 被占用时随机端口), 以随机令牌鉴权;
//! 连接信息写进数据目录下的 mcp.json (仅当前用户可读)。只支持 stdio 的客户端 (Claude Desktop)
//! 通过 `czlmail mcp` 桥接到这个端点 ([`crate::mcpbridge`])。
//!
//! 工具按风险分三级: 只读与只增不改的写入直接可用; 移动删除邮件、修改删除日程任务、回复邀请需开
//! 「允许 AI 整理邮件与日程」; 发信需单独开「允许 AI 发送邮件」。模型被邮件内容里的提示注入诱导着往外发信
//! 或批量删信, 是这类集成最主要的风险。工具见 [`super::ai_mcp_server::register_tools`]。

//! 端点 (rmcp / axum) 只编进桌面端; 手机上没有本机 AI 客户端可连, 开关多半是从桌面端经设置同步过来的,
//! 移动端照常读写开关 (要随 ai-settings.json 同步回去), 但不开端点。

use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;

use super::{App, Args, args::reply};
use crate::{AppError, AppResult, store::Store};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use {
    super::ai_mcp_server,
    crate::mcpbridge,
    tokio::{net::TcpListener, task::JoinHandle},
};

const SETTING_MCP_ENABLED: &str = "mcpEnabled";
const SETTING_MCP_ALLOW_SEND: &str = "mcpAllowSend";
const SETTING_MCP_ALLOW_MODIFY: &str = "mcpAllowModify";
/// 本机文件权限只管这台电脑, 不随 ai-settings.json 同步。
const SETTING_MCP_ALLOW_LOCAL_FILES: &str = crate::store::SETTING_MCP_ALLOW_LOCAL_FILES;
const SETTING_MCP_TOKEN: &str = "mcpToken";
/// 连接信息文件, 同 `mcpbridge::FILE_NAME` (移动端不编进 mcpbridge, 退出时仍按名删掉残留的)。
const MCP_INFO_FILE: &str = "mcp.json";

/// 固定端口便于客户端配置; 被占用时退回随机端口, 连接信息以 mcp.json 为准。测试一律用随机端口。
#[cfg(not(test))]
const MCP_DEFAULT_PORT: u16 = 47830;
#[cfg(test)]
const MCP_DEFAULT_PORT: u16 = 0;

/// 设置页展示的状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct McpStatus {
    enabled: bool,
    allow_send: bool,
    /// 允许移动删除邮件、修改删除日程与任务。
    allow_modify: bool,
    /// 允许把这台电脑上的文件附到草稿上。
    allow_local_files: bool,
    running: bool,
    url: String,
    token: String,
    /// 桥接用的程序路径, 填进 Claude Desktop 的配置。
    executable: String,
}

/// 正在运行的端点。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct Running {
    info: mcpbridge::Info,
    task: JoinHandle<()>,
    sessions: ai_mcp_server::StopSessions,
}

/// 移动端不开端点, 从不构造。
#[cfg(any(target_os = "ios", target_os = "android"))]
enum Running {}

impl Running {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn stop(self) {
        self.sessions.stop();
        self.task.abort();
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    fn stop(self) {
        match self {}
    }
}

/// MCP 端点的状态; 锁同时串行化启停 (Go 的 `mcpState.mu`)。
#[derive(Default)]
pub(crate) struct McpState(Mutex<Option<Running>>);

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["GetMCPStatus", "SetMCP", "ResetMCPToken"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "GetMCPStatus" => app.mcp_status().await.and_then(reply),
        "SetMCP" => set_mcp(app, args).await,
        "ResetMCPToken" => reset_token(app).await,
        _ => return None,
    })
}

/// 开关 MCP、发信权限、整理 (修改删除) 权限与附本机文件的权限。
async fn set_mcp(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let enabled: bool = args.get(0)?;
    let allow_send: bool = args.get(1)?;
    let allow_modify: bool = args.get(2)?;
    let allow_local_files: bool = args.get(3)?;
    app.blocking(move |a| {
        let store = a.store()?;
        store.set_bool_setting_now(SETTING_MCP_ENABLED, enabled)?;
        store.set_bool_setting_now(SETTING_MCP_ALLOW_SEND, allow_send)?;
        store.set_bool_setting_now(SETTING_MCP_ALLOW_MODIFY, allow_modify)?;
        store.set_bool_setting_now(SETTING_MCP_ALLOW_LOCAL_FILES, allow_local_files)?;
        Ok(())
    })
    .await?;
    if enabled {
        app.start_mcp().await?;
    } else {
        app.stop_mcp().await;
    }
    // MCP 开关随 ai-settings.json 同步。
    app.hooks
        .drive_file_changed(super::hooks::DriveFile::AiSettings);
    reply(app.mcp_status().await?)
}

/// 更换令牌; 已配置的客户端需要重新配置。
async fn reset_token(app: &Arc<App>) -> AppResult<Value> {
    app.blocking(|a| rotate_token(&*a.store()?)).await?;
    app.stop_mcp().await;
    let on = app
        .blocking(|a| {
            Ok(a.store()?
                .bool_setting(SETTING_MCP_ENABLED, false)
                .unwrap_or(false))
        })
        .await?;
    if on {
        app.start_mcp().await?;
    }
    reply(app.mcp_status().await?)
}

/// 读取令牌, 没有或太短时生成。令牌跨重启不变, 用户配置过的客户端不必重配。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn mcp_token(store: &Store) -> AppResult<String> {
    match store.string_setting(SETTING_MCP_TOKEN) {
        Ok(tok) if tok.len() >= 32 => Ok(tok),
        _ => rotate_token(store),
    }
}

fn rotate_token(store: &Store) -> AppResult<String> {
    let mut buf = [0u8; 24];
    getrandom::fill(&mut buf).map_err(|err| {
        tracing::error!(%err, "mcp token");
        AppError::new(2996, "internal task failed")
    })?;
    let tok: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    store.set_string_setting(SETTING_MCP_TOKEN, &tok)?;
    Ok(tok)
}

impl App {
    fn mcp_info_path(&self) -> std::path::PathBuf {
        self.data_dir.join(MCP_INFO_FILE)
    }

    async fn mcp_status(self: &Arc<Self>) -> AppResult<McpStatus> {
        let mut s = self
            .blocking(|a| {
                let store = a.store()?;
                Ok(McpStatus {
                    enabled: store
                        .bool_setting(SETTING_MCP_ENABLED, false)
                        .unwrap_or(false),
                    allow_send: store
                        .bool_setting(SETTING_MCP_ALLOW_SEND, false)
                        .unwrap_or(false),
                    allow_modify: store
                        .bool_setting(SETTING_MCP_ALLOW_MODIFY, false)
                        .unwrap_or(false),
                    allow_local_files: store
                        .bool_setting(SETTING_MCP_ALLOW_LOCAL_FILES, false)
                        .unwrap_or(false),
                    ..McpStatus::default()
                })
            })
            .await?;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Some(r) = self.mcp.0.lock().await.as_ref() {
            s.running = true;
            s.url = r.info.url.clone();
            s.token = r.info.token.clone();
        }
        if let Ok(exe) = std::env::current_exe() {
            s.executable = exe.to_string_lossy().into_owned();
        }
        Ok(s)
    }

    /// 按设置启动 MCP 端点 (启动时与网盘同步改了开关后)。
    pub(crate) async fn restart_mcp_from_settings(self: &Arc<Self>) {
        let on = self
            .blocking(|a| {
                Ok(a.store()?
                    .bool_setting(SETTING_MCP_ENABLED, false)
                    .unwrap_or(false))
            })
            .await
            .unwrap_or(false);
        if on {
            if let Err(err) = self.start_mcp().await {
                tracing::error!(%err, "start mcp");
            }
        } else {
            self.stop_mcp().await;
        }
    }

    /// 手机上不开端点: 静默不启动, 不当错误。
    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(crate) async fn start_mcp(self: &Arc<Self>) -> AppResult<()> {
        Ok(())
    }

    /// 启动本地 MCP 端点。已在运行时不重复启动。
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(crate) async fn start_mcp(self: &Arc<Self>) -> AppResult<()> {
        let mut running = self.mcp.0.lock().await;
        if running.is_some() {
            return Ok(());
        }
        let token = self.blocking(|a| mcp_token(&*a.store()?)).await?;
        // 笔记工具按此刻的笔记设置列出 (Go 同); 改笔记设置会重启端点。
        let notes = self
            .blocking(|a| Ok(ai_mcp_server::NoteAccess::current(a)))
            .await?;

        let listener = match TcpListener::bind(("127.0.0.1", MCP_DEFAULT_PORT)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.map_err(|err| {
                tracing::error!(%err, "listen mcp");
                AppError::new(2140, "listen mcp")
            })?,
        };
        let addr = listener.local_addr().map_err(|err| {
            tracing::error!(%err, "listen mcp");
            AppError::new(2140, "listen mcp")
        })?;
        let (router, sessions) = ai_mcp_server::router(
            Arc::downgrade(self),
            token.clone(),
            self.version.clone(),
            notes,
        );
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, router).await {
                tracing::error!(%err, "mcp server");
            }
        });

        let info = mcpbridge::Info {
            url: format!("http://{addr}{}", ai_mcp_server::MCP_PATH),
            token,
        };
        if let Err(err) = write_private(&self.mcp_info_path(), &info) {
            tracing::warn!(%err, "write mcp.json");
        }
        tracing::info!(url = %info.url, "mcp listening");
        *running = Some(Running {
            info,
            task,
            sessions,
        });
        Ok(())
    }

    /// 停掉端点并删掉 mcp.json (关闭开关、换令牌、退出程序时)。
    pub(crate) async fn stop_mcp(&self) {
        let mut running = self.mcp.0.lock().await;
        let Some(r) = running.take() else {
            return;
        };
        r.stop();
        let _ = std::fs::remove_file(self.mcp_info_path());
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// 写 mcp.json, Unix 上权限 0600 (Go `os.WriteFile(path, data, 0o600)`), 内容缩进两格。
fn write_private(path: &std::path::Path, info: &mcpbridge::Info) -> std::io::Result<()> {
    use std::io::Write;
    let data = serde_json::to_vec_pretty(info).map_err(std::io::Error::other)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(&data)
}

#[cfg(test)]
mod tests {
    #[test]
    fn info_file_matches_bridge() {
        assert_eq!(super::MCP_INFO_FILE, crate::mcpbridge::FILE_NAME);
    }

    use rmcp::{
        ServiceExt,
        model::{ClientCapabilities, ClientConfig, Implementation},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    use serde_json::json;

    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn mcp_switch_and_endpoint() {
        let t = TestApp::new();
        let off = t.app.call("GetMCPStatus", vec![]).await.unwrap();
        assert_eq!(off["enabled"], false);
        assert_eq!(off["running"], false);
        assert_eq!(off["url"], "");
        let mut keys: Vec<&str> = off
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "allowLocalFiles",
                "allowModify",
                "allowSend",
                "enabled",
                "executable",
                "running",
                "token",
                "url"
            ]
        );

        let on = t
            .app
            .call(
                "SetMCP",
                vec![json!(true), json!(false), json!(true), json!(true)],
            )
            .await
            .unwrap();
        assert_eq!(on["running"], true);
        assert_eq!(on["allowModify"], true);
        assert_eq!(on["allowLocalFiles"], true);
        let url = on["url"].as_str().unwrap().to_owned();
        let token = on["token"].as_str().unwrap().to_owned();
        assert!(
            url.starts_with("http://127.0.0.1:") && url.ends_with("/mcp"),
            "{url}"
        );
        assert_eq!(token.len(), 48);
        let info: crate::mcpbridge::Info =
            serde_json::from_slice(&std::fs::read(t.dir.path().join("mcp.json")).unwrap()).unwrap();
        assert_eq!(
            (info.url.as_str(), info.token.as_str()),
            (url.as_str(), token.as_str())
        );

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        // 没有令牌、令牌不对: 401; 带 Origin: 403。
        let resp = http.post(&url).send().await.unwrap();
        assert_eq!(resp.status(), 401);
        let resp = http
            .post(&url)
            .bearer_auth(&token)
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403);

        // 真正的 MCP 客户端能握手并列出工具。
        let transport = StreamableHttpClientTransport::with_client(
            http.clone(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token.clone()),
        );
        let client = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("test", "0"),
        )
        .serve(transport)
        .await
        .unwrap();
        let info = client.peer_info().unwrap();
        assert_eq!(info.server_info.as_ref().unwrap().name, "czlmail");
        // 与 Go 版登记的工具数一致 (testdata/mcp_tools_go.json 的 55 个): 没登录时读不到笔记设置,
        // 同 Go 不列 17 个笔记工具。
        assert_eq!(client.peer().list_all_tools().await.unwrap().len(), 55 - 17);
        let _ = client.cancel().await;

        // 换令牌: 端点重启, 旧令牌失效。
        let reset = t.app.call("ResetMCPToken", vec![]).await.unwrap();
        assert_ne!(reset["token"], json!(token));
        assert_eq!(reset["running"], true);

        let off = t
            .app
            .call(
                "SetMCP",
                vec![json!(false), json!(false), json!(false), json!(false)],
            )
            .await
            .unwrap();
        assert_eq!(off["running"], false);
        assert!(!t.dir.path().join("mcp.json").exists());
    }
}
