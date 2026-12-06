//! 嵌入面（PoC-10）：`RDG_EMBEDDER` 环境变量选档。
//!
//! - `fake`（缺省）：哈希确定性向量，零依赖路径（CI 无模型不炸）
//! - `e5`：fastembed multilingual-e5-small（384 维 ONNX CPU，
//!   多语 CJK）——懒加载单例（模型加载秒级 + 首用 HF 下载，
//!   同 OCR 引擎判例）；E5 是 instruction-aware 模型，
//!   query 侧加 `query: ` 前缀、passage 侧加 `passage: `
//!   （intfloat 官方 README 判例，漏前缀召回率掉一截）
//!
//! 判例：fastembed 默认缓存 `.fastembed_cache` 是 **CWD 相对路径**
//! ——多进程不同 CWD 会各自重复下载（单模型 repo 全量 ~470MB）。
//! 部署必须显设 `FASTEMBED_CACHE_DIR` 钉到持久位（容器 volume）。
//!
//! DIM 是 schema 级决定：fake=64，e5=384——换档即换索引
//! （不迁移，语料在 S3 可重灌）。

use std::sync::OnceLock;

use crate::search::fake_embedding;

/// 当前档位（进程级 env 定档，不做热切换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Embedder {
    Fake,
    E5,
}

impl Embedder {
    /// 从 `RDG_EMBEDDER` 读档；非法值回落 fake（如实告警不炸启动）。
    pub fn from_env() -> Self {
        match std::env::var("RDG_EMBEDDER")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "e5" => Embedder::E5,
            _ => Embedder::Fake,
        }
    }

    /// 该档向量维度（schema 决定）。
    pub fn dim(&self) -> usize {
        match self {
            Embedder::Fake => 64,
            Embedder::E5 => 384,
        }
    }

    /// 文档侧嵌入（入库分块用）。
    pub fn embed_passage(&self, text: &str) -> Vec<f32> {
        match self {
            Embedder::Fake => fake_embedding(text, self.dim()),
            Embedder::E5 => embed_e5(&format!("passage: {text}")),
        }
    }

    /// 批量文档侧嵌入（入库管线主路径——单次 ONNX session 摊销，
    /// 比逐条快一个量级；e5 档引擎缺席/单条失败降级零向量，
    /// fake 档逐条）。长度不齐按输入顺序返回。
    pub fn embed_passages(&self, texts: &[String]) -> Vec<Vec<f32>> {
        match self {
            Embedder::Fake => texts
                .iter()
                .map(|t| fake_embedding(t, self.dim()))
                .collect(),
            Embedder::E5 => {
                if texts.is_empty() {
                    return Vec::new();
                }
                let Some(engine) = e5_engine() else {
                    return vec![vec![0.0; 384]; texts.len()];
                };
                let Ok(mut guard) = engine.lock() else {
                    return vec![vec![0.0; 384]; texts.len()];
                };
                let input: Vec<String> =
                    texts.iter().map(|t| format!("passage: {t}")).collect();
                match guard.embed(input, None) {
                    Ok(out) if out.len() == texts.len() => {
                        let mut vs = out;
                        for v in vs.iter_mut() {
                            normalize(v);
                        }
                        vs
                    }
                    _ => vec![vec![0.0; 384]; texts.len()],
                }
            }
        }
    }

    /// 查询侧嵌入（检索用）。
    pub fn embed_query(&self, text: &str) -> Vec<f32> {
        match self {
            Embedder::Fake => fake_embedding(text, self.dim()),
            Embedder::E5 => embed_e5(&format!("query: {text}")),
        }
    }
}

/// fastembed 引擎进程级单例（模型加载 + 首用 HF 下载秒级，
/// 懒加载一次复用；加载失败锁 None——vector 路降级零向量，
/// 调用方如实继续不硬失败）。Mutex：`TextEmbedding::embed`
/// 要 `&mut self`（内部批缓冲），单例并发面同 OCR 引擎判例。
static E5: OnceLock<Option<std::sync::Mutex<fastembed::TextEmbedding>>> = OnceLock::new();

fn e5_engine() -> Option<&'static std::sync::Mutex<fastembed::TextEmbedding>> {
    E5.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        fastembed::TextEmbedding::try_new(
            fastembed::TextInitOptions::new(fastembed::EmbeddingModel::MultilingualE5Small)
                .with_show_download_progress(true)
                .with_intra_threads(threads),
        )
        .map_err(|e| tracing::warn!(%e, "fastembed e5 init failed; vector path degraded"))
        .ok()
        .map(|m| std::sync::Mutex::new(m))
    })
    .as_ref()
}

fn embed_e5(text: &str) -> Vec<f32> {
    let Some(engine) = e5_engine() else {
        return vec![0.0; 384];
    };
    let Ok(mut guard) = engine.lock() else {
        return vec![0.0; 384];
    };
    match guard.embed(vec![text], None) {
        Ok(mut out) if !out.is_empty() => {
            let mut v = out.remove(0);
            normalize(&mut v);
            v
        }
        _ => vec![0.0; 384],
    }
}

fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_falls_back_to_fake() {
        // 未设 / 非法值 → fake（CI 路径零模型）
        let saved = std::env::var("RDG_EMBEDDER");
        std::env::remove_var("RDG_EMBEDDER");
        assert_eq!(Embedder::from_env(), Embedder::Fake);
        match saved {
            Ok(v) => std::env::set_var("RDG_EMBEDDER", v),
            Err(_) => {}
        }
    }

    #[test]
    fn fake_dims_and_roundtrip() {
        let e = Embedder::Fake;
        assert_eq!(e.dim(), 64);
        let a = e.embed_query("hello world");
        let b = e.embed_query("hello world");
        assert_eq!(a, b);
        let c = e.embed_passage("hello world");
        assert_eq!(a.len(), c.len());
    }

    /// E5 门控真测：模型在缓存才跑（CI 无模型跳过）。
    #[test]
    fn e5_embeds_semantically() {
        if Embedder::from_env() != Embedder::E5 {
            return; // 未选 e5 档即跳过（不触发下载）
        }
        let v = Embedder::E5.embed_query("缓冲区溢出");
        assert_eq!(v.len(), 384);
        assert!(v.iter().any(|x| *x != 0.0), "e5 应出非零向量");
        // 语义近邻：中英同义应比无关词更近
        let near = Embedder::E5.embed_passage("buffer overflow exploit");
        let far = Embedder::E5.embed_passage("chocolate cake recipe");
        let s_near = crate::search::cosine(&v, &near);
        let s_far = crate::search::cosine(&v, &far);
        assert!(
            s_near > s_far,
            "语义近邻应更近: near={s_near} far={s_far}"
        );
    }
}
