//! PoC-2 存储连通面：`/api/storage` 探测 rustfs 桶（Loco Storage → S3）。
//! upload → download → delete 三操作 roundtrip。

use axum::body::Bytes;
use loco_rs::prelude::*;
use std::path::Path;


async fn check(State(ctx): State<AppContext>) -> Result<Response> {
    let key = format!("poc2/probe-{}.txt", chrono::Utc::now().timestamp());
    let path = Path::new(&key);
    let body = Bytes::from_static(b"rdg-mcp poc2 storage roundtrip");

    let upload_ok = ctx.storage.upload(path, &body).await.is_ok();
    let downloaded: Option<Vec<u8>> = match upload_ok {
        true => ctx.storage.download(path).await.ok(),
        false => None,
    };
    let content_ok = downloaded.is_some_and(|bytes| bytes == body.as_ref());
    let delete_ok = ctx.storage.delete(path).await.is_ok();

    format::json(serde_json::json!({
        "storage_driver": "aws(s3)",
        "bucket": "rdg-mcp-data",
        "endpoint": "http://lan-linux2:9000",
        "upload_ok": upload_ok,
        "content_matches": content_ok,
        "delete_ok": delete_ok,
        "roundtrip": upload_ok && content_ok && delete_ok,
    }))
}

pub fn routes() -> Routes {
    Routes::new().add("/api/storage", get(check))
}
