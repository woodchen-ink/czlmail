//! stdio 一侧的 MCP 服务: 启动时向桌面端取一次工具清单, 之后把每次调用原样转发。

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{Peer, RequestContext, RoleClient, RoleServer};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt};

use super::{McpBridgeError, info_path, running_mcp};

/// stdio 上单条消息的上限 (同 Go 版 48 MiB): 附件图片以 base64 经工具结果传回。
const MAX_MESSAGE: usize = 48 << 20;

/// 运行 stdio 桥, 返回进程退出码。`version` 用于向客户端报告实现版本。
pub async fn run(version: &str) -> i32 {
    match serve(version).await {
        Ok(()) => 0,
        Err(err) => {
            // 桥是命令行进程, 错误给 MCP 客户端的日志看 (stdout 是协议通道)。
            match std::error::Error::source(&err) {
                Some(cause) => eprintln!("czlmail mcp: {} {err}: {cause}", err.code()),
                None => eprintln!("czlmail mcp: {} {err}", err.code()),
            }
            1
        }
    }
}

async fn serve(version: &str) -> Result<(), McpBridgeError> {
    let path = info_path().map_err(|_| McpBridgeError::Unavailable)?;
    let info = running_mcp(&path).await?;

    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| McpBridgeError::Connect(Box::new(e)))?;
    let transport = StreamableHttpClientTransport::with_client(
        http,
        StreamableHttpClientTransportConfig::with_uri(info.url)
            .auth_header(info.token)
            .max_sse_event_size(MAX_MESSAGE)
            .max_json_response_size(MAX_MESSAGE),
    );
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("czlmail-bridge", version),
    )
    .serve(transport)
    .await
    .map_err(|e| McpBridgeError::Connect(Box::new(e)))?;
    let upstream = client.peer().clone();
    let tools = upstream
        .list_all_tools()
        .await
        .map_err(|e| McpBridgeError::Connect(Box::new(e)))?;

    let bridge = Bridge {
        upstream,
        tools,
        info: ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("czlmail", version).with_title("CZL Mail")),
    };
    let stdio = AsyncRwTransport::new_server(tokio::io::stdin(), tokio::io::stdout())
        .with_max_line_length(MAX_MESSAGE);
    let server = bridge
        .serve(stdio)
        .await
        .map_err(|e| McpBridgeError::Serve(Box::new(e)))?;
    let result = server.waiting().await;
    let _ = client.cancel().await;
    result
        .map(drop)
        .map_err(|e| McpBridgeError::Serve(Box::new(e)))
}

/// 转发到桌面端的 MCP 服务。工具清单在启动时取一次 (同 Go 版)。
struct Bridge {
    upstream: Peer<RoleClient>,
    tools: Vec<Tool>,
    info: ServerConfig,
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        self.info.clone()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if !self.tools.iter().any(|t| t.name == request.name) {
            return Err(McpError::invalid_params(
                format!("unknown tool {:?}", request.name),
                None,
            ));
        }
        // 只转发工具名与参数, 同 Go 版。
        let mut params = CallToolRequestParams::new(request.name);
        if let Some(arguments) = request.arguments {
            params = params.with_arguments(arguments);
        }
        self.upstream
            .call_tool_once(params)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))
    }
}
