//! PoC-5 入库 worker：下载直链 → 存 rustfs S3 → 提取 → 分块 → 索引。
//! 一条龙管线的执行体；MCP download_and_ingest 入队，ingest_status 查进度。

use loco_rs::prelude::*;
use rdg_core::search::SearchIndex as _;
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
            // 1. 下载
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
            // 2. 存 S3（原始件留档）
            let key = format!("ingest/{filename}");
            let body = axum::body::Bytes::from(fetched.bytes.clone());
            self.ctx
                .storage
                .upload(std::path::Path::new(&key), &body)
                .await
                .map_err(|e| Error::Message(format!("s3 upload: {e}")))?;
            // 3. 提取（不支持类型如实跳过索引，原件已留档）
            let Some(text) = rdg_core::extract::extract_text(
                filename,
                &fetched.content_type,
                &fetched.bytes,
            ) else {
                tracing::info!(url = %args.url, kind = %fetched.content_type, "unsupported for indexing; archived only");
                return Ok(());
            };
            // 4. 分块 + 索引（假嵌入管线）
            let chunks = rdg_core::extract::chunk_text(&text, 2000);
            let n = self
                .ctx
                .shared_store
                .get_ref::<std::sync::Mutex<rdg_core::search::engine::Engine>>()
                .map(|guard| {
                    let engine = guard.lock().unwrap_or_else(|p| p.into_inner());
                    let rows: Vec<(String, Vec<f32>, String)> = chunks
                        .iter()
                        .enumerate()
                        .map(|(i, chunk)| {
                            (
                                format!("{filename}#{i}"),
                                rdg_core::search::fake_embedding(chunk, 64),
                                chunk.clone(),
                            )
                        })
                        .collect();
                    futures::executor::block_on(
                        rdg_core::search::lance::add_rows(&engine.table, rows),
                    )
                    .map(|_| chunks.len())
                    .unwrap_or(0)
                })
                .unwrap_or(0);
            tracing::info!(url = %args.url, key = %key, chunks = n, "ingested");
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
