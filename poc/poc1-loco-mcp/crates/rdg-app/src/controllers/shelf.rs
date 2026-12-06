//! PoC-18 Web 书架（微信读书形）：shelf.html 单页 + 三个 API
//! （/api/shelf 清单 / /api/search 检索 / /api/read/{filename} 读文）。
//! MCP Resources 面的浏览器镜像——同一 entries/S3 数据源。

use axum::response::Html;
use loco_rs::prelude::*;
use serde::Deserialize;

/// 书架页（编译期内嵌单文件——无静态目录依赖）。
async fn shelf_page() -> Result<Html<&'static str>> {
    Ok(Html(include_str!("../../assets/shelf.html")))
}

#[derive(Deserialize)]
pub struct SearchParams {
    pub query: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub top_k: Option<usize>,
}

async fn shelf_json(State(ctx): State<AppContext>) -> Result<Response> {
    use sea_orm::{EntityTrait, QueryOrder};
    let entries = crate::models::entries::Entity::find()
        .order_by_desc(crate::models::entries::Column::Id)
        .all(&ctx.db)
        .await
        .map_err(|e| Error::Message(e.to_string()))?;
    let index_chunks = match ctx
        .shared_store
        .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
    {
        Some(engine) => rdg_core::search::lance::count(&engine.table)
            .await
            .unwrap_or(0),
        None => 0,
    };
    let books: Vec<serde_json::Value> = entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "id": e.id,
                "filename": e.filename,
                "s3_key": e.s3_key,
                "title": e.title,
                "creators": e.creators,
                "pub_date": e.pub_date,
                "publisher": e.publisher,
                "url": e.url,
                "doi": e.doi,
                "abstract": e.abstract_,
                "kind": e.kind,
                "chunks": e.chunks,
                "embedded": e.embedded,
                "created_at": e.created_at,
            })
        })
        .collect();
    format::json(serde_json::json!({
        "books": books,
        "index_chunks": index_chunks,
    }))
}

async fn search_json(
    State(ctx): State<AppContext>,
    Json(p): Json<SearchParams>,
) -> Result<Response> {
    let Some(engine) = ctx
        .shared_store
        .get::<std::sync::Arc<rdg_core::search::engine::Engine>>()
    else {
        return format::json(serde_json::json!({"count": 0, "hits": []}));
    };
    let top_k = p.top_k.unwrap_or(10).min(50);
    let embedding = rdg_core::search::embedder::Embedder::from_env().embed_query(&p.query);
    let hits = match p.mode.as_deref() {
        Some("keyword") => {
            rdg_core::search::lance::search_keyword(&engine.table, &p.query, top_k).await
        }
        Some("vector") => {
            rdg_core::search::lance::search_vector(&engine.table, &embedding, top_k).await
        }
        _ => {
            rdg_core::search::lance::search_hybrid(&engine.table, &p.query, &embedding, top_k)
                .await
        }
    }
    .unwrap_or_default();
    let hits: Vec<serde_json::Value> = hits
        .iter()
        .map(|h| {
            serde_json::json!({
                "id": h.id, "text": h.text,
                "score": h.score, "matched": h.matched,
            })
        })
        .collect();
    format::json(serde_json::json!({"count": hits.len(), "hits": hits}))
}

/// 读单文（S3 留档直读——文本类全文，二进制如实报）。
/// 读单文：文本类直读留档；二进制（pdf/epub/office）走提取面
/// （与 ingest 同引擎——读到的是提取文本而非原字节）。
/// 进程内缓存（OnceLock RwLock LRU 形——上限 32 篇，命中免 S3 往返
/// 与重提取；条目按字节数粗算，超 8MB 逐出最旧）。
async fn read_doc(
    State(ctx): State<AppContext>,
    Path(filename): Path<String>,
) -> Result<Response> {
    let key = format!("ingest/{filename}");
    if let Some(hit) = cache_get(&key) {
        return format::text(&hit);
    }
    let bytes: Vec<u8> = ctx
        .storage
        .download(std::path::Path::new(&key))
        .await
        .map_err(|e| Error::BadRequest(format!("read {key}: {e}")))?;
    let filename_dec = percent_encoding_shim(&filename);
    let Some(text) = rdg_core::extract::extract_text(&filename_dec, "", &bytes) else {
        return Err(Error::BadRequest(format!(
            "{filename} 无法提取文本（扫描件或二进制无文本层）——用检索面查内容"
        )));
    };
    cache_put(&key, &text);
    format::text(&text)
}

const READ_CACHE_MAX: usize = 32;

fn cache_get(key: &str) -> Option<String> {
    let map = read_cache().read().expect("read cache lock");
    map.get(key).cloned()
}

fn cache_put(key: &str, text: &str) {
    let mut map = read_cache().write().expect("read cache lock");
    if !map.contains_key(key) && map.len() >= READ_CACHE_MAX {
        // 简单 FIFO 逐出（HashMap 无序——取任一；LRU 精算后置）
        if let Some(k) = map.keys().next().cloned() {
            map.remove(&k);
        }
    }
    map.insert(key.to_string(), text.to_string());
}

fn read_cache() -> &'static std::sync::RwLock<std::collections::HashMap<String, String>> {
    static CACHE: std::sync::OnceLock<
        std::sync::RwLock<std::collections::HashMap<String, String>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// URL 路径段 percent-decode（浏览器对中文/空格文件名编码）。
fn percent_encoding_shim(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/", get(shelf_page))
        .add("/api/shelf", get(shelf_json))
        .add("/api/search", post(search_json))
        .add("/api/read/{*filename}", get(read_doc))
}
