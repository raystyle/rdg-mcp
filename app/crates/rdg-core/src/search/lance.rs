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

/// 关键字检索（FTS + 布尔/字段组合——PoC-27 高级检索）。
/// 单词查询直通 FTS；布尔/字段查询走多路 FTS + 客户端集合运算。
pub async fn search_keyword(
    table: &LanceTable,
    query: &str,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    search_parsed(table, &crate::search::query::parse_query(query), top_k).await
}

/// 解析态检索入口（mcp/shelf 先 parse_query 再入——嵌入向量按
/// free_text 算，本函数不做嵌入）。
pub async fn search_parsed(
    table: &LanceTable,
    pq: &crate::search::query::ParsedQuery,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    use crate::search::query::BoolNode;
    let sql = crate::search::query::sql_filter(pq);
    // 无布尔词项（纯 field: 过滤）：全表扫 SQL 谓词
    let Some(filter) = &pq.filter else {
        if let Some(sql) = sql {
            let stream = table
                .query()
                .only_if(sql)
                .limit(top_k)
                .execute()
                .await
                .map_err(|e| format!("lance field-only query: {e}"))?;
            return collect_hits(stream, "keyword").await;
        }
        return Ok(Vec::new());
    };
    // 单词/短语直通（快路径——绝大多数查询）
    if let (BoolNode::Term(t), None) = (filter, &sql) {
        return fts_single(table, t, top_k).await;
    }
    if let (BoolNode::Phrase(p), None) = (filter, &sql) {
        return fts_single(table, p, top_k).await;
    }
    // 布尔组合：叶词各查一路（带 SQL 过滤），客户端按 AST 集合运算
    let leaves = crate::search::query::leaf_terms(filter);
    let mut sets: std::collections::HashMap<String, Vec<SearchHit>> =
        std::collections::HashMap::new();
    for term in &leaves {
        let mut hits = fts_filtered(table, term, &sql, top_k.max(50)).await?;
        // id 去重保序（FTS 与 LIKE 兜底可能双源）
        let mut seen = std::collections::HashSet::new();
        hits.retain(|h| seen.insert(h.id.clone()));
        sets.insert(term.clone(), hits);
    }
    let empty = || -> Vec<SearchHit> { Vec::new() };
    fn eval(
        node: &crate::search::query::BoolNode,
        sets: &std::collections::HashMap<String, Vec<SearchHit>>,
        empty: &dyn Fn() -> Vec<SearchHit>,
    ) -> Vec<SearchHit> {
        use crate::search::query::BoolNode;
        match node {
            BoolNode::Term(t) | BoolNode::Phrase(t) => {
                sets.get(t).cloned().unwrap_or_else(|| empty())
            }
            BoolNode::And(v) => {
                let mut acc: Option<Vec<SearchHit>> = None;
                for c in v {
                    let cur = eval(c, sets, empty);
                    acc = Some(match acc {
                        None => cur,
                        Some(prev) => prev
                            .into_iter()
                            .filter(|h| cur.iter().any(|c| c.id == h.id))
                            .collect(),
                    });
                }
                acc.unwrap_or_else(|| empty())
            }
            BoolNode::Or(v) => {
                let mut out: Vec<SearchHit> = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for c in v {
                    for h in eval(c, sets, empty) {
                        if seen.insert(h.id.clone()) {
                            out.push(h);
                        }
                    }
                }
                out
            }
            BoolNode::Not(c) => {
                let _ = c; // NOT 在叶集层面无法全表补集——见下方 NOT 处理注记
                Vec::new()
            }
        }
    }
    let mut hits = eval(filter, &sets, &empty);
    // NOT 语义：从结果集中减去 NOT 子树叶词命中（检索域 = 各叶词命中
    // 并集而非全表——lance 无 negation FTS 面，此为近似语义：结果
    // 减法已足够「排除噪声」的用户意图）
    subtract_not(filter, &mut hits, &sets);
    hits.truncate(top_k);
    Ok(hits)
}

/// NOT 子树命中集合减法。
fn subtract_not(
    node: &crate::search::query::BoolNode,
    hits: &mut Vec<SearchHit>,
    sets: &std::collections::HashMap<String, Vec<SearchHit>>,
) {
    use crate::search::query::BoolNode;
    match node {
        BoolNode::Not(c) => {
            let excluded: std::collections::HashSet<String> =
                crate::search::query::leaf_terms(c)
                    .iter()
                    .flat_map(|t| sets.get(t).map(|v| v.iter().map(|h| h.id.clone()).collect::<Vec<_>>()).unwrap_or_default())
                    .collect();
            hits.retain(|h| !excluded.contains(&h.id));
        }
        BoolNode::And(v) | BoolNode::Or(v) => {
            for c in v {
                subtract_not(c, hits, sets);
            }
        }
        _ => {}
    }
}

/// 单词 FTS（快路径——原 search_keyword 语义全保）。
async fn fts_single(
    table: &LanceTable,
    term: &str,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let fts = async {
        let stream = table
            .query()
            .full_text_search(FullTextSearchQuery::new(term.to_string()))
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
            let raw = term.trim().replace('\'', "''");
            let pattern = format!("%{}%", raw.replace('%', r"\%").replace('_', r"\_"));
            let stream = table
                .query()
                .only_if(format!("text LIKE '{pattern}' ESCAPE '\\'"))
                .limit(top_k)
                .execute()
                .await
                .map_err(|e| format!("lance like query: {e}"))?;
            collect_hits(stream, "keyword").await
        }
    }
}

/// 带 SQL 过滤的叶词查询（布尔组合用）。
async fn fts_filtered(
    table: &LanceTable,
    term: &str,
    sql: &Option<String>,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let fts = async {
        let q = table.query().full_text_search(FullTextSearchQuery::new(term.to_string()));
        let q = if let Some(sql) = sql { q.only_if(sql.clone()) } else { q };
        let stream = q
            .limit(top_k)
            .execute()
            .await
            .map_err(|e| format!("lance fts filtered query: {e}"))?;
        collect_hits(stream, "keyword").await
    }
    .await;
    match fts {
        Ok(hits) if !hits.is_empty() => Ok(hits),
        _ => {
            let raw = term.trim().replace('\'', "''");
            let pattern = format!("%{}%", raw.replace('%', r"\%").replace('_', r"\_"));
            let cond = match sql {
                Some(s) => format!("({s}) AND text LIKE '{pattern}' ESCAPE '\\'"),
                None => format!("text LIKE '{pattern}' ESCAPE '\\'"),
            };
            let stream = table
                .query()
                .only_if(cond)
                .limit(top_k)
                .execute()
                .await
                .map_err(|e| format!("lance like filtered query: {e}"))?;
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
    search_vector_filtered(table, embedding, &None, top_k).await
}

/// 向量检索（带 SQL 过滤——file:/ext: 字段限定面）。
pub async fn search_vector_filtered(
    table: &LanceTable,
    embedding: &[f32],
    sql: &Option<String>,
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let column = Float32Array::from(embedding.to_vec());
    let vq = table
        .vector_search(&column as &dyn arrow::array::Array)
        .map_err(|e| format!("lance vector search: {e}"))?;
    let vq = if let Some(sql) = sql { vq.only_if(sql.clone()) } else { vq };
    let stream = vq
        .limit(top_k)
        .execute()
        .await
        .map_err(|e| format!("lance vector query: {e}"))?;
    collect_hits(stream, "vector").await
}

/// 混合：两路分别查 + RRF（lance 0.21 无原生 hybrid execute——
/// execute_hybrid 在 0.43 线；客户端 RRF 同语义）。
/// 布尔面：keyword 路走解析组合；vector 路 SQL 过滤 + 嵌入按 free_text。
pub async fn search_hybrid(
    table: &LanceTable,
    query: &str,
    embedding: &[f32],
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let pq = crate::search::query::parse_query(query);
    search_hybrid_parsed(table, &pq, embedding, top_k).await
}

/// 解析态混合入口。
pub async fn search_hybrid_parsed(
    table: &LanceTable,
    pq: &crate::search::query::ParsedQuery,
    embedding: &[f32],
    top_k: usize,
) -> Result<Vec<SearchHit>, String> {
    let kw = search_parsed(table, pq, top_k.max(10)).await?;
    let vc = search_vector_filtered(table, embedding, &crate::search::query::sql_filter(pq), top_k.max(10)).await?;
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
