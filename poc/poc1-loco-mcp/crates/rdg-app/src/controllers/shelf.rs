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
                "filename": e.filename,
                "kind": e.kind,
                "chunks": e.chunks,
                "embedded": e.embedded,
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
async fn read_doc(
    State(ctx): State<AppContext>,
    Path(filename): Path<String>,
) -> Result<Response> {
    let key = format!("ingest/{filename}");
    match ctx.storage.download::<String>(std::path::Path::new(&key)).await {
        Ok(text) => format::text(&text),
        Err(e) => Err(Error::BadRequest(format!("read {key}: {e}"))),
    }
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/", get(shelf_page))
        .add("/api/shelf", get(shelf_json))
        .add("/api/search", post(search_json))
        .add("/api/read/{*filename}", get(read_doc))
}
