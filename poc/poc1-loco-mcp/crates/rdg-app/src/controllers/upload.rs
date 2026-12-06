//! PoC-6 上传入库面：POST /api/upload（multipart）→ S3 留档 →
//! 提取分块 → 索引。与 IngestWorker 同管线（本体重构为共用函数）。

use axum::body::Bytes;
use loco_rs::prelude::*;
use std::path::Path;

/// 单文件上传上限（env 可调；缺省 500MB——巨型 PDF/epub 全放开，
/// axum body_limit 500mb 同形）。
fn max_upload() -> usize {
    std::env::var("RDG_MAX_UPLOAD_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(|mb: usize| mb * 1024 * 1024)
        .unwrap_or(500 * 1024 * 1024)
}

/// 入库核心：S3 留档 + 提取 + 分块 + 索引（worker 与本 controller 共用）。
/// 返回 (s3_key, chunks, skipped)；entries 表 s3_key 唯一判重——
/// 已入库同键跳过索引（skipped=true，chunks=既有计数）。
/// unsupported 类型留档不索引返回 (key, 0, false)。
pub async fn ingest_bytes(
    ctx: &AppContext,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> Result<(String, usize, bool), String> {
    ingest_bytes_meta(ctx, filename, &DocMeta::default(), content_type, bytes).await
}

/// 带元数据入库（采集面有真书名/作者/年份时用——Zotero 形字段子集）。
pub async fn ingest_bytes_meta(
    ctx: &AppContext,
    filename: &str,
    meta: &DocMeta,
    content_type: &str,
    bytes: &[u8],
) -> Result<(String, usize, bool), String> {
    let key = format!("ingest/{filename}");
    // PoC-11 去重：同 s3_key 已入库即跳过（批量重跑安全）；跳过时
    // 若携带元数据则补空缺（arxiv 重采集归一化路径——不重复索引）
    if let Some(existing) =
        crate::models::entries::Model::find_by_key(&ctx.db, &key).await.map_err(|e| e.to_string())?
    {
        if meta.title.is_some() || meta.creators.is_some() {
            upsert_entry_meta(
                ctx,
                &key,
                filename,
                meta,
                existing.chunks.max(0) as i32,
                &existing.kind,
                existing.embedded,
            )
            .await?;
        }
        return Ok((key, existing.chunks.max(0) as usize, true));
    }
    ctx.storage
        .upload(Path::new(&key), &Bytes::copy_from_slice(bytes))
        .await
        .map_err(|e| format!("s3 upload: {e}"))?;
    let Some(text) = rdg_core::extract::extract_text(filename, content_type, bytes) else {
        upsert_entry_meta(ctx, &key, filename, meta, 0, "unsupported", false).await?;
        return Ok((key, 0, false));
    };
    let chunks = rdg_core::extract::chunk_text(&text, 2000);
    // 批量嵌入（PoC-17）：单次 ONNX session 摊销，10x 级提速
    let embedder = rdg_core::search::embedder::Embedder::from_env();
    let vectors = embedder.embed_passages(&chunks);
    let rows: Vec<(String, Vec<f32>, String)> = chunks
        .iter()
        .zip(vectors)
        .enumerate()
        .map(|(i, (chunk, vector))| (format!("{filename}#{i}"), vector, chunk.clone()))
        .collect();
    let n = match ctx
        .shared_store
        .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
    {
        Some(engine) => {
            rdg_core::search::lance::add_rows(&engine.table, rows)
                .await
                .map(|_| chunks.len())
                .unwrap_or(0)
        }
        None => 0,
    };
    let kind = kind_of(filename, content_type);
    let embedded = n > 0;
    upsert_entry_meta(ctx, &key, filename, meta, n as i32, kind, embedded).await?;
    Ok((key, n, false))
}

/// 内容归类（entries.kind）。
fn kind_of(filename: &str, content_type: &str) -> &'static str {
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "pdf",
        "html" | "htm" => "html",
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tiff" | "tif" => "image",
        "txt" | "md" | "markdown" => "text",
        "epub" | "mobi" | "azw3" | "azw" | "doc" | "docx" | "odt" | "rtf" => "ebook",
        _ if content_type.contains("text/html") => "html",
        _ if content_type.starts_with("image/") => "image",
        _ => "text",
    }
}

/// 落/更 entries 行（s3_key 唯一；并发插入撞唯一约束如实报错）。
/// title 可选（zlib/arxiv 等带书名的采集面传入；缺省回落 filename）。
async fn upsert_entry(
    ctx: &AppContext,
    key: &str,
    filename: &str,
    chunks: i32,
    kind: &str,
    embedded: bool,
) -> Result<(), String> {
    upsert_entry_meta(ctx, key, filename, &DocMeta::default(), chunks, kind, embedded).await
}

/// 文档元数据（Zotero 形字段子集——采集面自带时填，缺省 None）。
#[derive(Default, Clone)]
pub struct DocMeta {
    pub title: Option<String>,
    /// creators JSON 数组形：`[{"name":"Steve Klabnik"}]`
    pub creators: Option<String>,
    pub pub_date: Option<String>,
    pub publisher: Option<String>,
    pub url: Option<String>,
    pub doi: Option<String>,
    pub abstract_: Option<String>,
}

async fn upsert_entry_meta(
    ctx: &AppContext,
    key: &str,
    filename: &str,
    meta: &DocMeta,
    chunks: i32,
    kind: &str,
    embedded: bool,
) -> Result<(), String> {
    use crate::models::entries;
    let now = chrono::Utc::now();
    let existing = entries::Model::find_by_key(&ctx.db, key)
        .await
        .map_err(|e| e.to_string())?;
    match existing {
        Some(m) => {
            entries::ActiveModel {
                id: sea_orm::Set(m.id),
                chunks: sea_orm::Set(chunks),
                embedded: sea_orm::Set(embedded),
                title: sea_orm::Set(meta.title.clone()),
                creators: sea_orm::Set(meta.creators.clone()),
                pub_date: sea_orm::Set(meta.pub_date.clone()),
                publisher: sea_orm::Set(meta.publisher.clone()),
                url: sea_orm::Set(meta.url.clone()),
                doi: sea_orm::Set(meta.doi.clone()),
                abstract_: sea_orm::Set(meta.abstract_.clone()),
                updated_at: sea_orm::Set(now.into()),
                ..Default::default()
            }
            .update(&ctx.db)
            .await
            .map_err(|e| format!("entries update: {e}"))?;
        }
        None => {
            entries::ActiveModel {
                s3_key: sea_orm::Set(key.to_string()),
                filename: sea_orm::Set(filename.to_string()),
                title: sea_orm::Set(meta.title.clone()),
                creators: sea_orm::Set(meta.creators.clone()),
                pub_date: sea_orm::Set(meta.pub_date.clone()),
                publisher: sea_orm::Set(meta.publisher.clone()),
                url: sea_orm::Set(meta.url.clone()),
                doi: sea_orm::Set(meta.doi.clone()),
                abstract_: sea_orm::Set(meta.abstract_.clone()),
                chunks: sea_orm::Set(chunks),
                kind: sea_orm::Set(kind.to_string()),
                embedded: sea_orm::Set(embedded),
                created_at: sea_orm::Set(now.into()),
                updated_at: sea_orm::Set(now.into()),
                ..Default::default()
            }
            .insert(&ctx.db)
            .await
            .map_err(|e| format!("entries insert: {e}"))?;
        }
    }
    Ok(())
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
            .map_err(|e| Error::BadRequest(format!("read field: {e}")))?
            .to_vec();
        let bytes = data.as_slice();
        if bytes.len() > max_upload() {
            return Err(Error::BadRequest(format!(
                "file too large: {} > {}",
                bytes.len(),
                max_upload()
            )));
        }
        let (key, n, skipped) = ingest_bytes(&ctx, &filename, &content_type, bytes)
            .await
            .map_err(Error::Message)?;
        ingested.push(serde_json::json!({
            "file": filename,
            "s3_key": key,
            "chunks": n,
            "skipped": skipped,
        }));
    }
    format::json(serde_json::json!({ "uploaded": ingested }))
}

pub fn routes() -> Routes {
    Routes::new().add("/api/upload", post(upload))
}
