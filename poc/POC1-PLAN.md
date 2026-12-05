# rdg-mcp PoC-1：Loco Router 挂 rmcp Streamable HTTP MCP

> 目标：验证 PRD v3 最高风险点——Loco 应用进程内同时挂
> Web 路由（HTML）、REST API、MCP Streamable HTTP（/mcp）三张面，
> 且 MCP 工具能拿到 Loco AppContext（DI 状态桥接）。

成功标准（验收）：

1. `cargo loco start` 一个进程起服务
2. curl / 返回 Web 页（哪怕 Hello）
3. curl /api/ping 返回 JSON
4. MCP 客户端（npx @modelcontextprotocol/inspector 或 curl 手搓
   initialize/tools/list/tools/call）连 <http://127.0.0.1:5150/mcp>
   成功完成握手并列出工具
5. tools/call 调用一个真实读 AppContext 的工具（如 ping_db：
   返回 db 连接状态 + 应用名）——证明 state 桥接成立
6. Loco 中间件（如 catch_panic / request ID）对 /mcp 生效不打崩

注意（CLAUDE.md 判例）：**先建 workspace 并 npm install 式落依赖
再写第一个 .rs**——本 PoC 是 Rust 不涉 typescript LSP，但同理：
`loco new` 生成骨架后先 `cargo build` 落 Cargo.lock 再改代码。

## 步骤

1. `cargo install loco`（loco CLI）
2. `loco new` 起骨架：选 API（无 SSR）模板 + SQLite（轻）+
   async worker；生成到 D:\repos\rdg-mcp\poc-loco-mcp
3. 依赖追加：rmcp（server + transport-streamable-http-server +
   macros 特性，版本随 servo-fetch 用的 3.x 线）
4. routes() 里加普通 controller（/ 返回 Tera 页，/api/ping JSON）
5. **桥接层**：写一个 `controllers/mcp.rs`，在 Hooks::routes 之后
   的 to_router 阶段（或 Initializer）把
   `StreamableHttpService::new(make_service, LocalSessionManager,
   Config)` nest_service 到 "/mcp"；make_service 闭包从闭包外
   clone Arc<AppContext> 传进 MCP server handler
   —— 这是本 PoC 的核心实验体
6. MCP handler：rmcp 宏风格 2 个工具（get_status 读 AppContext；
   echo 回声），schemars doc comment 进 schema
7. 测试：boot_test 请求级测 REST 面；MCP 面用 inspector/curl 手验
8. 观察项（坑）：AppState 泛型冲突（AXRouter<AppContext> 与
   rmcp 内部 state）、middleware LIFO 对 /mcp 的影响、
   LocalSessionManager 的会话语义与 Loco 单进程并存

## 产出

- poc-loco-mcp/ 可运行仓
- vault 归档：research/…→ experiments/poc1 结果笔记（成功形态/
  坑清单/桥接代码要点），供 plan-v0 直接引用
