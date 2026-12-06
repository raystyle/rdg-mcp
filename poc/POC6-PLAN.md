# rdg-mcp PoC-6：生产化收口（release 镜像 + 认证 + 上传接口 + MCP 白名单）

> 目标：从 PoC 到可生产——发布镜像（multi-stage slim）、Bearer 认证、
> **本地文件上传入库接口**（用户补充需求）、MCP_ALLOWED_HOSTS 生产值、
> README 部署文档、CHANGELOG 立卷。
> 这是「继续直到可以生产」的收口 PoC。

成功标准（验收）：

1. deploy/Dockerfile：multi-stage（builder + runtime slim，非 dev 形），
   静态编译产物，镜像 < 200MB
2. 部署 compose（生产形）：不挂源码、named volume 持久、env 注入
   生产值（BINDING/MCP_ALLOWED_HOSTS/AWS_*）、restart unless-stopped
3. Bearer 认证：API_KEY env 非空时 /api/* 与 /mcp 都要求
   Authorization: Bearer（middleware 面）
4. **上传接口**（用户裁定补充）：
   - REST：POST /api/upload（multipart 文件）→ S3 留档 → 提取 →
     分块 → 索引（与 IngestWorker 共用管线，同步或小文件同步/
     大文件入队）
   - MCP 工具 upload_and_ingest 同面（multipart 经 MCP 不友好，
     MCP 侧走 base64 小文件或指路 REST）
5. allowed_hosts 生产白名单生效（lan-linux.ts.d3fend.cn）
6. README.md 重写为生产门面（定位/三面/部署/工具清单）；
   CHANGELOG.md 立卷
7. lan-linux 双容器并存验证：dev（8790）+ prod（8791），
   生产容器走完端到端（upload/ingest → search）

## 边界

- 真嵌入（CPU Qwen3/gte-small）与 PDF/Office 提取仍是后续迭代
  （检索内核 trait 面已就绪）；本 PoC 只收「已验证能力的生产化」

