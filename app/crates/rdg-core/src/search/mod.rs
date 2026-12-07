//! 检索内核：引擎面 SearchIndex trait + 双实现。
//! - sqlite.rs：SQLite FTS5 trigram + 暴力余弦 + RRF（起步/单机小规模）
//! - lance.rs：lancedb（S3 解耦，万级以上 HNSW）——PoC-7 主路线
//!
//! 嵌入面：fake_embedding（哈希确定性向量，管线验证用）；
//! 真嵌入（Qwen3/gte-small）后续接 Embedder trait。

pub mod embedder;
pub mod engine;
pub mod lance;
pub mod query;
pub mod sqlite;

pub use lance as lance_engine;
pub use sqlite::SqliteIndex;

use serde::{Deserialize, Serialize};

/// 一条命中。
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// 纯关键字（FTS）。
    Keyword,
    /// 纯向量（余弦）。
    Vector,
    /// RRF 融合。
    Hybrid,
}

/// 检索索引抽象：rdg-core 的引擎面。实现：SqliteIndex（起步）/
/// lancedb（S3 解耦，PoC-7）。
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

/// RRF 融合（k=60，两路 rank 求和；Cormack SIGIR09 同参）。
pub fn rrf_merge(keyword: Vec<SearchHit>, vector: Vec<SearchHit>, top_k: usize) -> Vec<SearchHit> {
    const K: f32 = 60.0;
    let mut scores: std::collections::HashMap<String, (f32, SearchHit)> = std::collections::HashMap::new();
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

/// 假嵌入：确定性哈希向量（管线上生产测试用；真嵌入后续）。
pub fn fake_embedding(text: &str, dim: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; dim];
    for token in text.split_whitespace() {
        let h = simple_hash(token);
        out[(h as usize) % dim] += 1.0;
    }
    let norm = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut out {
            *x /= norm;
        }
    }
    out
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

    #[test]
    fn rrf_merge_prefers_dual_channel_hits() {
        let kw = vec![SearchHit { id: "a".into(), text: "x".into(), score: 0.0, matched: "keyword".into() }];
        let vc = vec![
            SearchHit { id: "b".into(), text: "y".into(), score: 0.9, matched: "vector".into() },
            SearchHit { id: "a".into(), text: "x".into(), score: 0.8, matched: "vector".into() },
        ];
        let merged = rrf_merge(kw, vc, 5);
        // a 在两路都命中 → RRF 分最高
        assert_eq!(merged[0].id, "a");
        assert_eq!(merged[0].matched, "hybrid");
    }

    #[test]
    fn fake_embedding_is_deterministic_and_normalized() {
        let a = fake_embedding("hello world", 64);
        let b = fake_embedding("hello world", 64);
        assert_eq!(a, b, "确定性");
        let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "L2 归一");
    }
}
