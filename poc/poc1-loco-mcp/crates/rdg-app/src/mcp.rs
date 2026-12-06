//! rdg-app MCP 面：rmcp ServerHandler 工具集，持有 Loco `AppContext`。
//! PoC-7：检索引擎换 lancedb（S3 解耦），工具面行为不变。
//!
//! 挂载方式见 `app.rs` 的 `Hooks::after_routes`：
//! `StreamableHttpService` nest 到 `/mcp`，与 Web/REST 路由同进程共存。

use loco_rs::app::AppContext;
use loco_rs::bgworker::BackgroundWorker as _;
use opentelemetry::trace::{Span, Status, Tracer as _};
use opentelemetry::KeyValue;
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

/// 工具调用 span 守卫（PoC-9 traces 面）：遥测未启用时全局 tracer 是
/// Noop（`set_tracer_provider` 未调），BoxedSpan 天然零开销——无需分支。
/// 一次调用一个 span——工具名 = span 名 + mcp.tool 属性；
/// Drop 时自动 end（异步路径不漏）；错误面用 `mark_error` 显式记。
struct ToolSpan {
    span: opentelemetry::global::BoxedSpan,
}

impl ToolSpan {
    fn start(tool: &'static str) -> Self {
        let tracer = opentelemetry::global::tracer("rdg-mcp/mcp");
        let span = tracer
            .span_builder(tool)
            .with_kind(opentelemetry::trace::SpanKind::Internal)
            .with_attributes([KeyValue::new("mcp.tool", tool)])
            .start(&tracer);
        Self { span }
    }

    fn mark_error(&mut self, msg: &str) {
        self.span.set_status(Status::error(msg.to_string()));
    }
}

impl Drop for ToolSpan {
    fn drop(&mut self) {
        self.span.end();
    }
}

impl McpServer {
    pub fn new(ctx: AppContext) -> Self {
        Self { ctx }
    }

    /// 取引擎 Arc（SharedStore；lance Table 内部自管并发，无锁读多写少）。
    fn engine(
        &self,
    ) -> Option<std::sync::Arc<rdg_core::search::engine::Engine>> {
        self.ctx
            .shared_store
            .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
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

/// delete_document 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteDocArgs {
    /// 入库文件名（chunk id 前缀，如 python docker handbook.pdf）。
    pub filename: String,
}

/// collect_and_ingest 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CollectArgs {
    /// 种子 URL：arxiv abs/pdf 页、站点 llms.txt、GitHub 仓地址。
    /// 非三源 URL 回落单直链入库（同 download_and_ingest）。
    pub url: String,
}

/// zlib_search 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ZlibSearchArgs {
    /// 检索词（书名/作者/ISBN）。
    pub query: String,
    /// 扩展过滤（pdf/epub/…，可重复）。
    #[serde(default)]
    pub extensions: Option<Vec<String>>,
    /// 页码（从 1 起）。
    #[serde(default)]
    pub page: Option<u32>,
    /// 每页条数（1-50，缺省 10）。
    #[serde(default)]
    pub count: Option<u32>,
}

/// zlib_ingest 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ZlibIngestArgs {
    /// 书目引用（zlib_search 结果的 id:hash）。
    pub reference: String,
}

/// collect_start 工具参数（PoC-13 后台任务式采集器）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CollectStartArgs {
    /// 采集源：arxiv | llms_txt | github。
    pub source: String,
    /// 种子：arxiv 逗号/空白分隔的 id 或 URL 列表；
    /// llms_txt 的站点 llms.txt URL；github 的仓库地址。
    pub seed: String,
}

/// collect_status 工具参数。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CollectStatusArgs {
    /// 任务 id（collect_start 返回；0 = 最近任务）。
    #[serde(default)]
    pub job_id: i32,
}

#[tool_router]
impl McpServer {
    /// 应用与桥接状态。
    #[tool(description = "Get rdg-mcp app status: environment, database connectivity, index size, search engine and embedder state.")]
    async fn get_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let db_ok = self.ctx.db.ping().await.is_ok();
        let has_queue = self.ctx.queue_provider.is_some();
        let engine = self.engine_ready();
        let embedder = rdg_core::search::embedder::Embedder::from_env();
        let index_chunks = match self.engine() {
            Some(engine) => lance_engine::count(&engine.table).await.unwrap_or(0),
            None => 0,
        };
        let payload = serde_json::json!({
            "app": env!("CARGO_CRATE_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "environment": self.ctx.environment.to_string(),
            "db_connected": db_ok,
            "queue_available": has_queue,
            "search_engine": if engine { "lancedb" } else { "unavailable" },
            "embedder": format!("{embedder:?}").to_lowercase(),
            "embedder_dim": embedder.dim(),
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
        let mut _span = ToolSpan::start("ingest_text");
        let id = if args.id.trim().is_empty() {
            format!("chunk-{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0))
        } else {
            args.id
        };
        let embedder = rdg_core::search::embedder::Embedder::from_env();
        let embedding = embedder.embed_passage(&args.text);
        let result = match self.engine() {
            Some(e) => {
                let table = e.table.clone();
                let added = lance_engine::add_rows(
                    &e.table,
                    vec![(id.clone(), embedding, args.text.clone())],
                )
                .await;
                Some(match added {
                    Ok(()) => lance_engine::count(&table).await,
                    Err(err) => Err(err),
                })
            }
            None => None,
        };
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
            Some(Err(err)) => {
                _span.mark_error(&err.to_string());
                Ok(CallToolResult::error(vec![
                    rmcp::model::ContentBlock::text(format!("ingest failed: {err}")),
                ]))
            }
            None => {
                _span.mark_error("search engine not initialized");
                Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    "search engine not initialized".to_string(),
                )]))
            }
        }
    }

    /// 混合检索：auto/keyword/vector/hybrid 四模式（lancedb S3）。
    #[tool(description = "Search ingested text chunks. Modes: keyword (FTS exact), vector (semantic cosine), hybrid (RRF fused, default via auto). Returns hits with id/text/score.")]
    async fn search_content(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("search_content");
        let top_k = args.top_k.unwrap_or(10);
        let mode = args.mode.as_deref().unwrap_or("auto");
        let query = &args.query;
        let embedding = rdg_core::search::embedder::Embedder::from_env().embed_query(query);
        let search_mode = match mode {
            "keyword" => Some(rdg_core::search::SearchMode::Keyword),
            "vector" => Some(rdg_core::search::SearchMode::Vector),
            _ => None, // auto 与 hybrid 同路（两路融合）
        };
        let result = match self.engine() {
            Some(engine) => {
                let table = engine.table.clone();
                let r = match search_mode {
                    Some(m) => lance_engine::search(&table, m, query, &embedding, top_k).await,
                    None => lance_engine::search_hybrid(&table, query, &embedding, top_k).await,
                };
                Some(r)
            }
            None => None,
        };
        let hits = match result {
            Some(Ok(h)) => h,
            Some(Err(err)) => {
                _span.mark_error(&err.to_string());
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("search failed: {err}"),
                )]))
            }
            None => {
                _span.mark_error("search engine not initialized");
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    "search engine not initialized".to_string(),
                )]))
            }
        };
        _span
            .span
            .add_event("hits".to_string(), vec![KeyValue::new("count", hits.len() as i64)]);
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
        let mut _span = ToolSpan::start("download_and_ingest");
        if !args.url.starts_with("http://") && !args.url.starts_with("https://") {
            _span.mark_error("url must be http/https direct link");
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

    /// 采集入库（PoC-12）：arxiv / llms.txt / GitHub 三源展开为直链
    /// 批，逐个入队既有 ingest 管线（s3_key 去重——重复采集 = 刷新）。
    #[tool(description = "Collect from a seed URL into the library. Sources: arxiv (abs/pdf page -> paper PDF), llms.txt (site doc listing -> every page), GitHub (repo -> README + all markdown). Non-matching URLs fall back to direct download. Re-collection is idempotent (s3_key dedup). Returns queued URL count and note.")]
    async fn collect_and_ingest(
        &self,
        Parameters(args): Parameters<CollectArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("collect_and_ingest");
        if !args.url.starts_with("http://") && !args.url.starts_with("https://") {
            _span.mark_error("url must be http/https");
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                "url must be http/https".to_string(),
            )]));
        }
        // 展开失败（如 GitHub API 限流）如实返回——采集器不吞错
        let collected = match rdg_core::collect::collect(&args.url).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                // 非三源：回落单直链（与 download_and_ingest 同路）
                return self.download_and_ingest(Parameters(DownloadIngestArgs {
                    url: args.url,
                }))
                .await;
            }
            Err(e) => {
                _span.mark_error(&e);
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("collect failed: {e}"),
                )]));
            }
        };
        let total = collected.urls.len();
        for url in collected.urls {
            crate::workers::ingest::IngestWorker::perform_later(
                &self.ctx,
                crate::workers::ingest::IngestWorkerArgs { url },
            )
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(format!("enqueue: {e}"), None))?;
        }
        _span
            .span
            .add_event("queued".to_string(), vec![opentelemetry::KeyValue::new("urls", total as i64)]);
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "queued": total,
                "note": collected.note,
                "hint": "poll ingest_status; re-collect is idempotent",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// Z-Library 检索（PoC-12b：EAPI 原生协议）。    #[tool(description = "Search Z-Library books via native EAPI protocol. Returns id:hash references, titles, authors, year, extension, size. Login: RDG_ZLIB_EMAIL/PASSWORD env or session file; session-expired errors are reported as such.")]
    async fn zlib_search(
        &self,
        Parameters(args): Parameters<ZlibSearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("zlib_search");
        let client = match rdg_core::zlib::EapiClient::ready().await {
            Ok(c) => c,
            Err(e) => {
                _span.mark_error(&e.to_string());
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("zlib: {e}"),
                )]));
            }
        };
        let exts = args.extensions.unwrap_or_default();
        let ext_refs: Vec<&str> = exts.iter().map(|s| s.as_str()).collect();
        let result = match client
            .search(
                &args.query,
                args.page.unwrap_or(1),
                args.count.unwrap_or(10),
                &ext_refs,
            )
            .await
        {
            Ok(r) => r,
            Err(e) => {
                _span.mark_error(&e.to_string());
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("zlib search: {e}"),
                )]));
            }
        };
        let books: Vec<serde_json::Value> = result
            .books
            .iter()
            .map(|b| {
                serde_json::json!({
                    "reference": format!("{}:{}", b.id, b.hash),
                    "title": b.title,
                    "author": b.author,
                    "year": b.year,
                    "language": b.language,
                    "extension": b.extension,
                    "size": b.filesize,
                })
            })
            .collect();
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "books": books,
                "page": result.page,
                "total_pages": result.total_pages,
                "hint": "pass a book's reference to zlib_ingest",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// Z-Library 下载入库（PoC-12b：EAPI 下载直通 ingest 管线）。
    #[tool(description = "Download a Z-Library book by id:hash reference (from zlib_search) and ingest it: S3 archive + text extraction + e5 index. PDF is searchable immediately; epub/mobi extraction is planned. Returns chunks count.")]
    async fn zlib_ingest(
        &self,
        Parameters(args): Parameters<ZlibIngestArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("zlib_ingest");
        let Some((id, hash)) = args.reference.split_once(':') else {
            _span.mark_error("reference must be id:hash");
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                "reference must be id:hash (from zlib_search)".to_string(),
            )]));
        };
        let client = match rdg_core::zlib::EapiClient::ready().await {
            Ok(c) => c,
            Err(e) => {
                _span.mark_error(&e.to_string());
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("zlib: {e}"),
                )]));
            }
        };
        let (filename, content_type, bytes) = match client.download(id, hash).await {
            Ok(d) => d,
            Err(e) => {
                _span.mark_error(&e.to_string());
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("zlib download: {e}"),
                )]));
            }
        };
        let (key, n, skipped) = crate::controllers::upload::ingest_bytes(
            &self.ctx, &filename, &content_type, &bytes,
        )
        .await
        .map_err(|e| rmcp::ErrorData::internal_error(format!("ingest: {e}"), None))?;
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "s3_key": key,
                "chunks": n,
                "skipped": skipped,
                "hint": "search_content to query the new book",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// 入库进度：完成/失败计数与索引规模。
    #[tool(description = "Ingest pipeline stats: completed/failed counts and current index size.")]
    async fn ingest_status(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let stats = &crate::workers::ingest::INGEST_STATS;
        let index_chunks = match self.engine() {
            Some(engine) => lance_engine::count(&engine.table).await.unwrap_or(0),
            None => 0,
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

    /// 启动采集任务（PoC-13：后台带状态任务式）。
    #[tool(description = "Start a background collection job. Sources: arxiv (batch: comma/space separated ids or URLs), llms_txt (site's llms.txt URL — mirrors every linked page), github (repo URL — all its markdown). Returns job_id; poll collect_status. Re-running the same seed is idempotent (s3_key dedup).")]
    async fn collect_start(
        &self,
        Parameters(args): Parameters<CollectStartArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("collect_start");
        let source = args.source.trim().to_ascii_lowercase();
        let seed = args.seed.trim().to_string();
        // 种子预检（展开逻辑本地先验，坏种子不入队）
        match source.as_str() {
            "arxiv" => {
                if seed.is_empty() {
                    _span.mark_error("arxiv seed 为空（id 列表）");
                    return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        "arxiv seed: 逗号/空白分隔的 id 或 URL 列表".to_string(),
                    )]));
                }
            }
            "llms_txt" => {
                if !seed.starts_with("http") {
                    _span.mark_error("llms_txt seed 须 URL");
                    return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        "llms_txt seed: 站点 llms.txt URL".to_string(),
                    )]));
                }
            }
            "github" => {
                if !seed.starts_with("https://github.com/") {
                    _span.mark_error("github seed 须仓库地址");
                    return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        "github seed: https://github.com/owner/repo".to_string(),
                    )]));
                }
            }
            other => {
                _span.mark_error(&format!("未知源 {other}"));
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    format!("source 须 arxiv | llms_txt | github，不是 {other}"),
                )]));
            }
        }
        // 落任务行 + 派 worker
        use sea_orm::ActiveModelTrait;
        let now = chrono::Utc::now();
        let job = crate::models::collect_jobs::ActiveModel {
            source: sea_orm::Set(source),
            seed: sea_orm::Set(seed),
            status: sea_orm::Set("pending".to_string()),
            progress: sea_orm::Set(0),
            total: sea_orm::Set(0),
            error: sea_orm::Set(None),
            created_at: sea_orm::Set(now.into()),
            updated_at: sea_orm::Set(now.into()),
            ..Default::default()
        };
        let job = job
            .insert(&self.ctx.db)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(format!("job insert: {e}"), None))?;
        crate::workers::collect::CollectWorker::perform_later(
            &self.ctx,
            crate::workers::collect::CollectWorkerArgs { job_id: job.id },
        )
        .await
        .map_err(|e| rmcp::ErrorData::internal_error(format!("enqueue: {e}"), None))?;
        _span.span.add_event(
            "job".to_string(),
            vec![opentelemetry::KeyValue::new("job_id", job.id as i64)],
        );
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job.id,
                "source": job.source,
                "status": job.status,
                "hint": "poll collect_status",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// 采集任务状态（PoC-13）。
    #[tool(description = "Get collection job status: source, seed, status (pending/running/done/failed), progress/total, error. job_id 0 = latest job.")]
    async fn collect_status(
        &self,
        Parameters(args): Parameters<CollectStatusArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("collect_status");
        use sea_orm::{EntityTrait, QueryOrder};
        let job = if args.job_id > 0 {
            crate::models::collect_jobs::Entity::find_by_id(args.job_id)
                .one(&self.ctx.db)
                .await
                .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?
        } else {
            crate::models::collect_jobs::Entity::find()
                .order_by_desc(crate::models::collect_jobs::Column::Id)
                .one(&self.ctx.db)
                .await
                .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?
        };
        let Some(job) = job else {
            _span.mark_error("job not found");
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                format!("job {} 不存在", args.job_id),
            )]));
        };
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job.id,
                "source": job.source,
                "seed": job.seed,
                "status": job.status,
                "progress": job.progress,
                "total": job.total,
                "error": job.error,
            }))
            .unwrap_or_default(),
        )]))
    }

    /// 删文档（PoC-11 治理面）：按文件名删索引 chunk + entries 行。
    #[tool(description = "Delete an ingested document from the index by filename (chunk id prefix) and its entries row. Returns deleted chunk count. Does not touch the S3 archive.")]
    async fn delete_document(
        &self,
        Parameters(args): Parameters<DeleteDocArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("delete_document");
        let key = format!("ingest/{}", args.filename);
        let deleted = match self.engine() {
            Some(engine) => match lance_engine::delete_by_id_prefix(&engine.table, &args.filename).await {
                Ok(n) => n,
                Err(err) => {
                    _span.mark_error(&err.to_string());
                    return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        format!("delete failed: {err}"),
                    )]));
                }
            },
            None => {
                _span.mark_error("search engine not initialized");
                return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                    "search engine not initialized".to_string(),
                )]));
            }
        };
        // entries 行同删（缺席不报错——孤儿清理场景）
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
        let _ = crate::models::entries::Entity::delete_many()
            .filter(crate::models::entries::Column::S3Key.eq(&key))
            .exec(&self.ctx.db)
            .await;
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "deleted_chunks": deleted,
                "s3_key": key,
                "note": "index + entries removed; S3 archive kept",
            }))
            .unwrap_or_default(),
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
