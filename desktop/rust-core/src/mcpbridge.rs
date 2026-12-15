//! `czlmail mcp`: 给只支持 stdio 的 MCP 客户端 (如 Claude Desktop) 用的桥。对应 Go 版 `internal/mcpbridge`。
//!
//! 桥本身不碰邮件数据, 只把 stdio 上的工具调用转发到正在运行的桌面端的本地 HTTP 端点。
//! 这样数据只有一个读写方 (桌面端), 不会出现两个进程同时同步、同时写缓存库。
//! 桌面端未运行或 MCP 未启用时直接报错, 不启动桌面程序或唤出窗口。

mod bridge;
mod error;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use bridge::run;
pub use error::McpBridgeError;

use crate::gojson::null_default;

/// 桌面端写下连接信息的文件, 位于数据目录。
pub const FILE_NAME: &str = "mcp.json";

/// 写给桥接进程与界面的连接信息。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub token: String,
}

/// 连接信息文件的位置。
pub fn info_path() -> crate::AppResult<PathBuf> {
    Ok(crate::paths::data_dir()?.join(FILE_NAME))
}

/// 读取连接信息并确认端点真的在监听: 桌面端异常退出时 mcp.json 可能残留。
pub async fn read_info(path: &Path) -> Option<Info> {
    let data = tokio::fs::read(path).await.ok()?;
    let info: Info = serde_json::from_slice(&data).ok()?;
    if info.url.is_empty() {
        return None;
    }
    // 端点只在本机回环地址上, 不走系统代理。
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let resp = client
        .get(&info.url)
        .bearer_auth(&info.token)
        .send()
        .await
        .ok()?;
    // MCP 端点对 GET 可能回 405, 连接是否可用由之后的握手确认; 401 说明令牌已经换过。
    (resp.status() != reqwest::StatusCode::UNAUTHORIZED).then_some(info)
}

/// 只连接已运行的桌面端; 不启动进程, 也不等待用户打开程序。
async fn running_mcp(path: &Path) -> Result<Info, McpBridgeError> {
    read_info(path).await.ok_or(McpBridgeError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;

    /// 对应 Go 的 TestRunningMCP: 只使用临时目录和本地假端点, 不依赖或启动桌面程序。
    #[tokio::test]
    async fn running_mcp_cases() {
        for name in ["missing", "invalid", "stale", "unauthorized", "running"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILE_NAME);
            let mut want = Info {
                url: String::new(),
                token: "test-token".to_owned(),
            };
            let mut server = None;
            match name {
                "invalid" => std::fs::write(&path, b"{").unwrap(),
                "stale" | "unauthorized" | "running" => {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    want.url = format!("http://{}", listener.local_addr().unwrap());
                    let unauthorized = name == "unauthorized";
                    let app = axum::Router::new().route(
                        "/",
                        any(move |headers: HeaderMap| async move {
                            let auth = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_owned();
                            if auth != "Bearer test-token" || unauthorized {
                                return StatusCode::UNAUTHORIZED;
                            }
                            // MCP 探测可能返回 405, 连接是否可用仍由握手确认。
                            StatusCode::METHOD_NOT_ALLOWED
                        }),
                    );
                    if name == "stale" {
                        drop(listener);
                    } else {
                        server = Some(tokio::spawn(async move {
                            let _ = axum::serve(listener, app).await;
                        }));
                    }
                    std::fs::write(&path, serde_json::to_vec(&want).unwrap()).unwrap();
                }
                _ => {}
            }

            let started = std::time::Instant::now();
            let got = running_mcp(&path).await;
            if name == "running" {
                assert_eq!(got.unwrap(), want, "{name}");
            } else {
                let err = got.unwrap_err();
                assert!(
                    matches!(err, McpBridgeError::Unavailable),
                    "{name}: {err:?}"
                );
                assert_eq!(err.code(), 2141);
            }
            // Windows 上连已关闭的本机端口要重试约 2 秒才报拒绝, 探测自己有 2 秒超时;
            // 留足慢机器的余量, 只防「等桌面端启动」那种几十秒的等待。
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "{name}: bridge waited instead of failing promptly"
            );
            if let Some(server) = server {
                server.abort();
            }
        }
    }
}
