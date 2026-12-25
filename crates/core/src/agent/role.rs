//! Built-in Claude Code-aligned subagent definitions and TOML custom agent role loading.
//!
//! Built-in agents (`general-purpose`, `Explore`, `Plan`) provide clean, well-scoped
//! defaults while `~/.codex/agents/*.toml` and `[agents.<name>]` in `config.toml` allow
//! users to define custom agents or override built-ins.

use crate::config::AgentRoleConfig;
use crate::config::Config;
use crate::config::deserialize_config_toml_with_base;
use anyhow::anyhow;
use codex_agent_roles::parse_agent_role_file_contents;
use codex_config::ConfigLayerEntry;
use codex_config::ConfigLayerSource;
use codex_config::ConfigLayerStack;
use codex_config::SkillsConfig;
use codex_config::config_toml::AgentIsolationMode;
use codex_config::loader::resolve_relative_paths_in_config_toml;
use codex_exec_server::read_sensitive_file_to_string;
use codex_features::Feature;
use codex_features::feature_for_key;
use codex_prompts::EXPLORE_AGENT_PROMPT;
use codex_prompts::GENERAL_PURPOSE_AGENT_PROMPT;
use codex_prompts::PLAN_AGENT_PROMPT;
use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::ServiceTier;
use codex_protocol::config_types::Verbosity;
use codex_protocol::models::BaseInstructionsProvenance;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::SandboxPolicy;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use toml::Value as TomlValue;

/// Default agent type used when `subagent_type` is omitted on an `agent` tool call.
pub const DEFAULT_ROLE_NAME: &str = "general-purpose";
const AGENT_TYPE_UNAVAILABLE_ERROR: &str = "agent type is currently not available";

const READ_ONLY_DISALLOWED_TOOLS: &[&str] = &[
    "agent",
    "apply_patch",
    "send_message",
    "task_stop",
    "request_permissions",
];

/// Tool allowlist/denylist enforced when assembling a subagent's tool registry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentToolFilter {
    /// When `Some`, only tools matching this list are exposed (unless `["*"]`).
    pub allowed_tools: Option<Vec<String>>,
    /// Tool names always excluded from the subagent's tool registry.
    pub disallowed_tools: Vec<String>,
}

impl AgentToolFilter {
    /// Returns `true` if a tool with `tool_name` is permitted by this filter.
    pub fn allows(&self, tool_name: &str) -> bool {
        self.allows_any(&[tool_name])
    }

    /// Returns `true` if a tool known by any of `candidate_names` (e.g. bare,
    /// flat, or dotted `namespace.name`) is permitted by this filter.
    ///
    /// A match in `disallowed_tools` against any candidate always denies the tool;
    /// otherwise, when `allowed_tools` is restricted, matching any candidate allows it.
    pub fn allows_any(&self, candidate_names: &[&str]) -> bool {
        if self.disallowed_tools.iter().any(|denied| {
            candidate_names
                .iter()
                .any(|name| denied.eq_ignore_ascii_case(name))
        }) {
            return false;
        }
        let Some(allowed) = &self.allowed_tools else {
            return true;
        };
        if allowed.iter().any(|entry| entry == "*") {
            return true;
        }
        allowed.iter().any(|entry| {
            candidate_names
                .iter()
                .any(|name| entry.eq_ignore_ascii_case(name))
        })
    }
}

/// Resolved metadata for a built-in or user-defined TOML subagent type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgentDefinition {
    pub agent_type: String,
    pub description: String,
    pub is_built_in: bool,
    pub is_one_shot: bool,
    pub read_only: bool,
    pub tools: Option<Vec<String>>,
    pub disallowed_tools: Vec<String>,
    pub background: bool,
    pub isolation: Option<AgentIsolationMode>,
    pub max_turns: Option<usize>,
    pub model: Option<String>,
    pub config_file: Option<PathBuf>,
}

impl ResolvedAgentDefinition {
    pub fn tools_summary(&self) -> String {
        let has_allow = self
            .tools
            .as_ref()
            .is_some_and(|t| !t.is_empty() && !(t.len() == 1 && t[0] == "*"));
        let has_deny = !self.disallowed_tools.is_empty();
        if has_allow && has_deny {
            let deny: BTreeSet<&str> = self.disallowed_tools.iter().map(String::as_str).collect();
            let effective: Vec<&str> = self
                .tools
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(String::as_str)
                .filter(|t| !deny.contains(t))
                .collect();
            if effective.is_empty() {
                "None".to_string()
            } else {
                effective.join(", ")
            }
        } else if has_allow {
            self.tools.as_deref().unwrap_or_default().join(", ")
        } else if has_deny {
            format!("All tools except {}", self.disallowed_tools.join(", "))
        } else {
            "All tools".to_string()
        }
    }

    pub fn format_prompt_line(&self) -> String {
        format!(
            "- {}: {} (Tools: {})",
            self.agent_type,
            self.description,
            self.tools_summary()
        )
    }

    pub fn tool_filter(&self) -> AgentToolFilter {
        AgentToolFilter {
            allowed_tools: self.tools.clone(),
            disallowed_tools: self.disallowed_tools.clone(),
        }
    }
}

/// Returns the built-in Claude Code-aligned agent definitions.
pub(crate) fn built_in_agent_definitions() -> Vec<ResolvedAgentDefinition> {
    vec![
        ResolvedAgentDefinition {
            agent_type: DEFAULT_ROLE_NAME.to_string(),
            description: "General-purpose agent for researching complex questions, searching for code, and executing multi-step tasks.".to_string(),
            is_built_in: true,
            is_one_shot: false,
            read_only: false,
            tools: Some(vec!["*".to_string()]),
            disallowed_tools: vec!["agent".to_string()],
            background: false,
            isolation: None,
            max_turns: None,
            model: None,
            config_file: None,
        },
        ResolvedAgentDefinition {
            agent_type: "Explore".to_string(),
            description: "Fast read-only agent specialized for exploring codebases, finding files by pattern, searching code for keywords, and answering questions about the codebase. Specify desired thoroughness: \"quick\", \"medium\", or \"very thorough\".".to_string(),
            is_built_in: true,
            is_one_shot: true,
            read_only: true,
            tools: None,
            disallowed_tools: READ_ONLY_DISALLOWED_TOOLS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            background: false,
            isolation: None,
            max_turns: None,
            model: None,
            config_file: None,
        },
        ResolvedAgentDefinition {
            agent_type: "Plan".to_string(),
            description: "Read-only software architect agent for designing implementation plans, identifying critical files, and analyzing architectural trade-offs.".to_string(),
            is_built_in: true,
            is_one_shot: true,
            read_only: true,
            tools: None,
            disallowed_tools: READ_ONLY_DISALLOWED_TOOLS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            background: false,
            isolation: None,
            max_turns: None,
            model: None,
            config_file: None,
        },
    ]
}

fn built_in_prompt(agent_type: &str) -> Option<&'static str> {
    match agent_type {
        "general-purpose" => Some(GENERAL_PURPOSE_AGENT_PROMPT),
        "Explore" => Some(EXPLORE_AGENT_PROMPT),
        "Plan" => Some(PLAN_AGENT_PROMPT),
        _ => None,
    }
}

/// Lists all active agent definitions (built-in + user TOML roles, with user roles taking precedence).
pub fn list_available_agents(config: &Config) -> Vec<ResolvedAgentDefinition> {
    let mut map: BTreeMap<String, ResolvedAgentDefinition> = BTreeMap::new();
    for def in built_in_agent_definitions() {
        map.insert(def.agent_type.clone(), def);
    }
    for (name, role) in &config.agent_roles {
        let base = map.get(name).cloned();
        map.insert(name.clone(), resolved_from_user_role(name, role, base));
    }
    map.into_values().collect()
}

/// Resolves a single agent definition by `agent_type`.
pub(crate) fn resolve_agent_definition(
    config: &Config,
    agent_type: &str,
) -> Option<ResolvedAgentDefinition> {
    let base = built_in_agent_definitions()
        .into_iter()
        .find(|def| def.agent_type == agent_type);
    if let Some(role) = config.agent_roles.get(agent_type) {
        return Some(resolved_from_user_role(agent_type, role, base));
    }
    base
}

fn resolved_from_user_role(
    name: &str,
    role: &AgentRoleConfig,
    built_in_base: Option<ResolvedAgentDefinition>,
) -> ResolvedAgentDefinition {
    let parsed_toml = role
        .config_file
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|contents| toml::from_str::<TomlValue>(&contents).ok());

    let string_list_from_toml = |key: &str| -> Option<Vec<String>> {
        parsed_toml
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(TomlValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(TomlValue::as_str)
                    .map(str::to_owned)
                    .collect()
            })
    };

    let tools = role
        .tools
        .clone()
        .or_else(|| string_list_from_toml("tools"))
        .or_else(|| built_in_base.as_ref().and_then(|b| b.tools.clone()));
    let mut disallowed = role
        .disallowed_tools
        .clone()
        .or_else(|| string_list_from_toml("disallowed_tools"))
        .or_else(|| built_in_base.as_ref().map(|b| b.disallowed_tools.clone()))
        .unwrap_or_default();
    if !disallowed.iter().any(|t| t.eq_ignore_ascii_case("agent")) {
        disallowed.push("agent".to_string());
    }
    let model = parsed_toml
        .as_ref()
        .and_then(|v| v.get("model"))
        .and_then(TomlValue::as_str)
        .map(str::to_owned)
        .or_else(|| built_in_base.as_ref().and_then(|b| b.model.clone()));
    let background = role
        .background
        .or_else(|| {
            parsed_toml
                .as_ref()
                .and_then(|v| v.get("background"))
                .and_then(TomlValue::as_bool)
        })
        .or_else(|| built_in_base.as_ref().map(|b| b.background))
        .unwrap_or(false);
    let isolation = role
        .isolation
        .or_else(|| {
            parsed_toml
                .as_ref()
                .and_then(|v| v.get("isolation"))
                .and_then(TomlValue::as_str)
                .and_then(|s| match s {
                    "worktree" => Some(AgentIsolationMode::Worktree),
                    _ => None,
                })
        })
        .or_else(|| built_in_base.as_ref().and_then(|b| b.isolation));
    let max_turns = role
        .max_turns
        .or_else(|| {
            parsed_toml
                .as_ref()
                .and_then(|v| v.get("max_turns"))
                .and_then(TomlValue::as_integer)
                .and_then(|n| usize::try_from(n).ok())
        })
        .or_else(|| built_in_base.as_ref().and_then(|b| b.max_turns));

    ResolvedAgentDefinition {
        agent_type: name.to_string(),
        description: role
            .description
            .clone()
            .or_else(|| built_in_base.as_ref().map(|b| b.description.clone()))
            .unwrap_or_else(|| format!("Custom `{name}` subagent.")),
        is_built_in: false,
        is_one_shot: built_in_base.as_ref().is_some_and(|b| b.is_one_shot),
        read_only: built_in_base.as_ref().is_some_and(|b| b.read_only),
        tools,
        disallowed_tools: disallowed,
        background,
        isolation,
        max_turns,
        model,
        config_file: role.config_file.clone(),
    }
}

#[derive(Default, Serialize)]
struct AgentRoleOverrides {
    developer_instructions: Option<String>,
    model: Option<String>,
    model_reasoning_effort: Option<ReasoningEffort>,
    model_reasoning_summary: Option<ReasoningSummary>,
    model_verbosity: Option<Verbosity>,
    personality: Option<Personality>,
    service_tier: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    features: BTreeMap<String, bool>,
    skills: Option<SkillsConfig>,
}

/// Applies built-in or user TOML role overrides to a child session `Config`.
pub(crate) async fn apply_role_to_config(
    config: &mut Config,
    role_name: Option<&str>,
) -> Result<ResolvedAgentDefinition, String> {
    let role_name = role_name.unwrap_or(DEFAULT_ROLE_NAME);
    let definition = resolve_agent_definition(config, role_name).ok_or_else(|| {
        let available = list_available_agents(config)
            .into_iter()
            .map(|a| a.agent_type)
            .collect::<Vec<_>>()
            .join(", ");
        format!("Agent type '{role_name}' not found. Available agents: {available}")
    })?;

    let prev_dev_instructions = config.developer_instructions.clone();
    if let Some(config_file) = definition.config_file.as_ref() {
        apply_user_role_file(config, role_name, config_file)
            .await
            .map_err(|err| {
                tracing::warn!("failed to apply role `{role_name}` to config: {err}");
                AGENT_TYPE_UNAVAILABLE_ERROR.to_string()
            })?;
    }

    // Apply built-in prompt for built-in roles, and also when a user overrides a
    // built-in role (e.g. `[agents.Explore] model = ...`) without replacing its instructions.
    let user_replaced_instructions = config.developer_instructions != prev_dev_instructions;
    if (definition.is_built_in || !user_replaced_instructions)
        && let Some(prompt) = built_in_prompt(&definition.agent_type)
    {
        config.developer_instructions = Some(match &config.developer_instructions {
            Some(existing) if !existing.trim().is_empty() => format!("{existing}\n\n{prompt}"),
            _ => prompt.to_string(),
        });
    }

    if definition.read_only {
        config
            .set_legacy_sandbox_policy(SandboxPolicy::new_read_only_policy())
            .map_err(|err| {
                format!("failed to enforce read-only sandbox for `{role_name}`: {err}")
            })?;
    }

    config.agent_tool_filter = Some(definition.tool_filter());
    config.agent_max_turns = definition.max_turns;
    Ok(definition)
}

async fn apply_user_role_file(
    config: &mut Config,
    role_name: &str,
    config_file: &Path,
) -> anyhow::Result<()> {
    let role_config_contents = read_sensitive_file_to_string(config_file).await?;
    let role_config_base = config_file
        .parent()
        .ok_or_else(|| anyhow!("No corresponding config content"))?;
    let role_config_toml = parse_agent_role_file_contents(
        &role_config_contents,
        config_file,
        role_config_base,
        Some(role_name),
    )?
    .config;
    deserialize_config_toml_with_base(role_config_toml.clone(), role_config_base)?;
    let role_layer_toml =
        resolve_relative_paths_in_config_toml(role_config_toml, role_config_base)?;
    let role_config = deserialize_config_toml_with_base(role_layer_toml, &config.codex_home)?;

    let mut overrides = AgentRoleOverrides {
        developer_instructions: role_config.developer_instructions,
        model: role_config.model,
        model_reasoning_effort: role_config.model_reasoning_effort,
        model_reasoning_summary: role_config.model_reasoning_summary,
        model_verbosity: role_config.model_verbosity,
        personality: role_config.personality,
        service_tier: role_config.service_tier,
        ..Default::default()
    };

    if let Some(features) = role_config.features {
        for (key, enabled) in features.entries() {
            if !enabled
                && let Some(
                    feature @ (Feature::ShellTool
                    | Feature::Apps
                    | Feature::Personality
                    | Feature::Plugins
                    | Feature::MemoryTool
                    | Feature::RequestPermissionsTool),
                ) = feature_for_key(&key)
            {
                overrides.features.insert(feature.key().to_string(), false);
            }
        }
    }
    if let Some(mut skills) = role_config.skills {
        skills.config.retain(|skill| !skill.enabled);
        skills.bundled = skills.bundled.filter(|bundled| !bundled.enabled);
        skills.include_instructions = skills.include_instructions.filter(|enabled| !enabled);
        skills.max_context_tokens = None;
        if !skills.config.is_empty()
            || skills.bundled.is_some()
            || skills.include_instructions.is_some()
        {
            overrides.skills = Some(skills);
        }
    }

    let role_layer_toml = TomlValue::try_from(&overrides)?;
    if role_layer_toml
        .as_table()
        .is_some_and(toml::map::Map::is_empty)
    {
        return Ok(());
    }
    *config = build_next_config(config, role_layer_toml, &overrides)?;
    Ok(())
}

fn build_next_config(
    config: &Config,
    role_layer_toml: TomlValue,
    overrides: &AgentRoleOverrides,
) -> anyhow::Result<Config> {
    let mut next_config = config.clone();
    next_config.config_layer_stack = build_config_layer_stack(config, &role_layer_toml)?;
    if let Some(model) = &overrides.model {
        next_config.model = Some(model.clone());
    }
    if let Some(instructions) = &overrides.developer_instructions {
        next_config.developer_instructions = Some(instructions.clone());
    }
    if let Some(effort) = overrides.model_reasoning_effort.clone() {
        next_config.model_reasoning_effort = Some(effort);
    }
    if let Some(summary) = overrides.model_reasoning_summary {
        next_config.model_reasoning_summary = Some(summary);
    }
    if let Some(verbosity) = overrides.model_verbosity {
        next_config.model_verbosity = Some(verbosity);
    }
    if let Some(personality) = overrides.personality {
        next_config.personality = Some(personality);
    }
    if let Some(service_tier) = &overrides.service_tier {
        next_config.service_tier = match ServiceTier::from_request_value(service_tier) {
            Some(ServiceTier::Fast) => next_config
                .features
                .enabled(Feature::FastMode)
                .then(|| ServiceTier::Fast.request_value().to_string()),
            Some(ServiceTier::Flex) => Some(ServiceTier::Flex.request_value().to_string()),
            None => Some(service_tier.clone()),
        };
    }
    for key in overrides.features.keys() {
        if let Some(feature) = feature_for_key(key) {
            next_config.features.disable(feature)?;
        }
    }
    if overrides
        .skills
        .as_ref()
        .is_some_and(|skills| skills.include_instructions == Some(false))
    {
        next_config.include_skill_instructions = false;
    }
    let personality_changed = config.personality != next_config.personality
        || config.features.enabled(Feature::Personality)
            != next_config.features.enabled(Feature::Personality);
    if personality_changed
        && matches!(
            config.base_instructions_provenance,
            Some(BaseInstructionsProvenance::Model { .. })
        )
    {
        next_config.base_instructions = None;
        next_config.base_instructions_provenance = None;
    }
    Ok(next_config)
}

fn build_config_layer_stack(
    config: &Config,
    role_layer_toml: &TomlValue,
) -> anyhow::Result<ConfigLayerStack> {
    let mut layers: Vec<_> = config
        .config_layer_stack
        .all_layers_low_to_high()
        .cloned()
        .collect();
    let role_layer =
        ConfigLayerEntry::new(ConfigLayerSource::SessionFlags, role_layer_toml.clone());
    let insertion_index = layers.partition_point(|layer| layer.name <= role_layer.name);
    layers.insert(insertion_index, role_layer);
    Ok(ConfigLayerStack::new(
        layers,
        config.config_layer_stack.requirements().clone(),
        config.config_layer_stack.requirements_toml().clone(),
    )?
    .with_user_and_project_exec_policy_rules_ignored(
        config
            .config_layer_stack
            .ignore_user_and_project_exec_policy_rules(),
    ))
}

#[cfg(test)]
#[path = "../../test/agent/role_tests.rs"]
mod tests;
