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
use crate::{controllers, models::_entities::users, tasks, workers::downloader::DownloadWorker};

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

    async fn initializers(_ctx: &AppContext) -> Result<Vec<Box<dyn Initializer>>> {
        Ok(vec![])
    }

    fn routes(_ctx: &AppContext) -> AppRoutes {
        AppRoutes::with_default_routes() // controller routes below
            .add_route(controllers::auth::routes())
            .add_route(controllers::ping::routes())
            .add_route(controllers::storage::routes())
    }

    /// PoC-1 核心实验体：把 rmcp Streamable HTTP MCP 服务 nest 到 `/mcp`。
    ///
    /// 此钩子在 Loco 全部路由构建之后调用，返回的 Router 继续走
    /// Loco 的中间件装配（LIFO）——MCP 面因此共享进程级中间件
    /// （catch_panic / request_id 等）。`AppContext` 先取共享所有权
    /// （`Arc` 化的各字段随 ctx 整体克隆）再进 `'static` 闭包，
    /// 工具层直接持有 DI 状态。
    async fn after_routes(router: AxumRouter, ctx: &AppContext) -> Result<AxumRouter> {
        let ctx = std::sync::Arc::new(ctx.clone());
        let mcp_service = rmcp::transport::streamable_http_server::StreamableHttpService::new(
            move || Ok(crate::mcp::McpServer::new((*ctx).clone())),
            rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default().into(),
            rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default(),
        );
        Ok(router.nest_service("/mcp", mcp_service))
    }
    async fn connect_workers(ctx: &AppContext, queue: &Queue) -> Result<()> {
        queue.register(DownloadWorker::build(ctx)).await?;
        Ok(())
    }

    #[allow(unused_variables)]
    fn register_tasks(tasks: &mut Tasks) {
        // tasks-inject (do not remove)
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
