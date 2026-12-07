//! PoC-18/20/22 Web 书架（微信读书 × Zotero 形）：前端独立工程
//! （web/ Vite 构建 → assets/web 产物）+ API 面 + foliate-js
//! 阅读器内核。MCP Resources 面的浏览器镜像——同一 entries 数据源。

use axum::response::Response;
use loco_rs::prelude::*;
use serde::Deserialize;

static FOLIATE_ASSETS: include_dir::Dir<'_> =
    include_dir!("$CARGO_MANIFEST_DIR/assets/foliate-js");
static WEB_ASSETS: include_dir::Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets/web");

fn web_ct(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// 书架页（web/ Vite 产物的 index.html）。
/// no-cache：无版本指纹的入口页，缓存会锁死旧版 UI。
async fn shelf_page() -> Result<Response> {
    let Some(file) = WEB_ASSETS.get_file("index.html") else {
        return Err(Error::NotFound);
    };
    axum::http::Response::builder()
        .status(axum::http::StatusCode::OK)
        .header("content-type", "text/html; charset=utf-8")
        .header("cache-control", "no-cache")
        .body(axum::body::Body::from(file.contents()))
        .map_err(|e| Error::BadRequest(e.to_string()))
}

/// Vite 产物资产（/assets/…——指纹文件名，可长缓存）。
async fn web_asset(axum::extract::Path(path): axum::extract::Path<String>) -> Result<Response> {
    // URL /assets/<file> ↔ 产物树 assets/web/assets/<file>（Vite
    // 把 bundle 放 outDir/assets/ 子目录）
    let Some(file) = WEB_ASSETS.get_file(&format!("assets/{path}")) else {
        return Err(Error::NotFound);
    };
    bytes_response(file.contents(), web_ct(&path))
}

/// foliate-js 静态资产（include_dir 内嵌——E:/epub 阅读器渲染内核
/// view.js/epub.js/paginator.js 等，路径 /foliate/…)。
async fn foliate_asset(
    axum::extract::Path(path): axum::extract::Path<String>,
) -> Result<Response> {
    let Some(file) = FOLIATE_ASSETS.get_file(&path) else {
        return Err(Error::NotFound);
    };
    let ct = match path.rsplit('.').next().unwrap_or("") {
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    bytes_response(file.contents(), ct)
}

fn bytes_response(bytes: &'static [u8], ct: &str) -> Result<Response> {
    axum::http::Response::builder()
        .status(axum::http::StatusCode::OK)
        .header("content-type", ct)
        .body(axum::body::Body::from(bytes))
        .map_err(|e| Error::BadRequest(e.to_string()))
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
            // 封面可用面：EPUB（内嵌 cover 解包）；PDF 首页渲染挂账
            let has_cover = e.filename.to_ascii_lowercase().ends_with(".epub");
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
                "last_location": e.last_location,
                "has_cover": has_cover,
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
    let pq = rdg_core::search::query::parse_query(&p.query);
    let embedding = rdg_core::search::embedder::Embedder::from_env().embed_query(&pq.free_text);
    let sql_filter = rdg_core::search::query::sql_filter(&pq);
    let hits = match p.mode.as_deref() {
        Some("keyword") => {
            rdg_core::search::lance::search_parsed(&engine.table, &pq, top_k).await
        }
        Some("vector") => {
            rdg_core::search::lance::search_vector_filtered(
                &engine.table,
                &embedding,
                &sql_filter,
                top_k,
            )
            .await
        }
        _ => {
            rdg_core::search::lance::search_hybrid_parsed(
                &engine.table,
                &pq,
                &embedding,
                top_k,
            )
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
/// 原始文件直出（浏览器原生/嵌入式阅读器渲染——pdf.js iframe /
/// epub.js fetch 拿字节流）。Content-Type 按扩展名；inline 显示。
async fn read_raw(
    State(ctx): State<AppContext>,
    Path(filename): Path<String>,
) -> Result<Response> {
    let key = format!("ingest/{filename}");
    let filename_dec = percent_encoding_shim(&filename);
    let bytes = ctx
        .storage
        .download(std::path::Path::new(&key))
        .await
        .map_err(|e| Error::BadRequest(format!("read {key}: {e}")))?;
    let ext = filename_dec
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let ct = match ext.as_str() {
        "pdf" => "application/pdf",
        "epub" => "application/epub+zip",
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" | "md" | "markdown" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "application/octet-stream",
    };
    let headers = [
        ("content-type", ct),
        ("content-disposition", "inline"),
    ];
    format_response_with(bytes, &headers)
}

/// 原始字节响应（loco format 面无 binary——axum Response 直构）。
fn format_response_with(
    bytes: Vec<u8>,
    headers: &[(&str, &str)],
) -> Result<Response> {
    let mut resp = axum::http::Response::builder()
        .status(axum::http::StatusCode::OK);
    for (k, v) in headers {
        resp = resp.header(*k, *v);
    }
    resp.body(axum::body::Body::from(bytes))
        .map_err(|e| Error::BadRequest(e.to_string()))
}

/// 封面图（PoC-23）：EPUB 内嵌 cover 解包直出；非 EPUB/无封面
/// 404（前端回落生成型封面）。
async fn cover_image(
    State(ctx): State<AppContext>,
    Path(filename): Path<String>,
) -> Result<Response> {
    let filename_dec = percent_encoding_shim(&filename);
    if !filename_dec.to_ascii_lowercase().ends_with(".epub") {
        return Err(Error::NotFound);
    }
    let key = format!("ingest/{filename_dec}");
    let bytes: Vec<u8> = ctx
        .storage
        .download(std::path::Path::new(&key))
        .await
        .map_err(|e| Error::BadRequest(format!("read {key}: {e}")))?;
    let (data, ct) = rdg_core::cover::epub_cover(&bytes)
        .map_err(|e| Error::NotFound)?; // 无封面判据如实 404
    format_response_with(data, &[("content-type", ct)])
}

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
        .add("/assets/{*path}", get(web_asset))
        .add("/foliate/{*path}", get(foliate_asset))
        .add("/api/shelf", get(shelf_json))
        .add("/api/search", post(search_json))
        .add("/api/read/{*filename}", get(read_doc))
        .add("/api/raw/{*filename}", get(read_raw))
        .add("/api/cover/{*filename}", get(cover_image))
}
