# rdg-mcp PoC-4：检索内核物化（zvec 本地路线起步）

> 目标：rdg-core 落地第一个真检索面——内存/磁盘向量+FTS 混合检索的最小
> 可用内核（SQLite/自研轻量起步优先于 zvec/lancedb 大件：先让
> search_content MCP 工具端到端跑通，引擎可换层）。
> CPU-only + 生产目标：本 PoC 同时实测 CPU 嵌入吞吐定基线。
>
> 裁定：PoC-4 先不引入 zvec（预编译 C 库 + DLL 随行的部署税）也不引入
> lancedb（beta + 重依赖树）——用 SQLite FTS5 + 暴力余弦向量起步
> （万级 chunk 规模 CPU 毫秒级，micro 资料库够用），引擎面走 trait，
> 规模超限再升 zvec/lancedb（研究笔记已备二审裁定）。

成功标准（验收）：

1. rdg-core 新增 search 模块：SearchIndex trait（add/search_keyword/
   search_vector/search_hybrid）+ SQLite 实现（FTS5 关键字 + 内存暴力
   余弦向量 + RRF 融合）
2. rdg-app MCP 面新增 search_content 工具（query/mode/top_k）+
   ingest_text 工具（喂文本进索引）——端到端：MCP 调用可见检索结果
3. 嵌入面：Embedder trait + 哈希假嵌入（测试）+ CPU 真嵌入留桩
   （llama-cpp-2 Qwen3 进 PoC-5，本 PoC 用假嵌入跑通管线）
4. CPU 嵌入吞吐基线实测记录（知道-mcp 血统模型在本机的数字）
5. 单测：假嵌入 + 中文 FTS 命中 + RRF 融合次序

## 步骤

1. rdg-core：search 模块（trait + SQLite FTS5 实现 + 暴力余弦 + RRF）
2. rdg-types：SearchHit/IngestArgs/SearchArgs DTO
3. rdg-app：AppContext shared_store 挂 SearchIndex（after_context）
4. rdg-app mcp.rs：ingest_text + search_content 两工具
5. 测试 + 容器热加载回归 + 基线记录
