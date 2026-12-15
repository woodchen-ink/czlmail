use crate::AppError;

/// 桥的错误。只有 2141 与 Go 版相同; 其余在 Go 版只打到 stderr, 这里新编 2142–2143。
#[derive(Debug, thiserror::Error)]
pub enum McpBridgeError {
    #[error("mcp_unavailable: start CZL Mail and enable MCP in AI Assistant settings")]
    Unavailable,
    /// 连上了端点, 但 MCP 握手或列工具失败。
    #[error("connect to CZL Mail")]
    Connect(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// stdio 一侧的服务出错。
    #[error("serve stdio")]
    Serve(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl McpBridgeError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Unavailable => 2141,
            Self::Connect(_) => 2142,
            Self::Serve(_) => 2143,
        }
    }
}

impl From<McpBridgeError> for AppError {
    fn from(err: McpBridgeError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::error!(error = %err, %cause, "mcp bridge");
        }
        AppError::new(err.code(), err.to_string())
    }
}
