# rdg-mcp

自托管文档资料库 MCP server：下载（直链 / 网页抓取）→ rustfs S3
存储 → 文本提取 → 向量 + 关键字混合检索（RRF）→ 检索与阅读。

一个 Linux 常驻进程（Docker 部署）挂三张面：

- **MCP**（`/mcp`，Streamable HTTP）——agent 远程接入
- **REST API**（`/api/*`）——脚本与集成（含 multipart 上传入库）
- **Web UI**（`/`，PoC 阶段为 Loco 默认页）——后续长书架 / 阅读

框架底座 [Loco](https://loco.rs)（Rust on Rails，Axum 0.8 内核）；
应用形态参照 [khoj](https://github.com/khoj-ai/khoj)；
检索血统 [know-mcp](https://github.com/raystyle/know-mcp)。
CPU-only 设计（无 GPU 依赖）。

## MCP 工具

| 工具 | 说明 |
| --- | --- |
| `get_status` | 应用状态（环境 / DB / 索引规模） |
| `echo` | 回声冒烟 |
| `ingest_text` | 文本直接入库（分块 + 双路索引） |
| `search_content` | 混合检索（mode auto/keyword/vector/hybrid + top_k） |
| `download_and_ingest` | 直链下载入库（后台 worker） |
| `ingest_status` | 入库进度 |

检索内核：SQLite FTS5（trigram，CJK 友好）+ 余弦向量 + RRF（k=60）
融合；`SearchIndex` trait 可换装 zvec / lancedb（规模超限再升）。

## 部署（Docker）

```bash
cp deploy/env.example deploy/env.prod   # 填 AWS_*/BINDING 等
docker compose -f deploy/docker-compose.yml up -d --build
curl http://<host>:8791/api/ping
```

生产镜像 multi-stage（builder + slim runtime），配置全走环境变量：

| 变量 | 说明 | 缺省 |
| --- | --- | --- |
| `BINDING` | 服务绑定地址 | `localhost` |
| `AWS_ENDPOINT_URL` | rustfs/S3 端点 | — |
| `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` | S3 凭据 | — |
| `MCP_ALLOWED_HOSTS` | MCP Host 白名单（逗号分隔；空 = 仅回环） | 回环 |

上传入库：`curl -F "file=@doc.md" http://<host>:8791/api/upload`。

## 开发

热加载回路（PoC-2）：`deploy/Dockerfile.dev` + `docker-compose.dev.yml`
——bind mount 源码 + cargo-watch 增量编译；本机改码 push 后
`git reset --hard origin/main` 即生效。

```bash
cargo build -p rdg-app        # 日常只编 app 链（default-members）
cargo test -p rdg-core        # 框架无关核心单测
```

workspace 三 crate：`rdg-types`（wire DTO 单源）/ `rdg-core`
（检索内核 + fetch/extract 管线，框架无关）/ `rdg-app`（Loco 壳）。

## 状态

生产可用（text/md/html 资料入库与检索面）。迭代中：CPU 真嵌入
（Qwen3/小模型）、PDF/Office/OCR 提取（reader 血统）、Web UI 书架。
定位与架构详见 brain vault `rdg-mcp/prds/prd-rdg-mcp-positioning`。

## License

Apache-2.0 OR MIT（双许可，待最终确认）。
