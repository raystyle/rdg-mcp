//! OTLP 遥测（PoC-9）：OpenObserve rdg_telemetry org，logs + traces。
//!
//! env 驱动（grant-openobserve.yaml 的 usage 形）：
//! - `OTEL_EXPORTER_OTLP_ENDPOINT`（如 http://lan-linux:5080/api/rdg_telemetry）
//!   存在 → 组装 OTLP exporter（endpoint 自动拼 /v1/logs、/v1/traces）
//! - `OTEL_EXPORTER_OTLP_HEADERS`（Authorization=Basic …）随请求带上
//! - `OTEL_SERVICE_NAME` 缺省 rdg-mcp
//!
//! 接入点：`Hooks::init_logger` 覆写返回 Ok(true) 时本模块接管 subscriber
//! ——stdout 层复用 Loco `init_layer`/`init_env_filter`（行为不变），
//! 叠加 `OpenTelemetryTracingBridge`（既有 tracing::info!/warn! 零改动收割）。
//! traces 面由调用点 `telemetry::tool_span` 手包 span（MCP 工具名 = span 名）。

use std::sync::OnceLock;

use loco_rs::app::{AppContext, Hooks};
use opentelemetry::global;
use opentelemetry::KeyValue;
use opentelemetry_sdk::{
    logs::SdkLoggerProvider, trace::SdkTracerProvider, Resource,
};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer as _, Registry};

/// 关停时 flush 用（init 与 shutdown 两处取）。
static LOGGER_PROVIDER: OnceLock<SdkLoggerProvider> = OnceLock::new();
static TRACER_PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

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

    let stdout = loco_rs::logger::init_layer(std::io::stdout, format, true);
    let filter = loco_rs::logger::init_env_filter::<H>(override_filter.as_ref(), level);

    let registry = Registry::default().with(stdout).with(otel_logs).with(filter);
    registry.init();

    tracing::info!(
        service = service_name(),
        "otlp telemetry enabled (logs + traces)"
    );
    Ok(())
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
}
