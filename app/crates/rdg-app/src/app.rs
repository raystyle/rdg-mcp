use async_trait::async_trait;
use axum::Router as AxumRouter;
use loco_rs::{
    app::{AppContext, Hooks, Initializer},
    bgworker::{BackgroundWorker, Queue},
    boot::{create_app, BootResult, StartMode},
    config::Config,
    controller::AppRoutes,
    db::{self, truncate_table},
    environment::Environment,
    task::Tasks,
    Result,
};
use migration::Migrator;
use std::path::Path;

#[allow(unused_imports)]
use crate::{controllers, models::_entities::users, tasks, workers::{downloader::DownloadWorker, ingest::IngestWorker}};

pub struct App;
#[async_trait]
impl Hooks for App {
    fn app_name() -> &'static str {
        env!("CARGO_CRATE_NAME")
    }

    fn app_version() -> String {
        format!(
            "{} ({})",
            env!("CARGO_PKG_VERSION"),
            option_env!("BUILD_SHA")
                .or(option_env!("GITHUB_SHA"))
                .unwrap_or("dev")
        )
    }

    async fn boot(
        mode: StartMode,
        environment: &Environment,
        config: Config,
    ) -> Result<BootResult> {
        create_app::<Self, Migrator>(mode, environment, config).await
    }

    /// PoC-9：OTLP 遥测。endpoint 已配（grant 注入 OTEL_EXPORTER_OTLP_*）
    /// 时接管 tracing 组装（stdout + OTLP logs 桥），否则回落 Loco 缺省。
    fn init_logger(ctx: &AppContext) -> Result<bool> {
        if std::env::var_os("OTEL_EXPORTER_OTLP_ENDPOINT").is_some() {
            crate::telemetry::init::<Self>(ctx)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    async fn on_shutdown(_ctx: &AppContext) {
        crate::telemetry::shutdown();
    }

    /// PoC-7：lancedb 引擎（S3 解耦）挂 SharedStore（MCP 工具经
    /// AppContext 访问）。索引开在 s3://rdg-mcp-data/index——
    /// 与文档本体同数据面，容器重启不丢。
    async fn after_context(ctx: AppContext) -> Result<AppContext> {
        let uri = rdg_core::search::engine::default_uri();
        match rdg_core::search::engine::open(&uri).await {
            Ok(engine) => {
                tracing::info!(%uri, "lancedb engine ready");
                ctx.shared_store.insert(engine);
            }
            Err(err) => {
                tracing::warn!(%err, %uri, "lancedb engine init failed; search tools disabled");
            }
        }
        Ok(ctx)
    }

    async fn initializers(_ctx: &AppContext) -> Result<Vec<Box<dyn Initializer>>> {
        Ok(vec![])
    }

    fn routes(_ctx: &AppContext) -> AppRoutes {
        AppRoutes::with_default_routes() // controller routes below
            .add_route(controllers::shelf::routes())
            .add_route(controllers::auth::routes())
            .add_route(controllers::organize::routes())
            .add_route(controllers::annotations::routes())
            .add_route(controllers::entries_api::routes())
            .add_route(controllers::ping::routes())
            .add_route(controllers::storage::routes())
            .add_route(controllers::upload::routes())
    }

    /// PoC-1 核心实验体：把 rmcp Streamable HTTP MCP 服务 nest 到 `/mcp`。
    ///
    /// 此钩子在 Loco 全部路由构建之后调用，返回的 Router 继续走
    /// Loco 的中间件装配（LIFO）——MCP 面因此共享进程级中间件
    /// （catch_panic / request_id 等）。`AppContext` 先取共享所有权
    /// （`Arc` 化的各字段随 ctx 整体克隆）再进 `'static` 闭包，
    /// 工具层直接持有 DI 状态。
    ///
    /// allowed_hosts：rmcp 缺省只放行回环 Host（防 DNS rebinding）；
    /// 本服务是尾网远程接入形态，从 env 注入白名单
    /// （MCP_ALLOWED_HOSTS，逗号分隔；空 = 禁用校验仅限 dev）。
    async fn after_routes(router: AxumRouter, ctx: &AppContext) -> Result<AxumRouter> {
        let ctx = std::sync::Arc::new(ctx.clone());
        let mut mcp_config = rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default();
        let allowed = std::env::var("MCP_ALLOWED_HOSTS").unwrap_or_default();
        if allowed.trim().is_empty() {
            // dev 容器/测试机：显式关闭 Host 校验（生产必配白名单）
            mcp_config = mcp_config.disable_allowed_hosts();
        } else {
            let hosts: Vec<String> = allowed
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            mcp_config = mcp_config.with_allowed_hosts(hosts);
        }
        let mcp_service = rmcp::transport::streamable_http_server::StreamableHttpService::new(
            move || Ok(crate::mcp::McpServer::new((*ctx).clone())),
            rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default().into(),
            mcp_config,
        );
        let router = router.nest_service("/mcp", mcp_service);
        // 段2（owner 2026-12-08 裁）：源头 bearer 认证。RDG_API_KEY 非空 →
        // /mcp 与 /api/* 需 `Authorization: Bearer <key>`；空/未设 → 透传
        // （旧部署与 dev 行为不变）。/_health、/_ping、/api/auth/* 不覆盖。
        let key = crate::bearer_auth::key_from_env(std::env::var(crate::bearer_auth::ENV_KEY).ok());
        if key.is_some() {
            tracing::info!(
                "RDG_API_KEY set: bearer auth enforced on /mcp and /api/* \
                 (exempt: /_health, /_ping, /api/auth/*)"
            );
        } else {
            tracing::info!("RDG_API_KEY unset/empty: bearer middleware is pass-through");
        }
        Ok(router.layer(axum::middleware::from_fn_with_state(
            key,
            crate::bearer_auth::guard,
        )))
    }
    async fn connect_workers(ctx: &AppContext, queue: &Queue) -> Result<()> {
        queue.register(DownloadWorker::build(ctx)).await?;
        queue.register(IngestWorker::build(ctx)).await?;
        queue.register(crate::workers::collect::CollectWorker::build(ctx)).await?;
        Ok(())
    }

    #[allow(unused_variables)]
    fn register_tasks(tasks: &mut Tasks) {
        // tasks-inject (do not remove)
        tasks.register(tasks::lance_status::LanceStatus);
        tasks.register(tasks::entries_title_backfill::EntriesTitleBackfill);
        tasks.register(tasks::entries_sync::EntriesSyncFromS3);
        tasks.register(tasks::entries_rename_ebook::EntriesRenameMap);
        tasks.register(tasks::user_create::UserCreate);
        tasks.register(tasks::user_delete::UserDelete);
    }
    async fn truncate(ctx: &AppContext) -> Result<()> {
        truncate_table(&ctx.db, users::Entity).await?;
        Ok(())
    }
    async fn seed(ctx: &AppContext, base: &Path) -> Result<()> {
        db::seed::<users::ActiveModel>(&ctx.db, &base.join("users.yaml").display().to_string())
            .await?;
        Ok(())
    }
}
