//! PoC-5 入库 worker：下载直链 → 存 rustfs S3 → 提取 → 分块 → 索引。
//! 一条龙管线的执行体；MCP download_and_ingest 入队，ingest_status 查进度。

use loco_rs::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

/// 简化进度态（内存态，PoC 起步；SeaORM ingest_jobs 表后续）。
pub static INGEST_STATS: LazyLock<IngestStats> = LazyLock::new(IngestStats::default);

#[derive(Default)]
pub struct IngestStats {
    pub completed: AtomicU64,
    pub failed: AtomicU64,
}

pub struct IngestWorker {
    pub ctx: AppContext,
}

#[derive(Deserialize, Debug, Serialize)]
pub struct IngestWorkerArgs {
    /// 要入库的直链 URL。
    pub url: String,
}

#[async_trait]
impl BackgroundWorker<IngestWorkerArgs> for IngestWorker {
    fn build(ctx: &AppContext) -> Self {
        Self { ctx: ctx.clone() }
    }

    async fn perform(&self, args: IngestWorkerArgs) -> Result<()> {
        let run = async {
            // 下载 → 复用 upload 管线（S3 留档 + 去重 + entries
            // 落表 + 提取分块索引——PoC-11 起单管线双入口）
            let fetched = rdg_core::fetch::fetch_url(&args.url)
                .await
                .map_err(|e| Error::Message(e))?;
            let filename = args
                .url
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("download.bin")
                .split('?')
                .next()
                .unwrap_or("download.bin");
            let (key, n, skipped) = crate::controllers::upload::ingest_bytes(
                &self.ctx,
                filename,
                &fetched.content_type,
                &fetched.bytes,
            )
            .await
            .map_err(Error::Message)?;
            tracing::info!(url = %args.url, key = %key, chunks = n, skipped, "ingest pipeline");
            Ok(())
        };
        match run.await {
            Ok(()) => {
                INGEST_STATS.completed.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(err) => {
                INGEST_STATS.failed.fetch_add(1, Ordering::Relaxed);
                Err(err)
            }
        }
    }
}
