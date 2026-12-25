use super::PreviousSectionState;
use super::WorldStateContextFragment;
use super::WorldStateHash;
use super::WorldStateSection;
use crate::context::ContextualUserFragment;
use crate::context::environment_context::push_xml_escaped_text;
use codex_extension_api::RenderedWorldStateFragment;
use codex_mcp::McpBinding;
use codex_protocol::models::ContentItemKind;
use codex_protocol::protocol::MCP_SERVERS_CLOSE_TAG;
use codex_protocol::protocol::MCP_SERVERS_OPEN_TAG;
use codex_utils_string::take_bytes_at_char_boundary;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_RENDERED_FRAGMENT_BYTES: usize = 4 * 1024;
/// Byte cap applied *after* XML escaping so a single server block can never exceed the fragment budget.
const MAX_SERVER_INSTRUCTIONS_BYTES: usize = 1024;
const OMITTED_LINE_RESERVE_BYTES: usize = 64;

/// Incremental model-visible MCP server state across connection lifecycles:
/// connected server instructions (and disconnect retractions), connecting/pending
/// servers, and servers awaiting OAuth authentication.
#[derive(Debug, Default)]
pub(crate) struct McpState {
    instructions: BTreeMap<String, String>,
    connecting: Vec<String>,
    auth_required: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct McpStateSnapshot {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    instructions: BTreeMap<String, WorldStateHash>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    connecting: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    auth_required: Vec<String>,
}

impl McpState {
    pub(crate) fn from_binding(binding: &McpBinding) -> Self {
        let instructions = binding
            .server_instructions()
            .iter()
            .filter_map(|(name, text)| {
                let bounded = truncate_bytes_utf8(text.trim(), MAX_SERVER_INSTRUCTIONS_BYTES);
                (!bounded.is_empty()).then(|| (name.clone(), bounded))
            })
            .collect();
        let mut connecting = binding.connecting_servers().to_vec();
        connecting.sort();
        connecting.dedup();
        let mut auth_required = binding.auth_required_servers().to_vec();
        auth_required.sort();
        auth_required.dedup();
        Self {
            instructions,
            connecting,
            auth_required,
        }
    }

    fn is_empty(&self) -> bool {
        self.instructions.is_empty() && self.connecting.is_empty() && self.auth_required.is_empty()
    }
}

impl WorldStateSection for McpState {
    const ID: &'static str = "mcp";
    type Snapshot = McpStateSnapshot;

    fn snapshot(&self) -> Self::Snapshot {
        let instructions = self
            .instructions
            .iter()
            .map(|(name, text)| (name.clone(), WorldStateHash::from_text(text)))
            .collect();
        McpStateSnapshot {
            instructions,
            connecting: self.connecting.clone(),
            auth_required: self.auth_required.clone(),
        }
    }

    fn should_persist(&self) -> bool {
        !self.is_empty()
    }

    fn render_diff(
        &self,
        previous: PreviousSectionState<'_, Self::Snapshot>,
    ) -> Option<Box<dyn ContextualUserFragment>> {
        let current = self.snapshot();
        if matches!(previous, PreviousSectionState::Known(prev) if prev == &current)
            || (self.is_empty()
                && matches!(
                    previous,
                    PreviousSectionState::Absent | PreviousSectionState::Unknown
                ))
        {
            return None;
        }

        let (added_instructions, removed_instructions, show_connecting, show_auth_required) =
            match previous {
                PreviousSectionState::Absent | PreviousSectionState::Unknown => (
                    self.instructions
                        .iter()
                        .map(|(name, text)| (name.as_str(), text.as_str()))
                        .collect::<Vec<_>>(),
                    Vec::new(),
                    !self.connecting.is_empty(),
                    !self.auth_required.is_empty(),
                ),
                PreviousSectionState::Known(prev) => {
                    let added = self
                        .instructions
                        .iter()
                        .filter(|(name, _)| {
                            prev.instructions.get(*name) != current.instructions.get(*name)
                        })
                        .map(|(name, text)| (name.as_str(), text.as_str()))
                        .collect::<Vec<_>>();
                    let removed = prev
                        .instructions
                        .keys()
                        .filter(|name| !self.instructions.contains_key(*name))
                        .map(String::as_str)
                        .collect::<Vec<_>>();
                    let show_connecting =
                        !self.connecting.is_empty() && prev.connecting != self.connecting;
                    let show_auth_required =
                        !self.auth_required.is_empty() && prev.auth_required != self.auth_required;
                    (added, removed, show_connecting, show_auth_required)
                }
            };

        if added_instructions.is_empty()
            && removed_instructions.is_empty()
            && !show_connecting
            && !show_auth_required
        {
            return None;
        }

        let body = render_mcp_state_body(
            &added_instructions,
            &removed_instructions,
            if show_connecting {
                &self.connecting
            } else {
                &[]
            },
            if show_auth_required {
                &self.auth_required
            } else {
                &[]
            },
        );
        Some(Box::new(WorldStateContextFragment {
            fragment: RenderedWorldStateFragment::new(
                "developer",
                (MCP_SERVERS_OPEN_TAG, MCP_SERVERS_CLOSE_TAG),
                body,
            ),
            content_kind: ContentItemKind("mcp.state".to_string()),
        }))
    }
}

fn truncate_bytes_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let slice = take_bytes_at_char_boundary(text, max_bytes.saturating_sub(3));
    format!("{slice}...")
}

fn escaped_bounded_instructions(text: &str, max_bytes: usize) -> String {
    let mut escaped = String::with_capacity(text.len().min(max_bytes));
    push_xml_escaped_text(&mut escaped, text);
    truncate_bytes_utf8(&escaped, max_bytes)
}

fn render_mcp_state_body(
    added_instructions: &[(&str, &str)],
    removed_instructions: &[&str],
    connecting: &[String],
    auth_required: &[String],
) -> String {
    let body_budget = MAX_RENDERED_FRAGMENT_BYTES
        .saturating_sub(MCP_SERVERS_OPEN_TAG.len() + MCP_SERVERS_CLOSE_TAG.len());
    let mut rendered = "\n".to_string();

    // Render compact, high-priority lifecycle sections first so verbose server instructions
    // can never starve disconnect retractions, auth-required notices, or connecting status.
    if !removed_instructions.is_empty() {
        push_bounded_section(
            &mut rendered,
            body_budget,
            "The following MCP servers have disconnected. Their instructions above no longer apply:\n",
            removed_instructions.iter().map(|name| {
                let mut line = String::from("- ");
                push_xml_escaped_text(&mut line, name);
                line.push('\n');
                line
            }),
        );
    }

    if !auth_required.is_empty() {
        push_bounded_section(
            &mut rendered,
            body_budget,
            "MCP servers requiring authentication before their tools can be used (ask the user to run /mcp to authenticate):\n",
            auth_required.iter().map(|name| {
                let mut line = String::from("- ");
                push_xml_escaped_text(&mut line, name);
                line.push('\n');
                line
            }),
        );
    }

    if !connecting.is_empty() {
        push_bounded_section(
            &mut rendered,
            body_budget,
            "MCP servers currently connecting (their tools will become available shortly once ready):\n",
            connecting.iter().map(|name| {
                let mut line = String::from("- ");
                push_xml_escaped_text(&mut line, name);
                line.push('\n');
                line
            }),
        );
    }

    if !added_instructions.is_empty() {
        push_bounded_section(
            &mut rendered,
            body_budget,
            "# MCP Server Instructions\n\nThe following MCP servers have provided instructions for how to use their tools and resources:\n",
            added_instructions.iter().map(|(name, text)| {
                let mut block = String::from("\n## ");
                push_xml_escaped_text(&mut block, name);
                block.push('\n');
                block.push_str(&escaped_bounded_instructions(
                    text,
                    MAX_SERVER_INSTRUCTIONS_BYTES,
                ));
                block.push('\n');
                block
            }),
        );
    }

    rendered
}

fn push_bounded_section(
    rendered: &mut String,
    body_budget: usize,
    header: &str,
    entries: impl Iterator<Item = String>,
) {
    let limit = body_budget.saturating_sub(OMITTED_LINE_RESERVE_BYTES);
    let separator_bytes = usize::from(rendered.len() > 1);
    if rendered
        .len()
        .saturating_add(separator_bytes)
        .saturating_add(header.len())
        > limit
    {
        return;
    }
    if separator_bytes > 0 {
        rendered.push('\n');
    }
    rendered.push_str(header);
    let mut omitted = 0usize;
    for entry in entries {
        if rendered.len().saturating_add(entry.len()) <= limit {
            rendered.push_str(&entry);
        } else {
            omitted += 1;
        }
    }
    if omitted > 0 {
        rendered.push_str(&format!("... {omitted} additional entries omitted.\n"));
    }
}

#[cfg(test)]
#[path = "../../../test/context/world_state/mcp_tests.rs"]
mod tests;
