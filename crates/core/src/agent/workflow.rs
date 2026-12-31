//! Workflow steps own their child result and never deliver a background notification.

use super::SpawnSubagentParams;
use super::SubagentRunOutcome;
use super::control::AgentRunMode;
use crate::config::Config;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_config::config_toml::AgentIsolationMode;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::user_input::UserInput;
use codex_workflows::AgentRequest;
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "workflow_tests.rs"]
mod tests;

// The workflow host checks schema structure before dispatch. Enforce the constraints
// locally as well, since a provider may ignore final_output_json_schema.
pub(super) fn validate_output(schema: &Value, text: &str) -> Result<(), String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| format!("workflow agent returned invalid JSON: {err}"))?;
    if !matches_schema(schema, &value) {
        return Err("workflow agent result did not match its JSON schema".to_string());
    }
    Ok(())
}

fn matches_schema(schema: &Value, value: &Value) -> bool {
    let Some(rules) = schema.as_object() else {
        return schema == true;
    };
    let matches_type = |kind: &Value| match kind.as_str() {
        Some("null") => value.is_null(),
        Some("boolean") => value.is_boolean(),
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("number") => value.is_number(),
        Some("integer") => value.as_f64().is_some_and(|n| n.fract() == 0.0),
        Some("string") => value.is_string(),
        _ => false,
    };
    rules.iter().all(|(key, rule)| match key.as_str() {
        "description" | "title" | "default" | "examples" | "$schema" | "$comment" => true,
        "type" => match rule {
            Value::Array(types) => types.iter().any(matches_type),
            _ => matches_type(rule),
        },
        "const" => value == rule,
        "enum" => rule.as_array().is_some_and(|values| values.contains(value)),
        "anyOf" => rule
            .as_array()
            .is_some_and(|options| options.iter().any(|option| matches_schema(option, value))),
        "allOf" => rule
            .as_array()
            .is_some_and(|options| options.iter().all(|option| matches_schema(option, value))),
        "oneOf" => rule.as_array().is_some_and(|options| {
            options
                .iter()
                .filter(|option| matches_schema(option, value))
                .count()
                == 1
        }),
        "required" => value.as_object().is_none_or(|object| {
            rule.as_array().is_some_and(|keys| {
                keys.iter()
                    .all(|k| k.as_str().is_some_and(|name| object.contains_key(name)))
            })
        }),
        "properties" => value.as_object().is_none_or(|object| {
            rule.as_object().is_some_and(|fields| {
                fields
                    .iter()
                    .all(|(name, field)| object.get(name).is_none_or(|v| matches_schema(field, v)))
            })
        }),
        "additionalProperties" => value.as_object().is_none_or(|object| {
            object.iter().all(|(name, v)| {
                schema["properties"].get(name).is_some() || matches_schema(rule, v)
            })
        }),
        "items" => value
            .as_array()
            .is_none_or(|items| items.iter().all(|v| matches_schema(rule, v))),
        "minItems" | "maxItems" | "minLength" | "maxLength" => {
            let length = if key.ends_with("Items") {
                value.as_array().map(Vec::len)
            } else {
                value.as_str().map(|text| text.chars().count())
            };
            length.is_none_or(|len| {
                rule.as_u64().is_some_and(|limit| {
                    if key.starts_with("min") {
                        len as u64 >= limit
                    } else {
                        len as u64 <= limit
                    }
                })
            })
        }
        "minimum" => value
            .as_f64()
            .is_none_or(|n| rule.as_f64().is_some_and(|min| n >= min)),
        "maximum" => value
            .as_f64()
            .is_none_or(|n| rule.as_f64().is_some_and(|max| n <= max)),
        "pattern" => value.as_str().is_none_or(|text| {
            rule.as_str().is_some_and(|pattern| {
                regex_lite::Regex::new(pattern).is_ok_and(|regex| regex.is_match(text))
            })
        }),
        _ => false,
    })
}

pub(super) fn configure_child(
    config: &mut Config,
    schema: Option<&Value>,
    disallowed_tools: Vec<String>,
) -> Result<(), String> {
    let filter = config
        .agent_tool_filter
        .as_mut()
        .ok_or("workflow agent role has no tool filter")?;
    for name in disallowed_tools {
        if name.is_empty()
            || name.contains(['*', '?', '(', ')'])
            || name.contains(char::is_whitespace)
        {
            return Err(format!("expected an exact workflow tool name: {name:?}"));
        }
        filter.disallowed_tools.push(name);
    }
    let instructions = config.developer_instructions.get_or_insert_default();
    instructions.push_str(
        "\n\nYou are a workflow step. Your final answer is raw data consumed by a program. \
         Return only the requested result without a preamble, status report, Markdown fences, \
         or follow-up suggestions.",
    );
    if schema.is_some() {
        instructions.push_str(" Return a single JSON object matching the supplied output schema.");
    }
    Ok(())
}

pub(super) fn correction_request(schema: Value) -> TurnInputRequest {
    let mut input = TurnInputRequest::user_input(vec![UserInput::Text {
        text: "Your previous result did not match the required JSON schema. Correct only the \
               output using the information already gathered. Do not repeat actions or tool calls. \
               Return only the matching JSON object."
            .to_string(),
        text_elements: Vec::new(),
    }]);
    input.start.final_output_json_schema = Some(schema);
    input
}

pub(crate) async fn run_workflow_agent(
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    call_id: String,
    request: AgentRequest,
    cancel: CancellationToken,
) -> Result<Value, String> {
    if request.prompt.trim().is_empty() {
        return Err("workflow agent prompt must not be empty".to_string());
    }
    let isolation = match request.isolation.as_deref() {
        Some("worktree") => Some(AgentIsolationMode::Worktree),
        Some(other) => return Err(format!("unsupported workflow agent isolation: {other}")),
        None => None,
    };
    let description = if request.phase.is_empty() {
        request.label
    } else {
        format!("{}: {}", request.phase, request.label)
    };
    let params = SpawnSubagentParams {
        call_id,
        description,
        prompt: request.prompt,
        subagent_type: request.agent_type,
        model: request.model,
        reasoning_effort: request.effort.as_deref().map(str::parse).transpose()?,
        run_in_background: false,
        name: None,
        fork_context: false,
        isolation,
    };
    let structured = request.schema.is_some();
    let mode = AgentRunMode::Workflow {
        schema: request.schema,
        disallowed_tools: request.disallowed_tools,
    };

    // Tool dispatch can drop this future on interrupt. Keep the driver alive to interrupt
    // the child, finish worktree cleanup and release its slot even if the caller goes away.
    let child_cancel = cancel.child_token();
    let _cancel_on_drop = child_cancel.clone().drop_guard();
    let control = session.services.agent_control.clone();
    let outcome = tokio::spawn(async move {
        control
            .run_agent_with_mode(session, turn, params, child_cancel, mode)
            .await
    })
    .await
    .map_err(|err| format!("workflow agent task failed: {err}"))??;

    if cancel.is_cancelled() {
        return Err("workflow agent cancelled".to_string());
    }
    match outcome {
        SubagentRunOutcome::Completed(result) if structured => {
            serde_json::from_str(&result.final_text)
                .map_err(|err| format!("workflow agent returned invalid JSON: {err}"))
        }
        SubagentRunOutcome::Completed(result) => Ok(Value::String(result.final_text)),
        SubagentRunOutcome::Failed { error, .. } => Err(error),
        SubagentRunOutcome::Cancelled { .. } => Err("workflow agent cancelled".to_string()),
        SubagentRunOutcome::AsyncLaunched { .. } => {
            Err("workflow agent unexpectedly backgrounded".to_string())
        }
    }
}
