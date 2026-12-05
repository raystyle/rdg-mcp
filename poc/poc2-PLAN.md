# rdg-mcp PoC-2：Docker 热加载开发回路

> 目标：把 PoC-1 验证的裸进程形态搬进 Docker 开发容器——
> 宿主改代码 → 容器内 cargo-watch 增量编译热重启 → 容器内测试，
> 顺带打通 rustfs S3 连通（grant 凭据注入）。
> 资源依据（rdg-mcp-infra 频道裁定）：lan-linux `/home/ray/build/rdg-mcp`
> 工作目录、8790-8799 端口段、rustfs `lan-linux2:9000` 桶 `rdg-mcp-data`。

成功标准（验收）：

1. 本地仓有 `deploy/Dockerfile.dev` + `deploy/docker-compose.dev.yml`（进 git）
2. lan-linux `~/build/rdg-mcp` 与本仓同步（git clone 或 rsync）
3. `docker compose up -d` 起容器：源码 bind mount、cargo-watch 热编译
4. 热加载验证：宿主（本机）改一行 Rust → 容器内自动重编译重启 →
   curl 新行为生效
5. 服务在 lan-linux 的 `0.0.0.0:8790` 可达（本机 curl 过网访问）
   `/api/ping` + `/mcp` initialize
6. rustfs 连通：容器内 env 注入 grant 凭据（compose environment），
   加一个 `/api/storage` 探测端点列出桶 rdg-mcp-data 可访问
   （或 MCP 工具 storage_check）
7. 留痕：vault journal PoC-2 战报 + ccoe 频道知会 fleet registry

坑预判（判例对照）：

- rustfs 端点容器内可达性：容器内 `lan-linux2:9000` 要看 DNS
  （compose 网络默认桥接可解主机名？tärskilös 用 Tailscale 名
  `lan-linux2.ts.d3fend.cn:9000` 兜底——探测确认）
- Cargo target 目录：bind mount Windows→linux 跨 FS 编译极慢——
  部署机是 Linux 原生 FS，target 落 named volume 防宿主 FS 拖慢
- Loco IPv6 绑定坑（PoC-1 判例）：容器内配 `ADDR=0.0.0.0` 显式
- grant env 注入：compose 读 `.env` 式还是 sops -d 生成
  `deploy/env.dev`（gitignored）——后者干净

## 步骤

1. 本地写 deploy/Dockerfile.dev（rust:1.88 + cargo-watch + sqlite dev）
2. 写 deploy/docker-compose.dev.yml（ports 8790:5150、volumes 源码+
   target named volume、environment 从 env.dev 读）
3. sops -d 生成 deploy/env.dev（gitignore）
4. lan-linux clone 仓到 ~/build/rdg-mcp；rsync deploy/env.dev 过去
   （或 sops 在远端解密）
5. compose up；验收 3-6
6. 归档 + 知会 ccoe
