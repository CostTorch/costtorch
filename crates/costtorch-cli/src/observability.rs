//! Configure logs and optional OpenTelemetry export.
//!
//! The application always writes structured logs to standard error. It also
//! exports traces and metrics when `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
//!
//! `RUST_LOG` sets the log filter. The default filter is `info`.
//! The OTLP endpoint must be a base URL, such as `http://localhost:4318`.
//! CostTorch appends `/v1/traces` and `/v1/metrics` to this URL.

use anyhow::Result;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Guard that holds the OpenTelemetry tracer provider.
///
/// Dropping the guard flushes pending data and stops the exporters.
/// Keep this guard for the full application lifetime.
#[must_use = "The shutdown guard must be held for the application lifetime; dropping flushes and shuts down the tracer."]
pub struct ShutdownGuard {
    tracer_provider: Option<SdkTracerProvider>,
    meter_provider: Option<opentelemetry_sdk::metrics::SdkMeterProvider>,
}

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        if let Some(provider) = self.tracer_provider.take() {
            // Trigger a flush by shutting down the provider
            let _ = provider.shutdown();
        }
        if let Some(provider) = self.meter_provider.take() {
            let _ = provider.shutdown();
        }
    }
}

/// Initialize the observability stack.
///
/// Returns a [`ShutdownGuard`] that flushes on drop.
///
/// # Errors
///
/// Returns an error if the subscriber fails to install.
pub fn init(service_name: &str) -> Result<ShutdownGuard> {
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    // Enable OTLP only when the endpoint is present.
    let otlp_endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok();

    let guard = if let Some(endpoint) = otlp_endpoint {
        init_with_otlp(service_name, &endpoint, env_filter)?
    } else {
        init_stdout_only(env_filter)?
    };

    Ok(guard)
}

/// Set up formatted logging and OTLP trace and metric exporters.
fn init_with_otlp(
    service_name: &str,
    endpoint: &str,
    env_filter: EnvFilter,
) -> Result<ShutdownGuard> {
    let resource = opentelemetry_sdk::Resource::builder()
        .with_service_name(service_name.to_string())
        .build();

    // The OTLP HTTP transport uses reqwest without a built-in TLS provider.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    // Configure traces.
    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(format!("{endpoint}/v1/traces"))
        .build()?;

    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(resource.clone())
        .with_simple_exporter(span_exporter)
        .build();

    let tracer = tracer_provider.tracer(service_name.to_string());
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .with_filter(env_filter.clone());

    // Configure metrics.
    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_endpoint(format!("{endpoint}/v1/metrics"))
        .build()?;

    let meter_provider = opentelemetry_sdk::metrics::SdkMeterProvider::builder()
        .with_resource(resource)
        .with_periodic_exporter(metric_exporter)
        .build();

    let otel_metrics_layer = tracing_opentelemetry::MetricsLayer::new(meter_provider.clone());

    // Configure formatted logs.
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(true)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_filter(env_filter);

    // Install all subscriber layers.
    tracing_subscriber::registry()
        .with(otel_trace_layer)
        .with(otel_metrics_layer)
        .with(fmt_layer)
        .try_init()
        .map_err(|e| anyhow::anyhow!("Failed to install tracing subscriber: {e}"))?;

    tracing::info!(
        service = service_name,
        "Observability initialized (stderr + OTLP traces + OTLP metrics)"
    );

    Ok(ShutdownGuard {
        tracer_provider: Some(tracer_provider),
        meter_provider: Some(meter_provider),
    })
}

/// Set up formatted logging without OTLP export.
fn init_stdout_only(env_filter: EnvFilter) -> Result<ShutdownGuard> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env_filter)
        .with_target(true)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .try_init()
        .map_err(|e| anyhow::anyhow!("Failed to install tracing subscriber: {e}"))?;

    tracing::info!("Observability initialized (stderr only)");

    Ok(ShutdownGuard {
        tracer_provider: None,
        meter_provider: None,
    })
}
