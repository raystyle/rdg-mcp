# Changelog

本项目所有显著变更记录于此文件（语义化版本意）。

## [Unreleased]

### Added

- PoC-1：Loco × rmcp 桥接——Web/API/MCP 三面同进程（after_routes
  nest StreamableHttpService）
- PoC-2：Docker 热加载开发回路（lan-linux 容器 cargo-watch 增量编译，
  rustfs S3 roundtrip，跨网 MCP 远程接入）
- PoC-3：workspace 三 crate 重组（rdg-core/rdg-types/rdg-app，
  default-members 编译裁剪）
- PoC-4：检索内核——FTS5 trigram + 暴力余弦 + RRF 混合（SearchIndex
  trait 可换引擎），MCP ingest_text/search_content 工具
- PoC-5：IngestWorker 一条龙（下载→S3→提取→分块→索引），
  MCP download_and_ingest/ingest_status
- PoC-6：POST /api/upload multipart 上传入库；生产镜像（multi-stage）
  与生产 compose
