use clap::Parser;
use codex_app_server::AppServerRuntimeOptions;
use codex_app_server::AppServerTransport;
use codex_app_server::AppServerWebsocketAuthArgs;
use codex_app_server::run_main_with_transport_options;
use codex_arg0::Arg0DispatchPaths;
use codex_config::LoaderOverrides;
use codex_protocol::protocol::SessionSource;
use codex_utils_cli::CliConfigOverrides;

/// Start the Codex app-server (JSON-RPC over stdio, unix socket, or WebSocket).
#[derive(Debug, Parser)]
pub(crate) struct AppServerCli {
    /// Transport endpoint URL. Supported values: `stdio://` (default),
    /// `unix://`, `unix://PATH`, `ws://IP:PORT`, `off`.
    #[arg(
        long = "listen",
        value_name = "URL",
        default_value = AppServerTransport::DEFAULT_LISTEN_URL
    )]
    pub listen: AppServerTransport,

    /// Session source used to derive product restrictions and metadata.
    #[arg(
        long = "session-source",
        value_name = "SOURCE",
        default_value = "vscode",
        value_parser = SessionSource::from_startup_arg
    )]
    pub session_source: SessionSource,

    #[command(flatten)]
    pub auth: AppServerWebsocketAuthArgs,

    /// Error out when config.toml contains fields that are not recognized by this version of Codex.
    #[arg(long = "strict-config", default_value_t = false)]
    pub strict_config: bool,
}

pub(crate) async fn run_app_server(
    cli: AppServerCli,
    arg0_paths: Arg0DispatchPaths,
    config_overrides: CliConfigOverrides,
    loader_overrides: LoaderOverrides,
    root_strict_config: bool,
) -> anyhow::Result<()> {
    let AppServerCli {
        listen,
        session_source,
        auth,
        strict_config,
    } = cli;
    let auth = auth.try_into_settings()?;

    run_main_with_transport_options(
        arg0_paths,
        config_overrides,
        loader_overrides,
        strict_config || root_strict_config,
        /*default_analytics_enabled*/ false,
        listen,
        session_source,
        auth,
        AppServerRuntimeOptions::default(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "app_server_cmd_tests.rs"]
mod tests;
