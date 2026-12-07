//! rdg-core：框架无关的业务核心。不依赖 Loco/Axum——Loco 类型只在
//! app 壳边界转译。检索内核（FTS5+余弦+RRF）、直链下载、文本提取、
//! 分块管线已落位；PoC-6 真嵌入与 reader 家族在此物化。

pub mod collect;
pub mod cover;
pub mod extract;
pub mod fetch;
pub mod ocr;
pub mod search;
pub mod storage;
pub mod zlib;
