//! PoC-6 上传入库面：POST /api/upload（multipart）→ S3 留档 →
//! 提取分块 → 索引。与 IngestWorker 同管线（本体重构为共用函数）。

use axum::body::Bytes;
use loco_rs::prelude::*;
use rdg_core::search::SearchIndex as _;
use std::path::Path;

/// 单文件上传上限（与 fetch 一致）。
const MAX_UPLOAD: usize = 50 * 1024 * 1024;

/// 入库核心：S3 留档 + 提取 + 分块 + 索引（worker 与本 controller 共用）。
/// 返回 (s3_key, chunks)；unsupported 类型留档不索引返回 (key, 0)。
pub async fn ingest_bytes(
    ctx: &AppContext,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> Result<(String, usize), String> {
    let key = format!("ingest/{filename}");
    ctx.storage
        .upload(Path::new(&key), &Bytes::copy_from_slice(bytes))
        .await
        .map_err(|e| format!("s3 upload: {e}"))?;
    let Some(text) = rdg_core::extract::extract_text(filename, content_type, bytes) else {
        return Ok((key, 0));
    };
    let chunks = rdg_core::extract::chunk_text(&text, 2000);
    let n = ctx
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
            futures::executor::block_on(rdg_core::search::lance::add_rows(
                &engine.table,
                rows,
            ))
            .map(|_| chunks.len())
            .unwrap_or(0)
        })
        .unwrap_or(0);
    Ok((key, n))
}

async fn upload(
    State(ctx): State<AppContext>,
    mut multipart: Multipart,
) -> Result<Response> {
    let mut ingested = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| Error::BadRequest(format!("multipart: {e}")))?
    {
        let filename = field
            .file_name()
            .unwrap_or("upload.bin")
            .to_string();
        let content_type = field
            .content_type()
            .unwrap_or("")
            .to_string();
        let data = field
            .bytes()
            .await
            .map_err(|e| Error::BadRequest(format!("read field: {e}")))?;
        if data.len() > MAX_UPLOAD {
            return Err(Error::BadRequest(format!(
                "file too large: {} > {MAX_UPLOAD}",
                data.len()
            )));
        }
        let (key, n) = ingest_bytes(&ctx, &filename, &content_type, &data)
            .await
            .map_err(Error::Message)?;
        ingested.push(serde_json::json!({
            "file": filename,
            "s3_key": key,
            "chunks": n,
        }));
    }
    format::json(serde_json::json!({ "uploaded": ingested }))
}

pub fn routes() -> Routes {
    Routes::new().add("/api/upload", post(upload))
}
