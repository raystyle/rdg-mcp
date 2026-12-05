//! PoC-1 REST 面：最小 controller（`/api/ping`），与 `/mcp` 同进程共存对照。

use loco_rs::prelude::*;

#[debug_handler]
async fn ping() -> Result<Response> {
    format::json(serde_json::json!({
        "app": env!("CARGO_CRATE_NAME"),
        "version": env!("CARGO_PKG_VERSION"),
        "pong": true, "hot_reload": "v2",
    }))
}

pub fn routes() -> Routes {
    Routes::new().add("/api/ping", get(ping))
}
