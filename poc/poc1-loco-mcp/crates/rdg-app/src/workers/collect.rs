//! PoC-13：CollectWorker——后台带状态采集任务执行体。
//! collect_jobs 表落任务（MCP collect_start），worker 领取展开
//! 直链 → 逐 URL 派 IngestWorker → 进度实时回写。
//! 三源专门分支：arxiv 批量 / llms.txt 镜像 / GitHub 仓 markdown。

use loco_rs::prelude::*;
use serde::{Deserialize, Serialize};
use sea_orm::EntityTrait;

use crate::models::collect_jobs;

pub struct CollectWorker {
    pub ctx: AppContext,
}

#[derive(Deserialize, Debug, Serialize)]
pub struct CollectWorkerArgs {
    /// collect_jobs 行 id。
    pub job_id: i32,
}

#[async_trait]
impl BackgroundWorker<CollectWorkerArgs> for CollectWorker {
    fn build(ctx: &AppContext) -> Self {
        Self { ctx: ctx.clone() }
    }

    async fn perform(&self, args: CollectWorkerArgs) -> Result<()> {
        let db = &self.ctx.db;
        let Some(job) = collect_jobs::Entity::find_by_id(args.job_id)
            .one(db)
            .await
            .map_err(|e| Error::Message(e.to_string()))?
        else {
            return Ok(()); // 行已删——幂等退出
        };
        // 展开（源专门分支）
        let collected = match job.source.as_str() {
            "arxiv" => rdg_core::collect::arxiv_batch(&job.seed).await,
            "llms_txt" => rdg_core::collect::llms_txt(&job.seed).await,
            "github" => rdg_core::collect::github(&job.seed).await,
            other => Err(format!("未知采集源: {other}")),
        };
        let collected = match collected {
            Ok(c) => c,
            Err(e) => {
                set_status(db, args.job_id, "failed", 0, 0, Some(&e)).await;
                return Err(Error::Message(e));
            }
        };
        let total = collected.urls.len() as i32;
        set_status(db, args.job_id, "running", 0, total, None).await;
        // 逐 URL 派 ingest（后台管线）；progress 按派发计数实时回写
        let mut progress = 0i32;
        let mut last_err: Option<String> = None;
        for url in &collected.urls {
            match crate::workers::ingest::IngestWorker::perform_later(
                &self.ctx,
                crate::workers::ingest::IngestWorkerArgs { url: url.clone() },
            )
            .await
            {
                Ok(_) => progress += 1,
                Err(e) => last_err = Some(format!("enqueue {url}: {e}")),
            }
            set_status(db, args.job_id, "running", progress, total, last_err.as_deref()).await;
        }
        // 派发完成即 DONE（入库由 IngestWorker 异步继续；
        // ingest_status 看管线计数——两层状态各司其职）
        let status = if last_err.is_none() { "done" } else { "failed" };
        set_status(db, args.job_id, status, progress, total, last_err.as_deref()).await;
        tracing::info!(job = args.job_id, source = %job.source, queued = progress, total, "collect job finished");
        Ok(())
    }
}

async fn set_status(
    db: &DatabaseConnection,
    job_id: i32,
    status: &str,
    progress: i32,
    total: i32,
    error: Option<&str>,
) {
    use sea_orm::ActiveModelTrait;
    let now = chrono::Utc::now();
    let update = collect_jobs::ActiveModel {
        id: sea_orm::Set(job_id),
        status: sea_orm::Set(status.to_string()),
        progress: sea_orm::Set(progress),
        total: sea_orm::Set(total),
        error: sea_orm::Set(error.map(str::to_string)),
        updated_at: sea_orm::Set(now.into()),
        ..Default::default()
    };
    if let Err(e) = update.update(db).await {
        tracing::warn!(job = job_id, %e, "collect_jobs 状态回写失败");
    }
}
