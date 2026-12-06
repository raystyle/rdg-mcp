# rdg-mcp PoC-13：采集器拆解为后台带状态任务

> 用户裁定：arxiv / llms.txt / GitHub 应拆成**专门采集器**，是
> **后台带状态任务式**——不是 collect_and_ingest 的一次性展开。
>
> 三源各有形态：
>
> - **arxiv 批量抓取**：多 id 列表一次提交（`2512.08296,2401.12345`
>   或查询面），任务逐篇下载入库
> - **llms.txt 按内容抓取链接**：清单本身是内容——抓清单页面，
>   清单里的链接按 sitemap 逐个入库（站点镜像语义）
> - **GitHub 指定仓库全 markdown**：给 repo 地址，抓该仓全部
>   markdown（README + docs 树）
>
> 架构（Loco BackgroundWorker + SQLite 状态表）：
>
> ```text
> MCP collect_start(source, 参数) → collect_jobs 表落任务(PENDING)
>   → CollectWorker 领取(RUNNING) → 展开直链 → 逐 URL 派
>   IngestWorker → 计数回写(DONE/FAILED, progress 字段)
> MCP collect_status(job_id) → 读表（进度/总数/失败清单）
> ```
>
> 单 job 内重跑安全：s3_key 去重兜底；job 状态可查可追。

成功标准（验收）：

1. collect_jobs 迁移 + model（id/source/seed/status/progress/
   total/error/时间戳）
2. CollectWorker（BackgroundWorker）：三源专门分支（arxiv 批量 /
   llms.txt / github），逐 URL 派 IngestWorker，进度实时回写
3. MCP collect_start / collect_status 工具
4. 端到端：arxiv 批量 2 篇 → job DONE、2 书入库可检索；
   llms.txt job → N 链接入库；github job → 全 markdown 入库
5. 既有测试全绿

## 边界

- arxiv 查询面（分类/关键词检索）不做——id 批量即可（检索可后补）
- job 取消/重试不做（状态可查，重来靠再 start——幂等）
- llms.txt 全量截断 200 链接（PoC 上限延续）
