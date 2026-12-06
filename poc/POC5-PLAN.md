# rdg-mcp PoC-5：下载/提取管线上 worker（下载 → S3 → 索引一条龙）

> 目标：打通「agent 说一句话 → 文档进库可检索」的核心产品回路——
> download_and_ingest 工具：直链下载（reqwest）→ 存 rustfs S3 →
> 文本提取（reader 家族起步：纯文本 + PDF/EPUB 先走 pdf-extract 或
> 简化路径）→ 分块 → 假嵌入 → 索引。BackgroundWorker 异步执行，
> MCP 工具查询进度。
> 生产目标路径：本 PoC 完成后 rdg-mcp 具备最小产品闭环。

成功标准（验收）：

1. rdg-core 新增 fetch 模块：直链下载（reqwest + 大小上限 + 超时）
2. rdg-core 新增 extract 模块：纯文本/HTML→文本 起步（去标签），
   PDF 后续（避免 pdf-extract 依赖先行，text/html 先通）
3. 分块：固定 200 行 or 字符预算切（简单起步，know-mcp 分块后续）
4. Loco BackgroundWorker：IngestWorker（下载→S3→提取→分块→索引）
5. MCP 工具：download_and_ingest(url)（入队）+ ingest_status（进度）
6. 端到端验收：给一个 txt/html 直链 → worker 完成 → search_content
   检索到内容

## 边界（本 PoC 明确不做）

- PDF/Office 提取（reader 家族依赖树大，下一轮接）
- 真嵌入（继续假嵌入，管线不变形）
- 去重/增量（fingerprint 后续）
