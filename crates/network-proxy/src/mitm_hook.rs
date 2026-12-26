use crate::config::NetworkProxyConfig;
use crate::policy::normalize_host;
use anyhow::Context as _;
use anyhow::Result;
use anyhow::anyhow;
use codex_utils_absolute_path::AbsolutePathBuf;
use globset::GlobBuilder;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

const PATTERN_PREFIX: &str = "pattern:";
const LITERAL_PREFIX: &str = "literal:";

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct MitmHookConfig {
    pub host: String,
    #[serde(rename = "match", default)]
    pub matcher: MitmHookMatchConfig,
    #[serde(default)]
    pub actions: MitmHookActionsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct MitmHookMatchConfig {
    pub methods: Vec<String>,
    pub path_prefixes: Vec<String>,
    pub query: BTreeMap<String, Vec<String>>,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: Option<MitmHookBodyConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct MitmHookActionsConfig {
    pub strip_request_headers: Vec<String>,
    pub inject_request_headers: Vec<InjectedHeaderConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct InjectedHeaderConfig {
    pub name: String,
    pub secret_env_var: Option<String>,
    pub secret_file: Option<String>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct MitmHookBodyConfig(pub serde_json::Value);

pub(crate) fn validate_mitm_hook_config(config: &NetworkProxyConfig) -> Result<()> {
    let hooks = &config.mitm_hooks;
    if hooks.is_empty() {
        return Ok(());
    }

    if !config.mitm {
        return Err(anyhow!("network.mitm_hooks requires network.mitm = true"));
    }

    for (hook_index, hook) in hooks.iter().enumerate() {
        let host = normalize_hook_host(&hook.host)
            .with_context(|| format!("invalid network.mitm_hooks[{hook_index}].host"))?;

        if hook.matcher.methods.is_empty() {
            return Err(anyhow!(
                "network.mitm_hooks[{hook_index}].match.methods must not be empty"
            ));
        }
        for method in &hook.matcher.methods {
            if method.trim().is_empty() {
                return Err(anyhow!(
                    "invalid network.mitm_hooks[{hook_index}].match.methods: methods must not contain empty entries"
                ));
            }
        }

        if hook.matcher.path_prefixes.is_empty() {
            return Err(anyhow!(
                "network.mitm_hooks[{hook_index}].match.path_prefixes must not be empty"
            ));
        }
        for prefix in &hook.matcher.path_prefixes {
            validate_matcher_pattern(prefix, /*allow_empty_literal*/ false, true).with_context(
                || format!("invalid network.mitm_hooks[{hook_index}].match.path_prefixes"),
            )?;
        }

        if hook.matcher.body.is_some() {
            return Err(anyhow!(
                "network.mitm_hooks[{hook_index}].match.body is reserved for a future release and is not yet supported"
            ));
        }

        for (name, values) in &hook.matcher.query {
            if name.is_empty() {
                return Err(anyhow!(
                    "invalid network.mitm_hooks[{hook_index}].match.query: query keys must not be empty"
                ));
            }
            if values.is_empty() {
                return Err(anyhow!(
                    "invalid network.mitm_hooks[{hook_index}].match.query: query key {name:?} must list at least one allowed value"
                ));
            }
            for value in values {
                validate_matcher_pattern(value, /*allow_empty_literal*/ true, false).with_context(
                    || format!("invalid network.mitm_hooks[{hook_index}].match.query"),
                )?;
            }
        }

        for (name, values) in &hook.matcher.headers {
            validate_header_name(name).with_context(|| {
                format!("invalid network.mitm_hooks[{hook_index}].match.headers")
            })?;
            for value in values {
                validate_matcher_pattern(value, /*allow_empty_literal*/ true, false).with_context(
                    || format!("invalid network.mitm_hooks[{hook_index}].match.headers"),
                )?;
            }
        }

        for name in &hook.actions.strip_request_headers {
            validate_header_name(name).with_context(|| {
                format!("invalid network.mitm_hooks[{hook_index}].actions.strip_request_headers")
            })?;
        }

        for header in &hook.actions.inject_request_headers {
            validate_header_name(&header.name).with_context(|| {
                format!("invalid network.mitm_hooks[{hook_index}].actions.inject_request_headers")
            })?;
            match (
                header.secret_env_var.as_deref(),
                header.secret_file.as_deref(),
            ) {
                (Some(secret_env_var), None) => {
                    if secret_env_var.trim().is_empty() {
                        return Err(anyhow!(
                            "invalid network.mitm_hooks[{hook_index}].actions.inject_request_headers: secret_env_var must not be empty"
                        ));
                    }
                }
                (None, Some(secret_file)) => {
                    validate_secret_file(secret_file).with_context(|| {
                        format!(
                            "invalid network.mitm_hooks[{hook_index}].actions.inject_request_headers"
                        )
                    })?;
                }
                _ => {
                    return Err(anyhow!(
                        "invalid network.mitm_hooks[{hook_index}].actions.inject_request_headers: expected exactly one of secret_env_var or secret_file"
                    ));
                }
            }
        }

        if host.is_empty() {
            return Err(anyhow!(
                "network.mitm_hooks[{hook_index}].host must not be empty"
            ));
        }
    }

    Ok(())
}

fn normalize_hook_host(host: &str) -> Result<String> {
    let normalized = normalize_host(host);
    if normalized.is_empty() {
        return Err(anyhow!("host must not be empty"));
    }
    if normalized.contains('*') {
        return Err(anyhow!(
            "MITM hook hosts must be exact hosts and cannot contain wildcards"
        ));
    }
    Ok(normalized)
}

fn validate_matcher_pattern(
    pattern: &str,
    allow_empty_literal: bool,
    literal_separator: bool,
) -> Result<()> {
    if let Some(literal) = pattern.strip_prefix(LITERAL_PREFIX) {
        if !allow_empty_literal && literal.is_empty() {
            return Err(anyhow!("path_prefixes must not contain empty entries"));
        }
        return Ok(());
    }
    let Some(glob_pattern) = pattern.strip_prefix(PATTERN_PREFIX) else {
        if !allow_empty_literal && pattern.is_empty() {
            return Err(anyhow!("path_prefixes must not contain empty entries"));
        }
        return Ok(());
    };
    if glob_pattern.is_empty() {
        return Err(anyhow!("glob pattern must not be empty"));
    }
    let mut builder = GlobBuilder::new(glob_pattern);
    builder
        .backslash_escape(true)
        .literal_separator(literal_separator);
    builder
        .build()
        .map(|_| ())
        .map_err(|err| anyhow!("invalid glob pattern {glob_pattern:?}: {err}"))
}

fn validate_header_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(anyhow!("invalid header name {name:?}"));
    }
    Ok(())
}

fn validate_secret_file(path: &str) -> Result<()> {
    if path.trim().is_empty() {
        return Err(anyhow!("secret_file must not be empty"));
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(anyhow!("secret_file must be an absolute path: {path:?}"));
    }
    AbsolutePathBuf::from_absolute_path(path)
        .with_context(|| format!("secret_file must be an absolute path: {path:?}"))?;
    Ok(())
}
