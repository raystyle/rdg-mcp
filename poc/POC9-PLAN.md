# rdg-mcp PoC-9：OpenObserve 遥测接入（OTLP logs + traces）

> 需求：用户问「openobserve遥测呢」——接入。资源已由 herdr-ccoe grant 流交付
> （grant-openobserve.yaml，org rdg_telemetry，SOPS+age，roundtrip 探针 200 + 查询命中已验）。
>
> 方案：opentelemetry 0.33 线（http-proto + reqwest-client，无 tonic/grpc），
> Loco `Hooks::init_logger` 覆写组装双层 subscriber——stdout 层（Loco
> `init_layer`/`init_env_filter` 复用，行为不变）+ `OpenTelemetryTracingBridge`
> 层（tracing 事件 → OTLP logs）。traces 面：MCP 工具调用各包一个 span
> （tool 名 = span 名，含错误状态）。exporter 全 env 驱动
> （OTEL_EXPORTER_OTLP_ENDPOINT 自动拼 /v1/logs、/v1/traces）。

成功标准（验收）：

1. `RDG_TELEMETRY`（= OTEL_EXPORTER_OTLP_ENDPOINT）设置时：启动日志同时
   出 stdout 与 OpenObserve `rdg_telemetry` org（logs 流可见 service_name=rdg-mcp）
2. MCP `search_content` 调用在 OpenObserve traces 面可见
   （span 名 = 工具名，status 正确：成功 UNSET/失败 ERROR）
3. 未设 endpoint：零遥测开销启动（subscriber 退化为纯 stdout，行为与现状一致）
4. 生产容器（8791）重建部署后：`SELECT ... FROM "default"`（rdg_telemetry org）
   查到本服务真日志与真 span；`GET /api/rdg_telemetry/_search?type=traces` 查到工具 span
5. `cargo test` 全绿（既有测试不回退）

## 边界

- 不进 metrics（第一轮 logs+traces 够画像；挂账）
- 不动既有 tracing::info!/warn! 调用点——桥层自动收割
- token 只进 compose env_file（gitignored），不进代码不进 git
- reqwest 0.13（otel 线）与 rdg-core 的 reqwest 0.12（lance 线）共存
  ——不同 major 各自编译，磁盘代价接受

## 判例预置（先例研究已证）

- OTLP _timestamp 过期（>5h）→ HTTP 200 + partialSuccess 空弃（OO 判例；
  exporter 实时时钟无碍）
- SearchSQL 窗单位 µs；traces 检索走 REST `?type=traces`
- Loco 1.4.0 导出 `logger::init_env_filter`/`logger::init_layer`（组合件，
  覆写 init_logger 不必手搓过滤白名单）
- tracing-opentelemetry 0.34 不需要——只要 logs 桥 + 手包 span，
  appender-tracing 0.33.1 直接够
