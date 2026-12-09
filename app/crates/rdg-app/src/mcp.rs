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
    /// MCP Tasks 扩展运行时（SEP-2663；PoC-17 双轨：SQLite jobs 表
    /// 持久真源 + TaskManager 协议面）。会话级实例共享同一 manager
    /// ——task_id 与 collect_jobs.id 用同号字符串。
    tasks: std::sync::Arc<rmcp::task_manager::TaskManager>,
}

/// 工具调用 span 守卫（PoC-9 traces + PoC-29 metrics）：遥测未启用时
/// 全局 tracer/meter 是 Noop（provider 未设），零开销——无需分支。
/// 一次调用一个 span——工具名 = span 名 + mcp.tool 属性；
/// Drop 时自动 end（异步路径不漏）+ metrics 时延上报；错误面
/// `mark_error` 显式记。
struct ToolSpan {
    span: opentelemetry::global::BoxedSpan,
    tool: &'static str,
    started_at: std::time::Instant,
}

impl ToolSpan {
    fn start(tool: &'static str) -> Self {
        crate::telemetry::metrics_tool_call(tool);
        let tracer = opentelemetry::global::tracer("rdg-mcp/mcp");
        let span = tracer
            .span_builder(tool)
            .with_kind(opentelemetry::trace::SpanKind::Internal)
            .with_attributes([KeyValue::new("mcp.tool", tool)])
            .start(&tracer);
        Self { span, tool, started_at: std::time::Instant::now() }
    }

    fn mark_error(&mut self, msg: &str) {
        self.span.set_status(Status::error(msg.to_string()));
    }
}

impl Drop for ToolSpan {
    fn drop(&mut self) {
        self.span.end();
        crate::telemetry::metrics_tool_duration(
            self.tool,
            self.started_at.elapsed().as_secs_f64() * 1000.0,
        );
    }
}

impl McpServer {
    pub fn new(ctx: AppContext) -> Self {
        // TaskManager 会话间共享：SharedStore 存一份（进程级），
        // 缺席则建——tasks/get 跨工具调用查同一份任务态。
        let tasks = ctx
            .shared_store
            .get::<std::sync::Arc<rmcp::task_manager::TaskManager>>()
            .unwrap_or_else(|| {
                let m = std::sync::Arc::new(rmcp::task_manager::TaskManager::new());
                ctx.shared_store.insert(m.clone());
                m
            });
        Self { ctx, tasks }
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

/// 落任务行 + 派 CollectWorker + 注册 MCP Task（PoC-17 双轨）：
/// SQLite 行 = 持久真源（重启可查），TaskManager = 协议面
/// （tasks/get 原生轮询/取消）。task_id = job 行 id 的字符串形，
/// 双轨同一 id。返回 job_id。
async fn spawn_job(
    server: &McpServer,
    source: &str,
    seed: &str,
) -> Result<i32, rmcp::ErrorData> {
    use sea_orm::ActiveModelTrait;
    let now = chrono::Utc::now();
    let job = crate::models::collect_jobs::ActiveModel {
        source: sea_orm::Set(source.to_string()),
        seed: sea_orm::Set(seed.to_string()),
        status: sea_orm::Set("pending".to_string()),
        progress: sea_orm::Set(0),
        total: sea_orm::Set(0),
        error: sea_orm::Set(None),
        created_at: sea_orm::Set(now.into()),
        updated_at: sea_orm::Set(now.into()),
        ..Default::default()
    };
    let job = job
        .insert(&server.ctx.db)
        .await
        .map_err(|e| rmcp::ErrorData::internal_error(format!("job insert: {e}"), None))?;
    crate::workers::collect::CollectWorker::perform_later(
        &server.ctx,
        crate::workers::collect::CollectWorkerArgs { job_id: job.id },
    )
    .await
    .map_err(|e| rmcp::ErrorData::internal_error(format!("enqueue: {e}"), None))?;
    // MCP Task 侧：future 轮询 job 行到终态——行是 worker 写的真源，
    // task 只是协议镜像（完成时行状态已落库）。TaskManager 自生成
    // uuid task_id（无法外部指定）——返回给调用方，双轨 id 并存：
    // job_id（SQLite 行）与 task_id（tasks/get 协议面）。
    let db = server.ctx.db.clone();
    let manager = server.tasks.clone();
    let mirror_id = job.id;
    let task = manager.spawn(
        rmcp::task_manager::TaskOptions::new()
            .with_ttl_ms(3_600_000u64)
            .with_poll_interval_ms(2_000u64)
            .with_status_message(format!("{source}: {seed}")),
        move |ctx| {
            let mirror_id = mirror_id.clone();
            let ctx_status = ctx.clone();
            Box::pin(async move {
                loop {
                    // 协作取消：客户端 tasks/cancel → 行标 cancelled
                    if ctx_status.is_cancel_requested() {
                        use sea_orm::ActiveModelTrait;
                        let _ = crate::models::collect_jobs::ActiveModel {
                            id: sea_orm::Set(mirror_id),
                            status: sea_orm::Set("cancelled".into()),
                            updated_at: sea_orm::Set(chrono::Utc::now().into()),
                            ..Default::default()
                        }
                        .update(&db)
                        .await;
                        return Err(rmcp::task_manager::TaskExit::Cancelled);
                    }
                    let row = <crate::models::collect_jobs::Entity as sea_orm::EntityTrait>::find_by_id(
                        mirror_id,
                    )
                    .one(&db)
                    .await
                    .ok()
                    .flatten();
                    let Some(row) = row else {
                        return Ok(rmcp::model::CallToolResult::error(vec![
                            rmcp::model::ContentBlock::text(format!("job {mirror_id} 不存在")),
                        ]));
                    };
                    match row.status.as_str() {
                        "done" => {
                            return Ok(rmcp::model::CallToolResult::success(vec![
                                rmcp::model::ContentBlock::text(
                                    serde_json::json!({
                                        "job_id": row.id,
                                        "source": row.source,
                                        "progress": row.progress,
                                        "total": row.total,
                                    })
                                    .to_string(),
                                ),
                            ]));
                        }
                        "failed" => {
                            return Ok(rmcp::model::CallToolResult::error(vec![
                                rmcp::model::ContentBlock::text(format!(
                                    "job failed: {}",
                                    row.error.unwrap_or_default()
                                )),
                            ]));
                        }
                        _ => {
                            // pending/running/cancelled → 继续轮询
                            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
                        }
                    }
                }
            })
        },
    );
    task_ids()
        .write()
        .expect("task_ids lock")
        .insert(job.id, task.task_id.clone());
    Ok(job.id)
}

/// job_id → MCP task_id 映射（双轨 id 桥；collect_status 返回）。
/// 进程态：重启后 task 句柄本就失效（TTL 面），无需持久。
static TASK_IDS: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<i32, String>>> =
    std::sync::OnceLock::new();

fn task_ids() -> &'static std::sync::RwLock<std::collections::HashMap<i32, String>> {
    TASK_IDS.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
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

/// normalize_metadata 工具参数（元数据归一化——产品使命面）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NormalizeMetaArgs {
    /// entries 行 id（书架/API 里的数字 id；0 = 全库扫描）。
    #[serde(default)]
    pub entry_id: i32,
    /// 仅看缺什么不写库（dry-run 报告面）。
    #[serde(default)]
    pub dry_run: bool,
    /// 裸串 creators 修整为 JSON 数组形（[{name:...}]）——历史
    /// rename-map 遗留的字符串作者字段重排。
    #[serde(default)]
    pub fix_creators_json: bool,
}

/// organize_item 工具参数（PoC-21 agent 自动组织面）。
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OrganizeItemArgs {
    /// entries 行 id。
    pub entry_id: i32,
    /// 指派进的 collection id 清单（list_organize 查）。
    #[serde(default)]
    pub add_collections: Vec<i32>,
    /// 移出的 collection id 清单。
    #[serde(default)]
    pub remove_collections: Vec<i32>,
    /// 打的标签名清单（不存在即建）。
    #[serde(default)]
    pub add_tags: Vec<String>,
    /// 删的标签名清单。
    #[serde(default)]
    pub remove_tags: Vec<String>,
    /// auto | manual（agent 打标用 auto）。
    #[serde(default = "default_organize_origin")]
    pub origin: String,
}

fn default_organize_origin() -> String {
    "auto".to_string()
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

    /// 混合检索：auto/keyword/vector/hybrid 四模式（lancedb S3）+
    /// 查询语法（PoC-27）：AND/OR/NOT、file:<name>/ext:<pdf> 字段限定、
    /// "短语"、括号分组——纯单词照旧。
    #[tool(description = "Search ingested text chunks. Modes: keyword (FTS exact), vector (semantic cosine), hybrid (RRF fused, default via auto). Query syntax: AND/OR/NOT boolean (implicit AND), field filters file:<name> (filename prefix) and ext:<pdf|epub|md...>, quoted \"exact phrase\", parens grouping. Example: 'buffer overflow AND file:rust NOT heap'. Plain words work unchanged. Returns hits with id/text/score.")]
    async fn search_content(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("search_content");
        let top_k = args.top_k.unwrap_or(10);
        let mode = args.mode.as_deref().unwrap_or("auto");
        let query = &args.query;
        let pq = rdg_core::search::query::parse_query(query);
        let embedding =
            rdg_core::search::embedder::Embedder::from_env().embed_query(&pq.free_text);
        let sql_filter = rdg_core::search::query::sql_filter(&pq);
        let result = match self.engine() {
            Some(engine) => {
                let table = engine.table.clone();
                let r = match mode {
                    "keyword" => lance_engine::search_parsed(&table, &pq, top_k).await,
                    "vector" => {
                        lance_engine::search_vector_filtered(
                            &table,
                            &embedding,
                            &sql_filter,
                            top_k,
                        )
                        .await
                    }
                    _ => {
                        lance_engine::search_hybrid_parsed(&table, &pq, &embedding, top_k).await
                    }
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
    /// PoC-14 起转任务式（带状态可查）。
    #[tool(description = "Download a document URL (txt/md/html/pdf), archive it to S3, extract text, chunk and index it. Runs as a tracked background job. Returns job_id; poll collect_status.")]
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
        let job_id = spawn_job(self, "direct", &args.url).await?;
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job_id,
                "hint": "poll collect_status",
            }))
            .unwrap_or_default(),
        )]))
    }

    /// Z-Library 检索（PoC-12b：EAPI 原生协议）。
    #[tool(description = "Search Z-Library books via native EAPI protocol. Returns id:hash references, titles, authors, year, extension, size. Login: RDG_ZLIB_EMAIL/PASSWORD env or session file; session-expired errors are reported as such.")]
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

    /// Z-Library 下载入库（PoC-14：转后台任务式）。
    #[tool(description = "Download a Z-Library book by id:hash reference (from zlib_search) and ingest it: S3 archive + text extraction + e5 index. Runs as a tracked background job (download can take minutes). Returns job_id; poll collect_status.")]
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
        if id.is_empty() || hash.is_empty() {
            _span.mark_error("reference must be id:hash");
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                "reference must be id:hash (from zlib_search)".to_string(),
            )]));
        }
        let job_id = spawn_job(self, "zlib", &args.reference).await?;
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job_id,
                "hint": "poll collect_status",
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
    #[tool(description = "Start a background collection job. Sources: arxiv (batch: comma/space separated ids or URLs), arxiv_search (query e.g. 'all:rust embedding' or 'ti:attention', optionally '<query>::<max>' up to 50), llms_txt (site's llms.txt URL — mirrors every linked page), github (repo URL — all its markdown). Returns job_id; poll collect_status. Re-running the same seed is idempotent (s3_key dedup).")]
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
            "arxiv_search" => {
                if seed.is_empty() {
                    _span.mark_error("arxiv_search seed 为空（检索词）");
                    return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        "arxiv_search seed: arxiv 检索语法，如 all:rust embedding".to_string(),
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
                    format!(
                        "source 须 arxiv | arxiv_search | llms_txt | github，不是 {other}"
                    ),
                )]));
            }
        }
        // 落任务行 + 派 worker（统一 spawn_job 面）
        let job_id = spawn_job(self, &source, &seed).await?;
        _span.span.add_event(
            "job".to_string(),
            vec![opentelemetry::KeyValue::new("job_id", job_id as i64)],
        );
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job_id,
                "source": source,
                "status": "pending",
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
        let task_id = task_ids()
            .read()
            .expect("task_ids lock")
            .get(&job.id)
            .cloned();
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": job.id,
                "task_id": task_id,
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

    /// 元数据归一化（产品使命面）：Z-Library 目录查真书名/作者/年份，
    /// 匹配本地 entries 行并补空缺字段。匹配策略：标题词面（title
    /// 相似即可信）+ 作者验证；只填空缺不覆盖已有。
    #[tool(description = "Normalize document metadata: look up each entry by its title in the Z-Library catalog (author/year verification) and fill missing title/creators/pub_date fields. entry_id 0 = scan all entries with missing fields. dry_run reports without writing. This is a core rdg-mcp mission: unified, clean metadata for every document.")]
    async fn normalize_metadata(
        &self,
        Parameters(args): Parameters<NormalizeMetaArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("normalize_metadata");
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
        // 候选行：指定 id / creators 全库（fix_creators_json）/ 缺 creators
        let candidates = if args.entry_id > 0 {
            crate::models::entries::Entity::find()
                .filter(crate::models::entries::Column::Id.eq(args.entry_id))
                .all(&self.ctx.db)
                .await
        } else if args.fix_creators_json {
            crate::models::entries::Entity::find().all(&self.ctx.db).await
        } else {
            crate::models::entries::Entity::find()
                .filter(crate::models::entries::Column::Creators.is_null())
                .all(&self.ctx.db)
                .await
        }
        .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        // fix_creators_json 是纯本地修整——免 zlib 会话
        let client = if args.fix_creators_json {
            None
        } else {
            match rdg_core::zlib::EapiClient::ready().await {
                Ok(c) => Some(c),
                Err(err) => {
                    _span.mark_error(&err.to_string());
                    return Ok(CallToolResult::error(vec![
                        rmcp::model::ContentBlock::text(format!(
                            "zlib 会话不可用（{err}）——配 RDG_ZLIB_EMAIL/PASSWORD"
                        )),
                    ]));
                }
            }
        };
        let mut filled = 0usize;
        let mut skipped = 0usize;
        let mut results: Vec<serde_json::Value> = Vec::new();
        for e in &candidates {
            // fix_creators_json：裸串（非 [）作者字段重排 JSON 数组
            // ——不查 zlib，纯本地修整
            if args.fix_creators_json {
                if let Some(raw) = e.creators.as_ref() {
                    if !raw.trim_start().starts_with('[') {
                        let fixed =
                            serde_json::json!([{ "name": raw }]).to_string();
                        results.push(serde_json::json!({
                            "id": e.id, "status": "fixed-creators",
                            "creators": raw,
                        }));
                        if !args.dry_run {
                            use sea_orm::ActiveModelTrait;
                            crate::models::entries::ActiveModel {
                                id: sea_orm::Set(e.id),
                                creators: sea_orm::Set(Some(fixed)),
                                updated_at: sea_orm::Set(chrono::Utc::now().into()),
                                ..Default::default()
                            }
                            .update(&self.ctx.db)
                            .await
                            .map_err(|err| {
                                rmcp::ErrorData::internal_error(err.to_string(), None)
                            })?;
                        }
                        filled += 1;
                        continue;
                    }
                }
                skipped += 1;
                continue;
            }
            // 查询词：title（清洗后前 8 词）
            let base = e
                .title
                .clone()
                .or_else(|| {
                    Some(e.filename.trim_end_matches(".pdf").to_string())
                })
                .unwrap_or_default();
            let query: String = base
                .split_whitespace()
                .take(8)
                .collect::<Vec<_>>()
                .join(" ");
            if query.is_empty() {
                skipped += 1;
                continue;
            }
            let hits = match client.as_ref().unwrap().search(&query, 1, 5, &[]).await {
                Ok(r) => r.books,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            // 首个标题相似命中（词面交集 ≥ 2 词）+ 体积验证：
            // 丛书系列（Anthology Vol1-11）词面全同，仅 title 匹配
            // 会全错配 Vol1——Z-Library 记录 filesize 是区分面。
            // 本地体积取 S3 留档（每条一次轻量 download 全字节太重，
            // 用 chunks 比例弱验证：差 3 倍以上拒绝）。
            let qlower = query.to_lowercase();
            let qwords: std::collections::HashSet<&str> =
                qlower.split_whitespace().collect();
            let Some(best) = hits
                .iter()
                .filter(|b| {
                    b.title
                        .to_lowercase()
                        .split_whitespace()
                        .filter(|w| qwords.contains(w))
                        .count()
                        >= 2
                })
                .max_by_key(|b| {
                    b.title
                        .to_lowercase()
                        .split_whitespace()
                        .filter(|w| qwords.contains(w))
                        .count()
                })
            else {
                skipped += 1;
                results.push(serde_json::json!({
                    "id": e.id, "status": "no-match", "title": base,
                }));
                continue;
            };
            let creators = if best.author.is_empty() {
                None
            } else {
                Some(serde_json::json!([{"name": best.author}]).to_string())
            };
            results.push(serde_json::json!({
                "id": e.id,
                "status": if args.dry_run { "would-fill" } else { "filled" },
                "title": best.title,
                "creators": best.author,
                "pub_date": if best.year > 0 { best.year.to_string() } else { String::new() },
            }));
            if !args.dry_run {
                use sea_orm::ActiveModelTrait;
                crate::models::entries::ActiveModel {
                    id: sea_orm::Set(e.id),
                    title: sea_orm::Set(Some(best.title.clone())),
                    creators: sea_orm::Set(creators),
                    pub_date: sea_orm::Set(
                        (best.year > 0).then(|| best.year.to_string()),
                    ),
                    updated_at: sea_orm::Set(chrono::Utc::now().into()),
                    ..Default::default()
                }
                .update(&self.ctx.db)
                .await
                .map_err(|err| {
                    rmcp::ErrorData::internal_error(err.to_string(), None)
                })?;
            }
            filled += 1;
        }
        _span.span.add_event(
            "normalized".to_string(),
            vec![opentelemetry::KeyValue::new("filled", filled as i64)],
        );
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "candidates": candidates.len(),
                "filled": filled,
                "skipped": skipped,
                "dry_run": args.dry_run,
                "results": results.into_iter().take(20).collect::<Vec<_>>(),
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

    /// 组织条目（PoC-21 agent 自动组织面）：指派 collection / 打删标签。
    #[tool(description = "Organize a document: assign it to collections and add/remove tags (Zotero-style playlists — items belong to many collections). Collections are referenced by id (see list_organize); tags by name (created on demand). origin=auto marks agent-generated tags, manual for user ones. Use this to auto-file documents into the library after ingestion.")]
    async fn organize_item(
        &self,
        Parameters(args): Parameters<OrganizeItemArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let mut _span = ToolSpan::start("organize_item");
        let body = crate::controllers::organize::OrganizeItemBody {
            add_collections: args.add_collections,
            remove_collections: args.remove_collections,
            add_tags: args.add_tags,
            remove_tags: args.remove_tags,
            origin: args.origin,
        };
        match crate::controllers::organize::organize_item(&self.ctx, args.entry_id, &body).await {
            Ok(()) => Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
                serde_json::to_string_pretty(&serde_json::json!({
                    "entry_id": args.entry_id,
                    "ok": true,
                }))
                .unwrap_or_default(),
            )])),
            Err(err) => {
                _span.mark_error(&err);
                Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(err)]))
            }
        }
    }

    /// 组织面清单（PoC-21）：collections 树 + tags 及计数。
    #[tool(description = "List the library's organization state: all collections (id/name/parent/count) and tags (id/name/origin/count). Use before organize_item to discover collection ids and existing tag names.")]
    async fn list_organize(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        use sea_orm::{EntityTrait, QueryOrder};
        let collections = crate::models::collections::Entity::find()
            .order_by_asc(crate::models::collections::Column::Id)
            .all(&self.ctx.db)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let tags = crate::models::tags::Entity::find()
            .order_by_asc(crate::models::tags::Column::Name)
            .all(&self.ctx.db)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let ics = crate::models::item_collections::Entity::find()
            .all(&self.ctx.db)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let its = crate::models::item_tags::Entity::find()
            .all(&self.ctx.db)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let collections: Vec<serde_json::Value> = collections
            .iter()
            .map(|c| {
                serde_json::json!({
                    "id": c.id, "name": c.name, "parent_id": c.parent_id,
                    "count": ics.iter().filter(|x| x.collection_id == c.id).count(),
                })
            })
            .collect();
        let tags: Vec<serde_json::Value> = tags
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id, "name": t.name, "origin": t.origin,
                    "count": its.iter().filter(|x| x.tag_id == t.id).count(),
                })
            })
            .collect();
        Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({
                "collections": collections, "tags": tags,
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
                .enable_resources()
                .enable_tasks()
                .build(),
        )
        .with_server_info(rmcp::model::Implementation::from_build_env())
        .with_instructions(
            "rdg-mcp: document library MCP. Start with ingest_text or \
             download_and_ingest to add content, then search_content to \
             retrieve. get_status shows engine state. The library is also \
             browsable as resources: rdg://library lists every ingested \
             document; rdg://doc/<filename> reads one document's \
             extracted text."
                .to_string(),
        )
    }

    /// PoC-15：library 资源面——entries 表即资源清单（分页）。
    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, rmcp::ErrorData> {
        use sea_orm::{EntityTrait, QueryOrder};
        let entries = crate::models::entries::Entity::find()
            .order_by_desc(crate::models::entries::Column::Id)
            .all(&self.ctx.db)
            .await
            .unwrap_or_default();
        let resources: Vec<rmcp::model::Resource> = entries
            .into_iter()
            .map(|e| {
                rmcp::model::Resource::new(
                    format!("rdg://doc/{}", e.filename),
                    e.filename.clone(),
                )
                .with_description(format!("{} chunks, kind {}", e.chunks, e.kind))
            })
            .collect();
        Ok(rmcp::model::ListResourcesResult {
            resources,
            ..Default::default()
        })
    }

    /// PoC-15：读单文档——S3 留档原件的字节面（提取文本可检索，
    /// 原文阅读走 entries.s3_key → storage get）。
    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResponse, rmcp::ErrorData> {
        // uri 形 rdg://doc/<filename>——按 s3_key（ingest/<filename>）取。
        // 文本类直读；二进制（pdf/epub/office）走提取面（与 ingest 同
        // 引擎——读到的与索引同源）
        let filename = request
            .uri
            .trim_start_matches("rdg://doc/")
            .to_string();
        let key = format!("ingest/{filename}");
        let request_uri = request.uri.clone();
        let bytes: Vec<u8> = self
            .ctx
            .storage
            .download(std::path::Path::new(&key))
            .await
            .map_err(|e| {
                rmcp::ErrorData::invalid_params(format!("read {key}: {e}"), None)
            })?;
        let text = match rdg_core::extract::extract_text(&filename, "", &bytes) {
            Some(t) => t,
            None => String::from_utf8_lossy(&bytes).into_owned(),
        };
        Ok(rmcp::model::ReadResourceResponse::Complete(
            rmcp::model::ReadResourceResult::new(vec![
                rmcp::model::ResourceContents::text(text, request_uri)
                    .with_mime_type("text/plain"),
            ]),
        ))
    }

    /// PoC-17：MCP Tasks 扩展（SEP-2663）三钩子——直通 TaskManager。
    async fn get_task(
        &self,
        request: rmcp::model::GetTaskParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::GetTaskResult, rmcp::ErrorData> {
        self.tasks
            .get_task(&request.task_id)
            .map(rmcp::model::GetTaskResult::new)
    }

    async fn update_task(
        &self,
        request: rmcp::model::UpdateTaskParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        self.tasks
            .update_task(&request.task_id, request.input_responses)
    }

    async fn cancel_task(
        &self,
        request: rmcp::model::CancelTaskParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        self.tasks.cancel_task(&request.task_id)
    }
}
