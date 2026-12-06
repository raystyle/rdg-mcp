//! PoC-1 MCP 面：rmcp ServerHandler 工具集，持有 Loco `AppContext`
//! 证明 DI 状态桥接成立（工具能读到应用的 db/environment/config）。
//!
//! 挂载方式见 `app.rs` 的 `Hooks::after_routes`：
//! `StreamableHttpService` nest 到 `/mcp`，与 Web/REST 路由同进程共存。

use loco_rs::app::AppContext;
use loco_rs::bgworker::BackgroundWorker as _;
use rdg_core::search::SearchIndex as _;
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

    /// 持锁执行闭包（索引挂 SharedStore 的 Mutex 里）。
    fn with_index<T>(&self, f: impl FnOnce(&mut rdg_core::search::SqliteIndex) -> T) -> Option<T> {
        let guard = self
            .ctx
            .shared_store
            .get_ref::<std::sync::Mutex<rdg_core::search::SqliteIndex>>()?;
        let mut idx = guard.lock().unwrap_or_else(|p| p.into_inner());
        Some(f(&mut idx))
    }

    fn index_len(&self) -> usize {
        self.with_index(|idx| idx.len()).unwrap_or(0)
    }
}

/// echo 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EchoArgs {
    /// 要原样返回的文本。
    pub text: String,
}

/// ingest_text 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IngestArgs {
    /// 文本块 id（留空自动生成）。
    #[serde(default)]
    pub id: String,
    /// 要入库的文本。
    pub text: String,
}

/// search_content 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// 查询（中英文、关键词或自然语言）。
    pub query: String,
    /// auto（缺省：两路都查融合）/ keyword / vector / hybrid。
    #[serde(default)]
    pub mode: Option<String>,
    /// 最多返回条数（缺省 10）。
    #[serde(default)]
    pub top_k: Option<usize>,
}

/// download_and_ingest 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DownloadIngestArgs {
    /// 要入库的直链 URL（http/https 的 txt/md/html）。
    pub url: String,
}

#[tool_router]
impl McpServer {
    /// 应用与桥接状态：读 AppContext 的 environment / db / 队列与缓存状态。
    #[tool(description = "Get rdg-mcp app status: environment, database connectivity, index size, queue state.")]
    async fn get_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let db_ok = self.ctx.db.ping().await.is_ok();
        let has_queue = self.ctx.queue_provider.is_some();
        let index_len = self.index_len();
        let payload = serde_json::json!({
            "app": env!("CARGO_CRATE_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "environment": self.ctx.environment.to_string(),
            "index_chunks": index_len,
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

    /// 文本入库：假嵌入 + FTS 双路索引（PoC-4 管线验证）。
    #[tool(description = "Ingest a text chunk into the search index (keyword + vector). Returns the chunk id and index size.")]
    async fn ingest_text(
        &self,
        Parameters(args): Parameters<IngestArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let id = if args.id.trim().is_empty() {
            format!("chunk-{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0))
        } else {
            args.id
        };
        let embedding = rdg_core::search::fake_embedding(&args.text, 64);
        let (stored_id, total) = match self.with_index(|idx| {
            idx.add(&id, &args.text, Some(&embedding));
            (id.clone(), idx.len())
        }) {
            Some(v) => v,
            None => {
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    "index not initialized".to_string(),
                )]))
            }
        };
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "ingested": stored_id,
                "index_chunks": total,
            }))
            .unwrap_or_default(),
        )]))
    }

    /// 混合检索：auto/keyword/vector/hybrid 四模式（PoC-4 检索内核验证）。
    #[tool(description = "Search ingested text chunks. Modes: keyword (FTS exact), vector (semantic cosine), hybrid (RRF fused, default via auto). Returns hits with id/text/score.")]
    async fn search_content(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let top_k = args.top_k.unwrap_or(10);
        let mode = args.mode.as_deref().unwrap_or("auto");
        let query = &args.query;
        let embedding = rdg_core::search::fake_embedding(query, 64);
        let hits = match self.with_index(|idx| match mode {
            "keyword" => idx.search_keyword(query, top_k),
            "vector" => idx.search_vector(&embedding, top_k),
            _ => idx.search_hybrid(query, &embedding, top_k),
        }) {
            Some(h) => h,
            None => Vec::new(),
        };
        let payload = serde_json::json!({
            "mode": mode,
            "count": hits.len(),
            "hits": hits,
        });
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )]))
    }

    /// 下载入库（PoC-5 核心回路）：直链 → S3 留档 → 提取分块 → 索引。
    #[tool(description = "Download a document URL (txt/md/html), archive it to S3, extract text, chunk and index it. Runs in background; check ingest_status. Returns queued: true.")]
    async fn download_and_ingest(
        &self,
        Parameters(args): Parameters<DownloadIngestArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if !args.url.starts_with("http://") && !args.url.starts_with("https://") {
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                "url must be http/https direct link".to_string(),
            )]));
        }
        crate::workers::ingest::IngestWorker::perform_later(
            &self.ctx,
            crate::workers::ingest::IngestWorkerArgs { url: args.url },
        )
        .await
        .map_err(|e| rmcp::ErrorData::internal_error(format!("enqueue: {e}"), None))?;
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "queued": true,
                "hint": "poll ingest_status; then search_content",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// 入库进度：完成/失败计数与索引规模。
    #[tool(description = "Ingest pipeline stats: completed/failed counts and current index size.")]
    async fn ingest_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let stats = &crate::workers::ingest::INGEST_STATS;
        let payload = serde_json::json!({
            "completed": stats.completed.load(std::sync::atomic::Ordering::Relaxed),
            "failed": stats.failed.load(std::sync::atomic::Ordering::Relaxed),
            "index_chunks": self.index_len(),
        });
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )]))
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
