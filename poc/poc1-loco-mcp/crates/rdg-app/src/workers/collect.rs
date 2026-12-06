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
        // 展开（源专门分支；PoC-14 泛化：direct / zlib 单件任务也走这）
        let collected = match job.source.as_str() {
            "arxiv" => rdg_core::collect::arxiv_batch(&job.seed).await,
            "arxiv_search" => {
                // seed 形 `<query>::<max>`（无 :: 则 max=20）
                let (q, m) = job
                    .seed
                    .split_once("::")
                    .unwrap_or((job.seed.as_str(), "20"));
                rdg_core::collect::arxiv_search(q, m.parse().unwrap_or(20)).await
            }
            "llms_txt" => rdg_core::collect::llms_txt(&job.seed).await,
            "github" => rdg_core::collect::github(&job.seed).await,
            "direct" => Ok(rdg_core::collect::Collected {
                urls: vec![job.seed.clone()],
                note: "direct".into(),
            }),
            "zlib" => zlib_direct(self, args.job_id, &job.seed).await,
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

/// zlib 单件任务（PoC-14）：seed = id:hash——下载在 worker 内完成
/// （下载即入库，不走 IngestWorker 二次下载），结果直落 entries。
/// 进度经 collect_jobs 状态面回写。
async fn zlib_direct(
    worker: &CollectWorker,
    job_id: i32,
    seed: &str,
) -> Result<rdg_core::collect::Collected, String> {
    let Some((id, hash)) = seed.split_once(':') else {
        return Err(format!("zlib seed 须 id:hash，不是 {seed}"));
    };
    let client = rdg_core::zlib::EapiClient::ready()
        .await
        .map_err(|e| e.to_string())?;
    // 先查书目拿真元数据（Zotero 形字段子集落 entries）
    let book = client
        .search(id, 1, 1, &[])
        .await
        .ok()
        .and_then(|r| r.books.into_iter().find(|b| b.id == id));
    let meta = crate::controllers::upload::DocMeta {
        title: book.as_ref().map(|b| b.title.clone()),
        creators: book.as_ref().map(|b| {
            serde_json::json!([{ "name": b.author }]).to_string()
        }),
        pub_date: book.as_ref().map(|b| b.year.to_string()),
        ..Default::default()
    };
    let (filename, content_type, bytes) = client
        .download(id, hash)
        .await
        .map_err(|e| e.to_string())?;
    let (key, n, skipped) = crate::controllers::upload::ingest_bytes_meta(
        &worker.ctx,
        &filename,
        &meta,
        &content_type,
        &bytes,
    )
    .await?;
    let _ = key;
    tracing::info!(job = job_id, filename = %filename, chunks = n, skipped, "zlib job ingested");
    Ok(rdg_core::collect::Collected {
        urls: vec![seed.to_string()],
        note: format!("zlib {filename}: {n} chunks"),
    })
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
