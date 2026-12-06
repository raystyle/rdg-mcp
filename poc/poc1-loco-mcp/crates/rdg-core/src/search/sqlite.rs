//! SQLite 起步路线（PoC-4）：内存 FTS5 trigram + 暴力余弦 + RRF。
//! 已封存为小规模/单机备选——主路线 lancedb（lance.rs，PoC-7）。

use super::{cosine, rrf_merge, SearchHit, SearchIndex};
use rusqlite::Connection;
use std::collections::HashMap;

/// SQLite + 内存向量混合索引。
pub struct SqliteIndex {
    conn: Connection,
    /// id → (text, embedding) 内存镜像（暴力余弦用）。
    vectors: HashMap<String, (String, Vec<f32>)>,
}

impl SqliteIndex {
    /// 新建索引（内存 SQLite + FTS5 虚表）。
    pub fn new() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE chunks USING fts5(id UNINDEXED, text, tokenize='trigram');",
        )?;
        Ok(Self { conn, vectors: HashMap::new() })
    }

    /// 已入库 chunk 数。
    pub fn len(&self) -> usize {
        self.conn
            .query_row("SELECT count(*) FROM chunks", [], |row| row.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 短查询（<3 字符，CJK 两字词）的 LIKE 兜底。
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
        rrf_merge(kw, vc, top_k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::fake_embedding;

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
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, "c1");
        let zh = idx.search_keyword("编译", 5);
        assert!(!zh.is_empty(), "中文两字词 LIKE 兜底应命中");
    }

    #[test]
    fn vector_similarity_orders_correctly() {
        let idx = index_with_corpus();
        let q = fake_embedding("docker reload watch", 64);
        let hits = idx.search_vector(&q, 3);
        assert_eq!(hits[0].id, "c3");
    }

    #[test]
    fn hybrid_rrf_merges_both_channels() {
        let idx = index_with_corpus();
        let q = fake_embedding("hybrid keyword vector", 64);
        let hits = idx.search_hybrid("hybrid keyword", &q, 3);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].matched, "hybrid");
        assert_eq!(hits[0].id, "c1");
    }
}
