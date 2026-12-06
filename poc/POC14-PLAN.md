# rdg-mcp PoC-14：长时操作统一转后台任务

> 用户裁定：「很多长时任务都应该改为带状态的后台任务」。
>
> 盘点 MCP 工具面的长时操作（同步阻塞 = 会话超时 + 无进度）：
>
> | 工具 | 现状 | 改造 |
> | --- | --- | --- |
> | `zlib_ingest` | 同步下载+入库（30s-分钟级） | **转后台**：zlib_jobs 复用 collect_jobs 泛化 |
> | `download_and_ingest` | 已后台（worker）无状态 | 状态化（jobs 行） |
> | `delete_document` | 同步（秒级但含 FTS 重建，大库涨） | 保留同步（PoC 判定 <10s 可接受） |
> | `collect_and_ingest` | 同步展开后逐个派 | **由 collect_start 取代**（已 PoC-13） |
>
> 架构：**collect_jobs 泛化为 jobs 表语义**（source 扩展 direct /
> zlib 值），CollectWorker 同名扩分支——一套状态面，三源+直链+zlib
> 全走任务式。

成功标准（验收）：

1. collect_jobs.source 增 `direct`（单 URL）/ `zlib`（id:hash）值
2. CollectWorker 扩分支：direct → IngestWorker；zlib → 下载 →
   ingest_bytes 直接调（下载是 worker 内合法长时——进度落库）
3. `download_and_ingest` 改：落 job 行 + 派 worker（返回 job_id）
4. `zlib_ingest` 改：同上（返回 job_id；下载进度/结果落行）
5. `collect_and_ingest` 删除（collect_start 全覆盖）
6. 端到端：zlib_ingest 返回 job_id → collect_status 追到 done →
   检索命中
7. 既有测试全绿

## 边界

- delete_document 保持同步（重建 FTS 秒级；大库涨再转）
- job 重试/取消不做（幂等重跑语义延续）
