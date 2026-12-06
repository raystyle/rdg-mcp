//! rdg-core：框架无关的业务核心。不依赖 Loco/Axum——Loco 类型只在
//! app 壳边界转译。PoC-4 检索内核（SQLite FTS5 + 暴力余弦 + RRF）
//! 已落位本 crate；PoC-5 嵌入引擎物化亦在此。

pub mod search;
pub mod storage;
