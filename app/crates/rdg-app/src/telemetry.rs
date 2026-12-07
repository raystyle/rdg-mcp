//! OTLP 遥测（PoC-9）：OpenObserve rdg_telemetry org，logs + traces
//! + metrics（PoC-29）。
//!
//! env 驱动（grant-openobserve.yaml 的 usage 形）：
//! - `OTEL_EXPORTER_OTLP_ENDPOINT`（如 http://lan-linux:5080/api/rdg_telemetry）
//!   存在 → 组装 OTLP exporter（endpoint 自动拼 /v1/logs、/v1/traces、/v1/metrics）
//! - `OTEL_EXPORTER_OTLP_HEADERS`（Authorization=Basic …）随请求带上
//! - `OTEL_SERVICE_NAME` 缺省 rdg-mcp
//!
//! 接入点：`Hooks::init_logger` 覆写返回 Ok(true) 时本模块接管 subscriber
//! ——stdout 层复用 Loco `init_layer`/`init_env_filter`（行为不变），
//! 叠加 `OpenTelemetryTracingBridge`（既有 tracing::info!/warn! 零改动收割）。
//! traces 面由调用点 `telemetry::tool_span` 手包 span（MCP 工具名 = span 名）。
//! metrics 面：全局 counter/histogram（工具调用数 + 时延毫秒——
//! mcp.rs 的 ToolSpan start/drop 埋点，遥测未启用时 Noop meter 零开销）。

use std::sync::OnceLock;

use loco_rs::app::{AppContext, Hooks};
use opentelemetry::global;
use opentelemetry::KeyValue;
use opentelemetry_sdk::{
    logs::SdkLoggerProvider, metrics::SdkMeterProvider, trace::SdkTracerProvider,
    Resource,
};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer as _, Registry};

/// 关停时 flush 用（init 与 shutdown 两处取）。
static LOGGER_PROVIDER: OnceLock<SdkLoggerProvider> = OnceLock::new();
static TRACER_PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();
static METER_PROVIDER: OnceLock<SdkMeterProvider> = OnceLock::new();

/// 工具调用计数（mcp.tools.calls，attr tool = 工具名）。
static TOOL_CALLS: OnceLock<opentelemetry::metrics::Counter<u64>> = OnceLock::new();
/// 工具时延直方图（mcp.tools.duration_ms，毫秒）。
static TOOL_DURATION: OnceLock<opentelemetry::metrics::Histogram<f64>> =
    OnceLock::new();

fn service_name() -> String {
    std::env::var("OTEL_SERVICE_NAME").unwrap_or_else(|_| "rdg-mcp".to_string())
}

fn resource() -> Resource {
    let mut builder = Resource::builder().with_service_name(service_name());
    if let Ok(attrs) = std::env::var("OTEL_RESOURCE_ATTRIBUTES") {
        let kvs: Vec<KeyValue> = attrs
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| KeyValue::new(k.trim().to_string(), v.trim().to_string()))
            .collect();
        builder = builder.with_attributes(kvs);
    }
    builder.build()
}

/// 组装遥测 subscriber（init_logger 覆写内调用）。
///
/// stdout 层照抄 Loco `init_for_app` 的 enable/format 语义（json/compact/
/// pretty），过滤面复用 `init_env_filter`——RUST_LOG 优先、其次
/// override_filter、最后白名单；OTLP 层再压一层传输静音（hyper/reqwest
/// 的导出请求自身不回灌遥测，防自激励环）。
///
/// # Errors
/// exporter 组装失败（如 endpoint 非法）时返回 Err——init_logger 会把它
/// 传回 Loco 启动失败，宁可拒启不静默丢遥测。
pub fn init<H: Hooks>(ctx: &AppContext) -> loco_rs::Result<()> {
    use loco_rs::config::Logger as LoggerConfig;
    use opentelemetry_otlp::WithExportConfig as _;

    let LoggerConfig {
        enable: _,
        format,
        level,
        override_filter,
        ..
    } = &ctx.config.logger;

    let exporter = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .map_err(|e| loco_rs::Error::string(&format!("otlp log exporter: {e}")))?;

    let logger_provider = SdkLoggerProvider::builder()
        .with_resource(resource())
        .with_log_processor(
            opentelemetry_sdk::logs::log_processor_with_async_runtime::BatchLogProcessor::builder(
                exporter,
                opentelemetry_sdk::runtime::Tokio,
            )
            .build(),
        )
        .build();

    // 启动横幅：本条也会经桥层进 OpenObserve（self-observability）
    let _ = LOGGER_PROVIDER.set(logger_provider.clone());

    let otel_logs = opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(
        &logger_provider,
    )
    .with_filter(
        EnvFilter::new("info")
            .add_directive("hyper=off".parse().expect("valid directive"))
            .add_directive("reqwest=off".parse().expect("valid directive"))
            .add_directive("opentelemetry=off".parse().expect("valid directive"))
            .add_directive("opentelemetry_otlp=off".parse().expect("valid directive")),
    );

    // traces：span 由 tool_span 手包，经全局 tracer 导出
    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .map_err(|e| loco_rs::Error::string(&format!("otlp span exporter: {e}")))?;
    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(resource())
        .with_span_processor(
            opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor::builder(
                span_exporter,
                opentelemetry_sdk::runtime::Tokio,
            )
            .build(),
        )
        .build();
    global::set_tracer_provider(tracer_provider.clone());
    let _ = TRACER_PROVIDER.set(tracer_provider);

    // metrics（PoC-29）：PeriodicReader 60s 批量导出——工具调用频次/时延。
    // 判例（同 logs/traces 的 Batch processor）：reqwest async exporter
    // 须 rt 形 reader（默认 PeriodicReader 在自有 std 线程 block_on 驱动
    // async reqwest → tokio reactor panic「there is no reactor running」）。
    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .map_err(|e| loco_rs::Error::string(&format!("otlp metric exporter: {e}")))?;
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(resource())
        .with_reader(
            opentelemetry_sdk::metrics::periodic_reader_with_async_runtime::PeriodicReader::builder(
                metric_exporter,
                opentelemetry_sdk::runtime::Tokio,
            )
            .with_interval(std::time::Duration::from_secs(60))
            .build(),
        )
        .build();
    global::set_meter_provider(meter_provider.clone());
    let _ = METER_PROVIDER.set(meter_provider);
    let meter = global::meter("rdg-mcp/mcp");
    let _ = TOOL_CALLS.set(meter.u64_counter("mcp.tools.calls").build());
    let _ = TOOL_DURATION.set(
        meter
            .f64_histogram("mcp.tools.duration_ms")
            .with_unit("ms")
            .build(),
    );

    let stdout = loco_rs::logger::init_layer(std::io::stdout, format, true);
    let filter = loco_rs::logger::init_env_filter::<H>(override_filter.as_ref(), level);

    let registry = Registry::default().with(stdout).with(otel_logs).with(filter);
    registry.init();

    // 自管导出泵（PoC-29 判例）：OTel rt 形 PeriodicReader /
    // BatchSpanProcessor 的内部 task 在 Loco boot 形态下静默不 fire
    // （裸 tokio::main 探针全通、生产零包——logs 的事件驱动批除外）。
    // 自管 loop 每 60s force_flush 两 provider 兜底导出。
    let tracer_pump = TRACER_PROVIDER.get().cloned();
    let meter_pump = METER_PROVIDER.get().cloned();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        tick.tick().await; // interval 首跳立即——跳过对齐周期
        loop {
            tick.tick().await;
            if let Some(t) = &tracer_pump {
                let _ = t.force_flush();
            }
            if let Some(m) = &meter_pump {
                let _ = m.force_flush();
            }
        }
    });

    tracing::info!(
        service = service_name(),
        "otlp telemetry enabled (logs + traces + metrics)"
    );
    Ok(())
}

/// 埋点面（mcp.rs ToolSpan 用）：调用计数 +1。
pub fn metrics_tool_call(tool: &'static str) {
    if let Some(c) = TOOL_CALLS.get() {
        c.add(1, &[KeyValue::new("tool", tool)]);
    }
}

/// 埋点面：工具时延（毫秒）。
pub fn metrics_tool_duration(tool: &'static str, ms: f64) {
    if let Some(h) = TOOL_DURATION.get() {
        h.record(ms, &[KeyValue::new("tool", tool)]);
    }
}

/// 进程退出前 flush（Hooks::on_shutdown 调用）。
/// 5s 超时——批量导出通常亚秒完成，卡死不拖停机。
pub fn shutdown() {
    use std::time::Duration;
    if let Some(p) = LOGGER_PROVIDER.get() {
        let _ = p.shutdown_with_timeout(Duration::from_secs(5));
    }
    if let Some(p) = TRACER_PROVIDER.get() {
        let _ = p.shutdown_with_timeout(Duration::from_secs(5));
    }
    if let Some(p) = METER_PROVIDER.get() {
        let _ = p.shutdown_with_timeout(Duration::from_secs(5));
    }
}
