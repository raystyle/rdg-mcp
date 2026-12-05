# rdg-mcp

自托管文档资料库 MCP server：下载（直链 / arxiv / 网页镜像）→
rustfs S3 存储 → 文本层提取（PDF / Office 家族 / OCR）→
向量 + 关键字混合检索 → 带行号阅读与划线。

一个 Linux 常驻进程（Docker 部署）挂三张面：

- **MCP**（`/mcp`，Streamable HTTP + Bearer）——agent 远程接入
- **REST API**（`/api/v1/*`）——脚本与集成
- **Web UI**（`/`）——书架 / 阅读 / 统计

框架底座 [Loco](https://loco.rs)（Rust on Rails，Axum 0.8 内核）；
应用形态参照 [khoj](https://github.com/khoj-ai/khoj)。
CPU-only 设计（无 GPU 依赖）。

## 状态

预研阶段。定位与架构：brain vault `rdg-mcp/prds/prd-rdg-mcp-positioning`。

| 目录 | 内容 |
| --- | --- |
| `poc/poc1-loco-mcp/` | PoC-1：Loco Router 挂 rmcp Streamable HTTP（PRD v3 最高风险点验证） |
| `poc/POC1-PLAN.md` | PoC-1 计划与验收标准 |

## License

待定（Apache-2.0 或 MIT）。
