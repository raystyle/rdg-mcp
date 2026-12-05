# rdg-mcp PoC-3：workspace 三 crate 重组（rdg-core / rdg-types / rdg-app）

> 目标：把 poc1 单 crate 重组为编译经济学正确的 workspace
> （vault research-rust-workspace-compile-strategy 的裁定落地）——
> 同时为 PoC-4（检索内核物化：zvec/lancedb + 嵌入）铺好 crate 边界。
> 这是「正式开发前的最后一次结构搬迁」，之后 rdg-app 只长业务。

成功标准（验收）：

1. workspace 三 crate：rdg-core（业务核心：mcp 桥接/storage 探测
   逻辑收敛为 trait 面）/ rdg-types（DTO 单源）/ rdg-app
   （Loco 应用壳：controllers/models/workers/hooks 挂载）
2. `cargo build -p rdg-app` 只编 app 链（default-members 生效）
3. 热加载回路不回退：lan-linux 容器 git reset 后增量编译跑通，
   8790 三面（/api/ping /api/storage /mcp）行为不变
4. 单元测试分布合理：rdg-core 的纯逻辑测试随 core crate，
   Loco boot_test 留在 app crate
5. CLAUDE.md 命令面更新（-p rdg-app 形态）

## 结构（搬迁映射）

```text
poc/poc1-loco-mcp（原地重组，不挪目录——热加载回路地址不变）
├─ Cargo.toml            # [workspace] members = crates/*，根依赖表
├─ crates/
│  ├─ rdg-types/         # DTO：SearchArgs/EchoArgs 之类 wire 形态
│  │                      # （未来 entry/highlight 锚模型也住这）
│  ├─ rdg-core/          # 业务核：McpServer 桥接构造器、storage
│  │                      # roundtrip 逻辑（从 controllers 抽成
│  │                      # 可测函数）；不含 Loco 依赖——Loco 类型
│  │                      # 只在边界转译（AppContext 由 app 传入）
│  └─ rdg-app/           # Loco 壳：Hooks/after_routes 挂载（core
│                         # 提供构造器，app 喂 ctx）、controllers
│                         # 薄层、migration、config
└─ deploy/（不动）
```

## 关键裁定（本次执行即定）

- McpServer 移到 rdg-core？不——rmcp handler 持 AppContext
  （Loco 类型），先留 app；core 只收「不依赖框架的纯逻辑」。
  真正物化收益发生在 PoC-4（检索内核进 core，届时 core 已备好）
- rdg-types 极薄起步（只有 echo args），结构先立、内容随长

## 步骤

1. 根 Cargo.toml 转 workspace（members、workspace.dependencies
   统一版本表）
2. 建 crates/rdg-types、crates/rdg-core、crates/rdg-app，
   按映射搬文件（git mv 保历史）
3. app 的 hooks/mcp 挂载改用 core 构造器；controllers/storage
   的 roundtrip 逻辑抽到 core 函数
4. default-members = rdg-app 验证
5. 本地 build + 热加载回路全量回归（三面行为不变）
6. 提交推送；vault journal 短记
