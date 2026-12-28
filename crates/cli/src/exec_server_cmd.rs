use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use codex_arg0::Arg0DispatchPaths;
use codex_exec_server::DEFAULT_LISTEN_URL;
use codex_exec_server::ExecServerRuntimePaths;
use codex_exec_server::ExecServerTelemetry;
use codex_exec_server::RequestDispatchMode;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Start a Codex exec-server process for remote process and filesystem execution.
#[derive(Debug, Parser)]
pub(crate) struct ExecServerCli {
    /// Transport address to listen on (`ws://IP:PORT`, `stdio`, or `stdio://`).
    #[arg(long = "listen", value_name = "URL", default_value = DEFAULT_LISTEN_URL)]
    pub listen: String,

    /// Optional working directory to switch into before advertising environment metadata.
    #[arg(long = "cwd", value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Maximum number of concurrent JSON-RPC requests per connection (`1` runs inline).
    #[arg(long = "concurrent-requests", value_name = "COUNT")]
    pub concurrent_requests: Option<RequestDispatchMode>,
}

pub(crate) async fn run_exec_server(
    cli: ExecServerCli,
    arg0_paths: Arg0DispatchPaths,
) -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .try_init();

    if let Some(cwd) = cli.cwd {
        std::env::set_current_dir(&cwd).with_context(|| {
            format!(
                "failed to change exec-server working directory to `{}`",
                cwd.display()
            )
        })?;
    }

    let codex_self_exe = match arg0_paths.codex_self_exe {
        Some(path) => path,
        None => std::env::current_exe().context("failed to resolve current codex executable")?,
    };
    let runtime_paths =
        ExecServerRuntimePaths::new(codex_self_exe, arg0_paths.codex_linux_sandbox_exe)
            .context("failed to resolve exec-server runtime paths")?;

    codex_exec_server::run_main_with_telemetry(
        &cli.listen,
        runtime_paths,
        ExecServerTelemetry::default(),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
        cli.concurrent_requests
            .unwrap_or(RequestDispatchMode::Inline),
    )
    .await
    .map_err(|err| anyhow::anyhow!("{err}"))
}

#[cfg(test)]
#[path = "exec_server_cmd_tests.rs"]
mod tests;
