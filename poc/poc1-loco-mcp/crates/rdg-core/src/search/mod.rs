//! 检索内核：内存 FTS5 + 暴力余弦混合检索（SQLite 起步路线）。
//!
//! PoC-4 裁定：不先引 zvec（预编译 C 库部署税）与 lancedb（beta 重树），
//! 用「SQLite FTS5 关键字 + 内存暴力余弦 + RRF 融合」起步——
//! 万级 chunk CPU 毫秒级，资料库规模够用；引擎面走 trait，
//! 规模超限升 zvec/lancedb（vault 二审裁定已备）。
//!
//! 嵌入面同 trait：本 PoC 用假嵌入（哈希确定性向量）跑通管线，
//! 真 CPU 嵌入（Qwen3/小模型）PoC-5 落地。

use rusqlite::Connection;
use std::collections::HashMap;

/// 一条命中。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchHit {
    /// chunk 主键（确定性 id）。
    pub id: String,
    /// 命中文本片段。
    pub text: String,
    /// RRF 融合分（或单路分）。
    pub score: f32,
    /// 命中来源路（keyword/vector/hybrid）。
    pub matched: String,
}

/// 检索模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// 纯关键字（FTS5）。
    Keyword,
    /// 纯向量（余弦）。
    Vector,
    /// RRF 融合。
    Hybrid,
}

/// 检索索引抽象：rdg-core 的引擎面。SQLite 实现在此，zvec/lancedb
/// 实现未来按同 trait 换装。
pub trait SearchIndex {
    /// 加入一段文本（带确定性 id 与可选向量）。
    fn add(&mut self, id: &str, text: &str, embedding: Option<&[f32]>);
    /// 关键字检索。
    fn search_keyword(&self, query: &str, top_k: usize) -> Vec<SearchHit>;
    /// 向量检索（余弦）。
    fn search_vector(&self, embedding: &[f32], top_k: usize) -> Vec<SearchHit>;
    /// 混合检索（RRF k=60，Cormack 同参）。
    fn search_hybrid(&self, query: &str, embedding: &[f32], top_k: usize) -> Vec<SearchHit>;
}

/// SQLite + 内存向量混合索引。
pub struct SqliteIndex {
    conn: Connection,
    /// id → (text, embedding) 内存镜像（暴力余弦用；万级规模够）。
    vectors: HashMap<String, (String, Vec<f32>)>,
}

impl SqliteIndex {
    /// 新建索引（内存 SQLite + FTS5 虚表）。
    pub fn new() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE chunks USING fts5(id UNINDEXED, text, tokenize='trigram');",
        )?;
        Ok(Self {
            conn,
            vectors: HashMap::new(),
        })
    }

    /// 短查询（<3 字符，CJK 两字词）的 LIKE 兜底：trigram 最小 3 字符。
    fn search_like(&self, query: &str, top_k: usize) -> Vec<SearchHit> {
        let pattern = format!("%{}%", query.trim());
        let sql = format!(
            "SELECT id, text FROM chunks WHERE text LIKE ?1 LIMIT {}",
            top_k
        );
        self.conn
            .prepare(&sql)
            .and_then(|mut stmt| {
                let rows = stmt.query_map(rusqlite::params![pattern], |row| {
                    Ok(SearchHit {
                        id: row.get(0)?,
                        text: row.get(1)?,
                        score: 0.0,
                        matched: "keyword".to_string(),
                    })
                })?;
                let mut out = Vec::new();
                for (rank, r) in rows.enumerate() {
                    if let Ok(mut hit) = r {
                        hit.score = 1.0 / (60.0 + (rank + 1) as f32);
                        out.push(hit);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default()
    }

    /// 已入库 chunk 数（FTS 行数）。
    pub fn len(&self) -> usize {
        self.conn
            .query_row("SELECT count(*) FROM chunks", [], |row| row.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }

    /// 索引是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn rrf_merge(
        keyword: Vec<SearchHit>,
        vector: Vec<SearchHit>,
        top_k: usize,
    ) -> Vec<SearchHit> {
        const K: f32 = 60.0;
        let mut scores: HashMap<String, (f32, SearchHit)> = HashMap::new();
        for (rank, hit) in keyword.iter().enumerate() {
            let s = 1.0 / (K + (rank + 1) as f32);
            scores
                .entry(hit.id.clone())
                .and_modify(|e| e.0 += s)
                .or_insert_with(|| (s, hit.clone()));
        }
        for (rank, hit) in vector.iter().enumerate() {
            let s = 1.0 / (K + (rank + 1) as f32);
            scores
                .entry(hit.id.clone())
                .and_modify(|e| e.0 += s)
                .or_insert_with(|| (s, hit.clone()));
        }
        let mut merged: Vec<SearchHit> = scores
            .into_values()
            .map(|(score, mut hit)| {
                hit.score = score;
                hit.matched = "hybrid".to_string();
                hit
            })
            .collect();
        merged.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        merged.truncate(top_k);
        merged
    }
}

impl SearchIndex for SqliteIndex {
    fn add(&mut self, id: &str, text: &str, embedding: Option<&[f32]>) {
        self.conn
            .execute(
                "INSERT INTO chunks(id, text) VALUES (?1, ?2)",
                rusqlite::params![id, text],
            )
            .ok();
        if let Some(emb) = embedding {
            self.vectors
                .insert(id.to_string(), (text.to_string(), emb.to_vec()));
        }
    }

    fn search_keyword(&self, query: &str, top_k: usize) -> Vec<SearchHit> {
        let sanitized: String = query
            .chars()
            .map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' })
            .collect();
        // trigram 要求 >=3 字符查询；短查询（CJK 两字词常见）走 LIKE 兜底
        if sanitized.trim().chars().count() < 3 {
            return self.search_like(&sanitized, top_k);
        }
        let sql = format!(
            "SELECT id, text, bm25(chunks) FROM chunks WHERE chunks MATCH ?1 ORDER BY bm25(chunks) LIMIT {}",
            top_k
        );
        self.conn
            .prepare(&sql)
            .and_then(|mut stmt| {
                let rows = stmt.query_map(rusqlite::params![sanitized], |row| {
                    Ok(SearchHit {
                        id: row.get(0)?,
                        text: row.get(1)?,
                        score: 0.0,
                        matched: "keyword".to_string(),
                    })
                })?;
                let mut out = Vec::new();
                for (rank, r) in rows.enumerate() {
                    if let Ok(mut hit) = r {
                        // bm25 返回负值（越小越相关）；转正序分：rank 为准
                        hit.score = 1.0 / (60.0 + (rank + 1) as f32);
                        out.push(hit);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default()
    }

    fn search_vector(&self, embedding: &[f32], top_k: usize) -> Vec<SearchHit> {
        let mut scored: Vec<SearchHit> = self
            .vectors
            .iter()
            .filter(|(_, (_, e))| e.len() == embedding.len())
            .map(|(id, (text, e))| SearchHit {
                id: id.clone(),
                text: text.clone(),
                score: cosine(embedding, e),
                matched: "vector".to_string(),
            })
            .collect();
        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);
        scored
    }

    fn search_hybrid(&self, query: &str, embedding: &[f32], top_k: usize) -> Vec<SearchHit> {
        let kw = self.search_keyword(query, top_k.max(10));
        let vc = self.search_vector(embedding, top_k.max(10));
        Self::rrf_merge(kw, vc, top_k)
    }
}

/// 余弦相似度。
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}

/// 假嵌入：确定性哈希向量（管线上生产测试用；真嵌入 PoC-5）。
pub fn fake_embedding(text: &str, dim: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; dim];
    for token in text.split_whitespace() {
        let h = simple_hash(token);
        out[(h as usize) % dim] += 1.0;
    }
    // L2 归一
    let norm = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut out {
            *x /= norm;
        }
    }
    out
}

fn simple_hash(s: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_with_corpus() -> SqliteIndex {
        let mut idx = SqliteIndex::new().unwrap();
        idx.add(
            "c1",
            "hybrid search combines keyword and vector retrieval",
            Some(&fake_embedding("hybrid search combines keyword vector retrieval", 64)),
        );
        idx.add(
            "c2",
            "rust workspace 编译效率 物化 crate",
            Some(&fake_embedding("rust workspace 编译效率 物化", 64)),
        );
        idx.add(
            "c3",
            "docker hot reload cargo watch 容器 热加载",
            Some(&fake_embedding("docker hot reload cargo watch", 64)),
        );
        idx
    }

    #[test]
    fn keyword_hits_english_and_chinese() {
        let idx = index_with_corpus();
        let hits = idx.search_keyword("hybrid retrieval", 5);
        assert!(!hits.is_empty(), "英文 FTS 应命中");
        assert_eq!(hits[0].id, "c1");
        let zh = idx.search_keyword("编译", 5);
        assert!(!zh.is_empty(), "中文 unicode61 分词应命中");
    }

    #[test]
    fn vector_similarity_orders_correctly() {
        let idx = index_with_corpus();
        let q = fake_embedding("docker reload watch", 64);
        let hits = idx.search_vector(&q, 3);
        assert_eq!(hits[0].id, "c3", "语义最近的应是 c3");
    }

    #[test]
    fn hybrid_rrf_merges_both_channels() {
        let idx = index_with_corpus();
        let q = fake_embedding("hybrid keyword vector", 64);
        let hits = idx.search_hybrid("hybrid keyword", &q, 3);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].matched, "hybrid");
        // c1 应在两路都命中 → RRF 分最高
        assert_eq!(hits[0].id, "c1");
    }

    #[test]
    fn cosine_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }
}
