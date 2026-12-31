use codex_config::types::WorkflowsConfig;
use codex_protocol::user_input::UserInput;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WorkflowDirectives {
    pub(crate) ultracode: bool,
    pub(crate) token_target: Option<u64>,
}

impl WorkflowDirectives {
    pub(crate) fn resolve(
        config: &WorkflowsConfig,
        thread_override: Option<bool>,
        content: &[UserInput],
    ) -> Self {
        let mut ultracode = thread_override.unwrap_or(config.ultracode);
        let mut token_target = None;
        for item in content {
            let UserInput::Text { text, .. } = item else {
                continue;
            };
            if config.keyword_trigger && !ultracode {
                ultracode = text
                    .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .any(|word| word.eq_ignore_ascii_case("ultracode"));
            }
            token_target = token_target.or_else(|| {
                text.split_whitespace().find_map(|word| {
                    let amount = word
                        .trim_end_matches([',', '.', '!', '?', ';', ':'])
                        .strip_prefix('+')?
                        .strip_suffix(['k', 'K'])?;
                    if !amount.bytes().all(|byte| byte.is_ascii_digit()) {
                        return None;
                    }
                    // The runtime exposes the target as a JavaScript Number.
                    amount
                        .parse::<u64>()
                        .ok()?
                        .checked_mul(1_000)
                        .filter(|target| (1..=9_007_199_254_740_991).contains(target))
                })
            });
        }
        Self {
            ultracode,
            token_target,
        }
    }
}

#[cfg(test)]
#[path = "workflows_tests.rs"]
mod tests;
