//! PoC-1 MCP 面：rmcp ServerHandler 工具集，持有 Loco `AppContext`
//! 证明 DI 状态桥接成立（工具能读到应用的 db/environment/config）。
//!
//! 挂载方式见 `app.rs` 的 `Hooks::after_routes`：
//! `StreamableHttpService` nest 到 `/mcp`，与 Web/REST 路由同进程共存。

use loco_rs::app::AppContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars;
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;
/// MCP server：一个会话一个实例，持有 Loco 应用上下文的克隆。
#[derive(Clone)]
pub struct McpServer {
    ctx: AppContext,
}

impl McpServer {
    pub fn new(ctx: AppContext) -> Self {
        Self { ctx }
    }
}

/// echo 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EchoArgs {
    /// 要原样返回的文本。
    pub text: String,
}

#[tool_router]
impl McpServer {
    /// 应用与桥接状态：读 AppContext 的 environment / db / 队列与缓存状态。
    #[tool(description = "Get rdg-mcp PoC app status: environment, database connectivity, queue and cache state. Proves the Loco AppContext is bridged into the MCP tool layer.")]
    async fn get_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let db_ok = self.ctx.db.ping().await.is_ok();
        let has_queue = self.ctx.queue_provider.is_some();
        let payload = serde_json::json!({
            "app": env!("CARGO_CRATE_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "environment": self.ctx.environment.to_string(),
            "db_connected": db_ok,
            "queue_available": has_queue,
        });
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(serde_json::to_string_pretty(&payload).unwrap_or_default()),
        ]))
    }

    /// 回声工具：验证 MCP 调用回路（不碰状态）。
    #[tool(description = "Echo the given text back. Smoke-tests the MCP tool call round trip without touching app state.")]
    async fn echo(
        &self,
        Parameters(args): Parameters<EchoArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(args.text),
        ]))
    }
}

#[tool_handler]
impl ServerHandler for McpServer {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        rmcp::model::ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_server_info(rmcp::model::Implementation::from_build_env())
        .with_instructions(
            "rdg-mcp PoC-1: Loco x rmcp bridge. Use get_status to verify \
             AppContext bridging; use echo for a round-trip smoke test."
                .to_string(),
        )
    }
}
