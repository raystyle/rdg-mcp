# rdg-mcp PoC-7：lancedb 检索引擎（S3 解耦形态）

> 用户裁定（2026-12-06）：「万级规模不够啊」「尽快上 lancedb 用 s3 解耦」
> +「s3 有目录服务」研究结论（vault research-data-catalog-selection）。
> 二审触发条件成立：索引与文档同数据面。
>
> 目标：rdg-core 检索内核从 SQLite 起步路线升 **lancedb**——
> collection 开在 rustfs S3（s3:// 路径），本地零索引态，
> 容器重启/迁移即连即查；元数据主库维持 SeaORM（OLTP 归 SQL，
> 检索归 lancedb，两层 s3_key 关联）。

成功标准（验收）：

1. rdg-core 换 LanceIndex：实现 SearchIndex trait
   （lancedb 向量 + FTS + execute_hybrid/RRF）
2. **索引开在 rustfs S3**：s3://rdg-mcp-data/index（object_store
   storage_options 注 endpoint/AK/SK 连 rustfs）——重启不丢
3. 万级以上规模：HNSW 索引（≥10k chunks 自动建），非 O(n) 暴力
4. MCP ingest/upload/search 全链路回归（行为不变，引擎换了）
5. 压测：E:/ebook 语料批量入库（59 PDF，几千 chunks）+ 检索延迟
6. 判例归档：lancedb S3 模式实测（查询延迟/写入/compact 行为）

## 边界

- 嵌入仍假嵌入（管线不变）；真嵌入下一轮
- lancedb beta 版本风险记档
- SQLite 起步路线封存不删（判例留 vault）
