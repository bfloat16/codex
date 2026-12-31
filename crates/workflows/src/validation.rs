use super::AgentRequest;
use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use serde_json::Value;

pub(super) fn invalid_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\r' | '\n' | '\t')
}

pub(super) fn check_text(text: &str, limit: usize) -> Result<()> {
    ensure!(
        !text.trim().is_empty()
            && !text.contains(char::is_control)
            && !text.contains(['\u{2028}', '\u{2029}'])
            && text.chars().count() <= limit,
        "Expected nonempty single-line workflow text up to {limit} characters"
    );
    Ok(())
}

fn check_schema(schema: &Value) -> Result<()> {
    ensure!(schema.is_object(), "Expected a schema object");
    if let Some(properties) = schema.get("properties") {
        let properties = properties
            .as_object()
            .context("Expected schema properties object")?;
        for field in properties.values() {
            check_schema(field)?;
        }
    }
    if let Some(required) = schema.get("required") {
        for key in required.as_array().context("Expected required array")? {
            let key = key.as_str().context("Expected required property name")?;
            ensure!(
                schema["properties"].get(key).is_some(),
                "Undeclared required property {key}"
            );
        }
    }
    if let Some(items) = schema.get("items") {
        check_schema(items)?;
    }
    Ok(())
}

impl AgentRequest {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            !self.prompt.trim().is_empty() && !self.prompt.contains(invalid_control),
            "Invalid workflow agent prompt"
        );
        check_text(&self.label, /*limit*/ 100)?;
        if !self.phase.is_empty() {
            check_text(&self.phase, /*limit*/ 100)?;
        }
        for text in self
            .model
            .iter()
            .chain(&self.agent_type)
            .chain(&self.disallowed_tools)
        {
            check_text(text, /*limit*/ 200)?;
            ensure!(text.trim() == text, "Unexpected whitespace in agent option");
        }
        ensure!(
            self.disallowed_tools.len() <= 128,
            "Too many disallowed tools"
        );
        ensure!(
            matches!(self.isolation.as_deref(), None | Some("worktree")),
            "Expected worktree isolation"
        );
        ensure!(
            matches!(
                self.effort.as_deref(),
                None | Some(
                    "none"
                        | "minimal"
                        | "low"
                        | "medium"
                        | "high"
                        | "xhigh"
                        | "max"
                        | "ultra"
                        | "persistent"
                )
            ),
            "Unsupported agent effort"
        );
        if let Some(schema) = &self.schema {
            ensure!(
                schema["type"] == "object" && schema["properties"].is_object(),
                "Expected an object schema with properties"
            );
            check_schema(schema)?;
        }
        Ok(())
    }
}
