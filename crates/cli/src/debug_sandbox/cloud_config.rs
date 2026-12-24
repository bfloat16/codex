use codex_config::CloudConfigBundleLoader;
use codex_utils_absolute_path::AbsolutePathBuf;
use toml::Value as TomlValue;

use super::DebugSandboxConfigOptions;

pub(super) async fn bootstrap_cloud_config_bundle(
    _cli_overrides: &[(String, TomlValue)],
    _options: &DebugSandboxConfigOptions,
    _resolve_codex_home: impl FnOnce() -> std::io::Result<AbsolutePathBuf>,
    _strict_config: bool,
) -> anyhow::Result<CloudConfigBundleLoader> {
    Ok(CloudConfigBundleLoader::default())
}
