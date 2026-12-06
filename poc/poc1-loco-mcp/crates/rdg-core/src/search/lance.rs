//! lancedb 检索引擎（PoC-7）：collection 开在 rustfs S3（s3:// 路径），
//! 与文档本体同数据面——本地零索引态，容器重启/迁移即连即查。
//! 实现 SearchIndex 的 async 伴生面（lance API 全异步，与 SQLite 的
//! 同步 trait 形不同——上层按 async 调用）。
//!
//! 判例：S3 凭据经 storage_options 注 object_store；schema 固定
//! id/vector/text 三列；arrow 类型用同族直接依赖（55 线）。

use crate::search::{rrf_merge, SearchHit, SearchMode};
use arrow::array::{types::Float32Type, FixedSizeListArray, Float32Array, RecordBatch, StringArray};
use arrow::array::Array as _;
use arrow::datatypes::{DataType, Field, Schema};
use lancedb::connection::Connection;
use lancedb::index::scalar::{FtsIndexBuilder, FullTextSearchQuery};
use lancedb::query::{ExecutableQuery, QueryBase};
use lancedb::table::Table as LanceTable;
use std::sync::Arc;

/// 向量维度 = 当前嵌入档（PoC-10：fake=64 / e5=384——env 定档，
/// schema 级决定，换档即换索引）。
static DIM: std::sync::LazyLock<i32> = std::sync::LazyLock::new(|| {
    crate::search::embedder::Embedder::from_env().dim() as i32
});
const TABLE: &str = "chunks";

/// arrow RecordBatchReader 适配器（IntoArrow 要求实现 arrow 的 trait）。
struct BatchIter {
    schema: Arc<Schema>,
    batches: std::vec::IntoIter<RecordBatch>,
}

impl BatchIter {
    fn new(schema: Arc<Schema>, batches: Vec<RecordBatch>) -> Self {
        Self { schema, batches: batches.into_iter() }
    }
}

impl Iterator for BatchIter {
    type Item = Result<RecordBatch, arrow::error::ArrowError>;
    fn next(&mut self) -> Option<Self::Item> {
        self.batches.next().map(Ok)
    }
}

impl arrow::array::RecordBatchReader for BatchIter {
    fn schema(&self) -> Arc<Schema> {
        self.schema.clone()
    }
}

/// 从 env 组 S3 storage_options（AWS_* 标准组 + rustfs 私有项）。
fn s3_storage_options() -> Vec<(String, String)> {
    let mut opts = vec![
        ("aws_access_key_id".to_string(), env_or("AWS_ACCESS_KEY_ID", "")),
        ("aws_secret_access_key".to_string(), env_or("AWS_SECRET_ACCESS_KEY", "")),
        ("aws_default_region".to_string(), env_or("AWS_DEFAULT_REGION", "us-east-1")),
        ("allow_http".to_string(), "true".to_string()),
    ];
    if let Some(ep) = std::env::var_os("AWS_ENDPOINT_URL").filter(|v| !v.is_empty()) {
        opts.push(("endpoint".to_string(), ep.to_string_lossy().into_owned()));
    }
    opts
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// 连接 S3 上的 lancedb（uri s3://bucket/path 或本地目录）。
pub async fn connect(uri: &str) -> Result<Connection, String> {
    lancedb::connect(uri)
        .storage_options(s3_storage_options())
        .execute()
        .await
        .map_err(|e| format!("lancedb connect {uri}: {e}"))
}

fn schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), *DIM),
            true,
        ),
        Field::new("text", DataType::Utf8, false),
    ]))
}

fn to_batch(rows: &[(String, Vec<f32>, String)]) -> RecordBatch {
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let texts: Vec<&str> = rows.iter().map(|r| r.2.as_str()).collect();
    let vectors = FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
        rows.iter()
            .map(|r| Some(r.1.iter().map(|v| Some(*v)).collect::<Vec<Option<f32>>>())),
        *DIM,
    );
    RecordBatch::try_new(
        schema(),
        vec![
            Arc::new(StringArray::from(ids)),
            Arc::new(vectors),
            Arc::new(StringArray::from(texts)),
        ],
    )
    .expect("record batch 构造")
}

/// 确保 chunks 表存在（首用建空表带 schema）。
pub async fn ensure_table(db: &Connection) -> Result<LanceTable, String> {
    let names = db
        .table_names()
        .execute()
        .await
        .map_err(|e| format!("list tables: {e}"))?;
    if names.contains(&TABLE.to_string()) {
        db.open_table(TABLE)
            .execute()
            .await
            .map_err(|e| format!("open: {e}"))
    } else {
        let empty = RecordBatch::new_empty(schema());
        let reader = BatchIter::new(schema(), vec![empty]);
        db.create_table(TABLE, reader)
            .execute()
            .await
            .map_err(|e| format!("create: {e}"))
    }
}

/// 批量入库。
pub async fn add_rows(
    table: &LanceTable,
    rows: Vec<(String, Vec<f32>, String)>,
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let batch = to_batch(&rows);
    table
        .add(BatchIter::new(schema(), vec![batch]))
        .execute()
        .await
        .map_err(|e| format!("lance add: {e}"))?;
    // 判例：lance FTS 是静态倒排索引——add 不自动更新，写后重建
    // （replace(true) 原子换；万级 chunk 重建秒级，批量场景可改为任务化）
    ensure_fts_index(table).await
}

/// 按 id 前缀删除文档（chunk id 形如 `filename#N`——前缀 = 文件名；
/// LIKE 转义同 search_keyword 判例）。删后重建 FTS（倒排静态判例）。
/// 返回删除行数。
pub async fn delete_by_id_prefix(table: &LanceTable, prefix: &str) -> Result<usize, String> {
    let raw = prefix.trim().replace('\'', "''");
    let pattern = format!("{}%", raw.replace('%', r"\%").replace('_', r"\_"));
    let before = count(table).await?;
    table
        .delete(&format!("id LIKE '{pattern}' ESCAPE '\\'"))
        .await
        .map_err(|e| format!("lance delete: {e}"))?;
    let after = count(table).await?;
    ensure_fts_index(table).await?;
    Ok(before.saturating_sub(after))
}

/// 建 FTS 索引（幂等，名字 text_idx）。
pub async fn ensure_fts_index(table: &LanceTable) -> Result<(), String> {
    ensure_fts_index_named(table).await
}

/// 强制重建 FTS 索引（drop 旧的再建——add 后倒排索引不自动更新，判例）。
pub async fn ensure_fts_index_named(table: &LanceTable) -> Result<(), String> {
    let _ = table.drop_index("text_idx").await;
    table
        .create_index(&["text"], lancedb::index::Index::FTS(FtsIndexBuilder::default()))
        .replace(true)
        .execute()
        .await
        .map_err(|e| format!("lance fts index rebuild: {e}"))
}

/// 行数。
pub async fn count(table: &LanceTable) -> Result<usize, String> {
    table
        .count_rows(None)
        .await
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

/// 全表 id 列（entries 对账回填用——前缀聚合 chunk 计数）。
pub async fn all_ids(table: &LanceTable) -> Result<Vec<String>, String> {
    use futures::TryStreamExt as _;
    let stream = table
        .query()
        .select(lancedb::query::Select::Columns(vec!["id".to_string()]))
        .execute()
        .await
        .map_err(|e| format!("lance all_ids query: {e}"))?;
    let batches: Vec<arrow::array::RecordBatch> =
        stream.try_collect().await.map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    for batch in &batches {
        if let Some(col) = batch.column_by_name("id") {
            if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
                for i in 0..arr.len() {
                    ids.push(arr.value(i).to_string());
                }
            }
        }
    }
    Ok(ids)
}

fn hits_from_batch(batch: &RecordBatch, matched: &str) -> Vec<SearchHit> {
    let ids = batch
        .column_by_name("id")
        .and_then(|c| c.as_any().downcast_ref::<StringArray>());
    let texts = batch
        .column_by_name("text")
        .and_then(|c| c.as_any().downcast_ref::<StringArray>());
    let (Some(ids), Some(texts)) = (ids, texts) else {
        return Vec::new();
    };
    (0..ids.len())
        .map(|i| SearchHit {
            id: ids.value(i).to_string(),
            text: texts.value(i).to_string(),
            score: 0.0,
            matched: matched.to_string(),
        })
        .collect()
}

async fn collect_hits(stream: lancedb::arrow::SendableRecordBatchStream, matched: &str) -> Result<Vec<SearchHit>, String> {
    use futures::TryStreamExt as _;
    let batches = stream.try_collect::<Vec<_>>().await.map_err(|e| e.to_string())?;
    let mut hits = Vec::new();
    for b in batches {
        hits.extend(hits_from_batch(&b, matched));
    }
    Ok(hits)
}

/// 关键字检索（FTS）。
pub async fn search_keyword(
    table: &LanceTable,
    query: &str,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let fts = async {
        let stream = table
            .query()
            .full_text_search(FullTextSearchQuery::new(query.to_string()))
            .limit(top_k)
            .execute()
            .await
            .map_err(|e| format!("lance fts query: {e}"))?;
        collect_hits(stream, "keyword").await
    }
    .await;
    // FTS 增量判例：跨进程写入后静态索引训练滞后，命中空时 LIKE 兜底
    match fts {
        Ok(hits) if !hits.is_empty() => Ok(hits),
        _ => {
            // LIKE 通配转义 + 单引号转义（防 SQL 引号炸裂与注入面）
            let raw = query.trim().replace('\'', "''");
            let pattern = format!("%{}%", raw.replace('%', r"\%").replace('_', r"\_"));
            let stream = table
                .query()
                .only_if(format!("text LIKE '{pattern}' ESCAPE '\'"))
                .limit(top_k)
                .execute()
                .await
                .map_err(|e| format!("lance like query: {e}"))?;
            collect_hits(stream, "keyword").await
        }
    }
}

/// 向量检索。
pub async fn search_vector(
    table: &LanceTable,
    embedding: &[f32],
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let column = Float32Array::from(embedding.to_vec());
    let stream = table
        .vector_search(&column as &dyn arrow::array::Array)
        .map_err(|e| format!("lance vector search: {e}"))?
        .limit(top_k)
        .execute()
        .await
        .map_err(|e| format!("lance vector query: {e}"))?;
    collect_hits(stream, "vector").await
}

/// 混合：两路分别查 + RRF（lance 0.21 无原生 hybrid execute——
/// execute_hybrid 在 0.43 线；客户端 RRF 同语义）。
pub async fn search_hybrid(
    table: &LanceTable,
    query: &str,
    embedding: &[f32],
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let kw = search_keyword(table, query, top_k.max(10)).await?;
    let vc = search_vector(table, embedding, top_k.max(10)).await?;
    Ok(rrf_merge(kw, vc, top_k))
}

/// 模式分发。
pub async fn search(
    table: &LanceTable,
    mode: SearchMode,
    query: &str,
    embedding: &[f32],
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    match mode {
        SearchMode::Keyword => search_keyword(table, query, top_k).await,
        SearchMode::Vector => search_vector(table, embedding, top_k).await,
        SearchMode::Hybrid => search_hybrid(table, query, embedding, top_k).await,
    }
}
