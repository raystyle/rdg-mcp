//! rdg-app MCP 面：rmcp ServerHandler 工具集，持有 Loco `AppContext`。
//! PoC-7：检索引擎换 lancedb（S3 解耦），工具面行为不变。
//!
//! 挂载方式见 `app.rs` 的 `Hooks::after_routes`：
//! `StreamableHttpService` nest 到 `/mcp`，与 Web/REST 路由同进程共存。

use loco_rs::app::AppContext;
use loco_rs::bgworker::BackgroundWorker as _;
use rdg_core::search::lance as lance_engine;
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

    /// 持锁执行闭包（lancedb 引擎挂 SharedStore 的 Mutex 里）。
    fn with_engine<T>(
        &self,
        f: impl FnOnce(&rdg_core::search::engine::Engine) -> T,
    ) -> Option<T> {
        let guard = self
            .ctx
            .shared_store
            .get_ref::<std::sync::Arc<rdg_core::search::engine::Engine>>()?;
        Some(f(&guard))
    }

    /// 引擎是否就位（未就位 = 启动时连接失败）。
    fn engine_ready(&self) -> bool {
        self.ctx
            .shared_store
            .contains::<std::sync::Arc<rdg_core::search::engine::Engine>>()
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
    /// 应用与桥接状态。
    #[tool(description = "Get rdg-mcp app status: environment, database connectivity, index size, search engine state.")]
    async fn get_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let db_ok = self.ctx.db.ping().await.is_ok();
        let has_queue = self.ctx.queue_provider.is_some();
        let engine = self.engine_ready();
        let index_chunks = if engine {
            self.with_engine(|e| {
                futures::executor::block_on(lance_engine::count(&e.table)).unwrap_or(0)
            })
            .unwrap_or(0)
        } else {
            0
        };
        let payload = serde_json::json!({
            "app": env!("CARGO_CRATE_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "environment": self.ctx.environment.to_string(),
            "db_connected": db_ok,
            "queue_available": has_queue,
            "search_engine": if engine { "lancedb" } else { "unavailable" },
            "index_chunks": index_chunks,
        });
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(
                serde_json::to_string_pretty(&payload).unwrap_or_default(),
            ),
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

    /// 文本入库：假嵌入 + FTS 双路索引（lancedb）。
    #[tool(description = "Ingest a text chunk into the search index (vector + FTS in lancedb on S3). Returns the chunk id and index size.")]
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
        let result = self.with_engine(|e| {
            futures::executor::block_on(async {
                lance_engine::add_rows(
                    &e.table,
                    vec![(id.clone(), embedding, args.text.clone())],
                )
                .await?;
                lance_engine::count(&e.table).await
            })
        });
        match result {
            Some(Ok(total)) => Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ingested": id,
                        "index_chunks": total,
                    }))
                    .unwrap_or_default(),
                ),
            ])),
            Some(Err(err)) => Ok(CallToolResult::error(vec![
                rmcp::model::ContentBlock::text(format!("ingest failed: {err}")),
            ])),
            None => Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                "search engine not initialized".to_string(),
            )])),
        }
    }

    /// 混合检索：auto/keyword/vector/hybrid 四模式（lancedb S3）。
    #[tool(description = "Search ingested text chunks. Modes: keyword (FTS exact), vector (semantic cosine), hybrid (RRF fused, default via auto). Returns hits with id/text/score.")]
    async fn search_content(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let top_k = args.top_k.unwrap_or(10);
        let mode = args.mode.as_deref().unwrap_or("auto");
        let query = &args.query;
        let embedding = rdg_core::search::fake_embedding(query, 64);
        let search_mode = match mode {
            "keyword" => Some(rdg_core::search::SearchMode::Keyword),
            "vector" => Some(rdg_core::search::SearchMode::Vector),
            _ => None, // auto 与 hybrid 同路（两路融合）
        };
        let result = self.with_engine(|e| {
            futures::executor::block_on(async {
                match search_mode {
                    Some(m) => lance_engine::search(&e.table, m, query, &embedding, top_k).await,
                    None => lance_engine::search_hybrid(&e.table, query, &embedding, top_k).await,
                }
            })
        });
        let hits = match result {
            Some(Ok(h)) => h,
            Some(Err(err)) => {
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("search failed: {err}"),
                )]))
            }
            None => {
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    "search engine not initialized".to_string(),
                )]))
            }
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

    /// 下载入库（核心回路）：直链 → S3 留档 → 提取分块 → 索引。
    #[tool(description = "Download a document URL (txt/md/html/pdf), archive it to S3, extract text, chunk and index it. Runs in background; check ingest_status. Returns queued: true.")]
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
        let index_chunks = if self.engine_ready() {
            self.with_engine(|e| {
                futures::executor::block_on(lance_engine::count(&e.table)).unwrap_or(0)
            })
            .unwrap_or(0)
        } else {
            0
        };
        let payload = serde_json::json!({
            "completed": stats.completed.load(std::sync::atomic::Ordering::Relaxed),
            "failed": stats.failed.load(std::sync::atomic::Ordering::Relaxed),
            "index_chunks": index_chunks,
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
            "rdg-mcp: document library MCP. Start with ingest_text or \
             download_and_ingest to add content, then search_content to \
             retrieve. get_status shows engine state."
                .to_string(),
        )
    }
}
