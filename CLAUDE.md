# rdg-mcp

自托管文档资料库 MCP（下载 → rustfs S3 → 提取 → 混合检索 → 阅读），
应用形态 khoj、框架底座 Loco（Web/API/MCP 三面同进程），
Linux 常驻 Docker 部署，agent 远程接入，CPU-only。
完整定位与架构见 brain vault `rdg-mcp/prds/prd-rdg-mcp-positioning`。

## 文件与文档边界（治理裁定，先于此一切）

| 内容 | 归宿 | 判据 |
| --- | --- | --- |
| 研究结论 / PRD / 决策 / 追踪 / 计划 | **brain vault `rdg-mcp/`**（research/ prds/ decisions/ plans/ journal/） | 跨会话跨项目知识，须可被检索；本地不写第二份 |
| 代码（src/ crates/ migration/ 等） | 本地仓 git | 单仓工作态 |
| PoC | 本地 `poc/<编号>-<slug>/`（PLAN.md 随仓走，结论回写 vault journal） | 实验产物要可复现，结论要可检索 |
| README.md / CHANGELOG.md / CLAUDE.md | 本地仓 git（md 白名单三件） | 仓门面与协作合同 |
| Dockerfile* / docker-compose* / justfile | 本地仓 git | 部署与开发回路 |
| 其他一切 .md（笔记/草稿/调研） | **vault**，本地禁止 | md-guard deny 白名单制 |
| 密钥 / 模型文件 / 索引数据 | 本地但 gitignore | 大件与秘密不进版本 |

红线：vault 是知识单一真源；本地 md 只留白名单三件；PoC 结束后
散文档清出仓、结论入 vault。

## 命令面（本地）

```bash
# PoC-1（Loco × rmcp 桥接）
cd poc/poc1-loco-mcp
cargo loco start            # 起服务（/  /api/ping  /mcp）
cargo loco doctor           # 诊断
cargo test                  # 请求级测试

# PoC-22 web 前端（Vite 工程——改 UI 只跑这里，不碰 cargo）
cd web
npm install                 # 首次
npx vite build              # 产物进 crates/rdg-app/assets/web/（随 git 提交）
npx vite                    # 开发回路：热更新 + /api、/foliate 反代生产

# 治理门禁（harness-plugins 插件面，不自建）
harness-call lint           # 六面合规
harness-call graph health   # 结构图
harness-call trace          # 意图轨迹（按需）
```

## Must

- 新代码先过 `harness-call lint` 再提交；md 变更跑 `rumdl check`
- 需求/决策/研究进 vault（先查 `search_notes` 防重复立册）
- PoC 动手前 PLAN.md 写验收标准；结束结论回写 vault journal
- Docker 化开发回路改动要同步更新 compose 文件与文档

## Must not

- 本地写非白名单 .md（指路 vault）
- 自建 hooks / lint 脚本 / statusline——统一 harness-plugins 插件面
- 提交 .env / 模型 / 索引数据 / target
- 未经指示推远端

## 构建环境判例（lancedb 引入后）

- **PROTOC 必须显式设**：lance 家族 build.rs 要 protoc；
  本机 `PROTOC=D:/agent-runtime/winget/packages/Google.Protobuf_Microsoft.Winget.Source_8wekyb3d8bbwe/bin/protoc.exe`
  （Windows 侧构建前 export；容器侧 Debian 需 apt install protobuf-compiler）
- rust-toolchain 钉 1.94.1（loco MSRV）；lancedb 0.21.3 走 arrow 55 线
