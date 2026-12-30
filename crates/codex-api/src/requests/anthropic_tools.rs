//! Per-request mapping between flat Messages tool names and Codex tool identities.
use codex_protocol::DEFAULT_FUNCTION_NAMESPACE;
use codex_protocol::ToolName;
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Debug, Default)]
pub(crate) struct AnthropicTools {
    pub(super) definitions: Vec<Value>,
    pub(crate) freeform: HashSet<String>,
    pub(crate) names: HashMap<String, ToolName>,
    pub(crate) search: Option<String>,
    pub(crate) remaining_search_turns: usize,
    wire_names: HashMap<ToolName, String>,
}

impl AnthropicTools {
    pub(super) fn wire_name(&self, namespace: Option<&str>, name: &str) -> String {
        let namespace = namespace.filter(|ns| !ns.is_empty() && *ns != DEFAULT_FUNCTION_NAMESPACE);
        let tool = ToolName::new(namespace.map(str::to_owned), name);
        if let Some(wire) = self.wire_names.get(&tool) {
            return wire.clone();
        }
        let mut wire = match namespace {
            Some(ns) => format!("{ns}__{name}"),
            None => name.to_owned(),
        };
        if wire.len() > 64
            || self.names.contains_key(&wire)
            || !wire
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            // A deterministic suffix keeps long or colliding names distinct across turns.
            let id = Uuid::new_v5(
                &Uuid::NAMESPACE_OID,
                format!("{namespace:?}/{name}").as_bytes(),
            );
            wire.retain(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
            wire.truncate(31);
            wire = format!("{wire}_{}", id.simple());
        }
        wire
    }

    pub(super) fn register(&mut self, entries: &[Value]) -> Vec<String> {
        let mut names = Vec::new();
        self.register_in(entries, DEFAULT_FUNCTION_NAMESPACE, &mut names);
        names
    }

    fn register_in(&mut self, entries: &[Value], namespace: &str, names: &mut Vec<String>) {
        for obj in entries {
            let Some(tool_type) = obj["type"].as_str() else {
                continue;
            };
            if tool_type == "namespace" {
                if let (Some(ns), Some(nested)) = (obj["name"].as_str(), obj["tools"].as_array()) {
                    self.register_in(nested, ns, names);
                }
                continue;
            }
            // Only live search grants external access. Never upgrade cached or indexed search.
            if tool_type == "web_search"
                && obj["external_web_access"] == true
                && obj["indexed_web_access"] != true
            {
                let mut web = json!({"type":"web_search_20250305", "name":"web_search"});
                if let Some(domains) = obj["filters"]["allowed_domains"].as_array() {
                    web["allowed_domains"] = json!(domains);
                }
                if obj["user_location"].is_object() {
                    web["user_location"] = obj["user_location"].clone();
                }
                self.definitions.push(web);
                continue;
            }
            let leaf = match tool_type {
                "tool_search" => "tool_search",
                "function" | "custom" => match obj["name"].as_str() {
                    Some(name) => name,
                    None => continue,
                },
                _ => continue,
            };
            let ns = (namespace != DEFAULT_FUNCTION_NAMESPACE && !namespace.is_empty())
                .then_some(namespace);
            let name = self.wire_name(ns, leaf);
            names.push(name.clone());
            let tool = ToolName::new(ns.map(str::to_owned), leaf);
            if self.wire_names.insert(tool.clone(), name.clone()).is_some() {
                continue;
            }
            self.names.insert(name.clone(), tool);
            if tool_type == "tool_search" {
                self.search = Some(name.clone());
            }
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();

            match tool_type {
                "function" | "tool_search" => {
                    let input_schema = normalize_input_schema(obj.get("parameters"));
                    self.definitions.push(json!({
                        "name": name,
                        "description": description,
                        "input_schema": input_schema,
                    }));
                }
                "custom" => {
                    self.freeform.insert(name.clone());
                    let full_description = if description.is_empty() {
                        "Pass the raw tool input string in the `input` property.".to_string()
                    } else {
                        format!(
                            "{description}\nPass the raw tool input string in the `input` property."
                        )
                    };
                    self.definitions.push(json!({
                        "name": name,
                        "description": full_description,
                        "input_schema": {
                            "type": "object",
                            "properties": {
                                "input": {
                                    "type": "string",
                                    "description": "Raw freeform input payload for this tool."
                                }
                            },
                            "required": ["input"],
                            "additionalProperties": false
                        }
                    }));
                }
                _ => continue,
            }
        }
    }
}

fn normalize_input_schema(parameters: Option<&Value>) -> Value {
    match parameters {
        Some(Value::Object(map)) => {
            let mut normalized = map.clone();
            normalized
                .entry("type".to_string())
                .or_insert_with(|| Value::String("object".to_string()));
            Value::Object(normalized)
        }
        _ => json!({
            "type": "object",
            "properties": {}
        }),
    }
}
