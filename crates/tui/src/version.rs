/// The current release version for this fork as embedded at compile time.
pub const APP_VERSION: &str = codex_build_info::APP_VERSION;

/// The upstream Codex compatibility version tracked via `[workspace.package].version`.
pub const CODEX_CLI_VERSION: &str = env!("CARGO_PKG_VERSION");
