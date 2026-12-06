//! 引擎装配（PoC-7）：S3 上的 lancedb 单例连接 + 表句柄，
//! rdg-app 三处（mcp/worker/upload）共用。启动时 ensure_table +
//! ensure_fts_index（幂等）。
//!
//! 判例：lancedb Table 句柄非 Send+Sync 直存会卡（内部 Arc 可克隆，
//! 但统一走 Mutex<Engine> 最稳——读多写少场景锁竞争可忽略）。

use crate::search::lance;
use lancedb::connection::Connection;
use lancedb::table::Table;
use std::sync::Arc;

/// 组合句柄：连接 + chunks 表。
pub struct Engine {
    pub db: Connection,
    pub table: Table,
}

/// 打开引擎（S3 uri 形态：s3://bucket/index/...；本地：/path）。
/// 幂等：表不存在则建；FTS 索引幂等补建。
pub async fn open(uri: &str) -> Result<Arc<Engine>, String> {
    let db = lance::connect(uri).await?;
    let table = lance::ensure_table(&db).await?;
    lance::ensure_fts_index(&table).await?;
    Ok(Arc::new(Engine { db, table }))
}

/// 索引 uri（env LANCEDB_URI 或缺省 s3://rdg-mcp-data/index）。
pub fn default_uri() -> String {
    std::env::var("LANCEDB_URI").unwrap_or_else(|_| "s3://rdg-mcp-data/index".to_string())
}
