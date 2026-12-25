use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use codex_utils_absolute_path::AbsolutePathBuf;
use multimap::MultiMap;

use crate::decision::Decision;
use crate::error::Error;
use crate::error::ErrorLocation;
use crate::error::Result;
use crate::executable_name::executable_lookup_key;
use crate::executable_name::executable_path_lookup_key;
use crate::rule::NetworkRule;
use crate::rule::NetworkRuleProtocol;
use crate::rule::PatternToken;
use crate::rule::PrefixPattern;
use crate::rule::PrefixRule;
use crate::rule::RuleRef;
use crate::rule::validate_match_examples;
use crate::rule::validate_not_match_examples;
use crate::rules_syntax::RuleCall;
use crate::rules_syntax::RuleValue;
use crate::rules_syntax::parse_rule_calls;

pub struct PolicyParser {
    builder: PolicyBuilder,
}

impl Default for PolicyParser {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyParser {
    pub fn new() -> Self {
        Self {
            builder: PolicyBuilder::new(),
        }
    }

    /// Parses a policy, tagging parser errors with `policy_identifier` so failures include the
    /// identifier alongside line numbers.
    pub fn parse(&mut self, policy_identifier: &str, policy_file_contents: &str) -> Result<()> {
        let pending_validation_count = self.builder.pending_example_validations.len();
        let calls = parse_rule_calls(policy_identifier, policy_file_contents)?;
        for call in calls {
            self.eval_call(call)?;
        }
        self.builder
            .validate_pending_examples_from(pending_validation_count)?;
        Ok(())
    }

    pub fn build(self) -> crate::policy::Policy {
        self.builder.build()
    }

    fn eval_call(&mut self, call: RuleCall) -> Result<()> {
        match call.name.as_str() {
            "prefix_rule" => self.eval_prefix_rule(call),
            "network_rule" => self.eval_network_rule(call),
            "host_executable" => self.eval_host_executable(call),
            other => Err(Error::parse(
                format!("unknown policy rule `{other}`"),
                Some(call.location),
            )),
        }
    }

    fn eval_prefix_rule(&mut self, call: RuleCall) -> Result<()> {
        let location = call.location.clone();
        let mut args = bind_args(
            call,
            &["pattern", "decision", "match", "not_match", "justification"],
        )?;

        let pattern_val = take_required(&mut args, "pattern", "prefix_rule", &location)?;
        let pattern_items = expect_list(pattern_val, "pattern", &location)?;
        let pattern_tokens = parse_pattern(pattern_items)?;

        let decision = match take_optional_str(&mut args, "decision", &location)? {
            Some(raw) => Decision::parse(&raw)?,
            None => Decision::Allow,
        };

        let justification = match take_optional_str(&mut args, "justification", &location)? {
            Some(raw) if raw.trim().is_empty() => {
                return Err(Error::InvalidRule(
                    "justification cannot be empty".to_string(),
                ));
            }
            other => other,
        };

        let matches = match take_optional_list(&mut args, "match", &location)? {
            Some(items) => parse_examples(items)?,
            None => Vec::new(),
        };
        let not_matches = match take_optional_list(&mut args, "not_match", &location)? {
            Some(items) => parse_examples(items)?,
            None => Vec::new(),
        };

        let (first_token, remaining_tokens) = pattern_tokens
            .split_first()
            .ok_or_else(|| Error::InvalidPattern("pattern cannot be empty".to_string()))?;

        let rest: Arc<[PatternToken]> = remaining_tokens.to_vec().into();

        let rules: Vec<RuleRef> = first_token
            .alternatives()
            .iter()
            .map(|head| {
                Arc::new(PrefixRule {
                    pattern: PrefixPattern {
                        first: Arc::from(head.as_str()),
                        rest: rest.clone(),
                    },
                    decision,
                    justification: justification.clone(),
                }) as RuleRef
            })
            .collect();

        self.builder.add_pending_example_validation(
            rules.clone(),
            matches,
            not_matches,
            Some(location),
        );
        rules
            .into_iter()
            .for_each(|rule| self.builder.add_rule(rule));
        Ok(())
    }

    fn eval_network_rule(&mut self, call: RuleCall) -> Result<()> {
        let location = call.location.clone();
        let mut args = bind_args(call, &["host", "protocol", "decision", "justification"])?;

        let host = take_required_str(&mut args, "host", "network_rule", &location)?;
        let protocol = take_required_str(&mut args, "protocol", "network_rule", &location)?;
        let decision = take_required_str(&mut args, "decision", "network_rule", &location)?;
        let justification = match take_optional_str(&mut args, "justification", &location)? {
            Some(raw) if raw.trim().is_empty() => {
                return Err(Error::InvalidRule(
                    "justification cannot be empty".to_string(),
                ));
            }
            other => other,
        };

        let protocol = NetworkRuleProtocol::parse(&protocol)?;
        let decision = parse_network_rule_decision(&decision)?;
        self.builder.add_network_rule(NetworkRule {
            host: crate::rule::normalize_network_rule_host(&host)?,
            protocol,
            decision,
            justification,
        });
        Ok(())
    }

    fn eval_host_executable(&mut self, call: RuleCall) -> Result<()> {
        let location = call.location.clone();
        let mut args = bind_args(call, &["name", "paths"])?;

        let name = take_required_str(&mut args, "name", "host_executable", &location)?;
        let paths_val = take_required(&mut args, "paths", "host_executable", &location)?;
        let paths = expect_list(paths_val, "paths", &location)?;

        validate_host_executable_name(&name)?;

        let mut parsed_paths = Vec::new();
        for value in paths {
            let raw = value.as_str().ok_or_else(|| {
                Error::InvalidRule(format!(
                    "host_executable paths must be strings (got {})",
                    value.type_name()
                ))
            })?;
            let path = parse_literal_absolute_path(raw)?;
            let Some(path_name) = executable_path_lookup_key(path.as_path()) else {
                return Err(Error::InvalidRule(format!(
                    "host_executable path `{raw}` must have basename `{name}`"
                )));
            };
            if path_name != executable_lookup_key(&name) {
                return Err(Error::InvalidRule(format!(
                    "host_executable path `{raw}` must have basename `{name}`"
                )));
            }
            if !parsed_paths.iter().any(|existing| existing == &path) {
                parsed_paths.push(path);
            }
        }

        self.builder
            .add_host_executable(executable_lookup_key(&name), parsed_paths);
        Ok(())
    }
}

fn bind_args(call: RuleCall, param_names: &[&str]) -> Result<HashMap<String, RuleValue>> {
    if call.positional.len() > param_names.len() {
        return Err(Error::parse(
            format!(
                "`{}` takes at most {} arguments, got {}",
                call.name,
                param_names.len(),
                call.positional.len()
            ),
            Some(call.location),
        ));
    }

    let mut bound = HashMap::new();
    for (idx, value) in call.positional.into_iter().enumerate() {
        bound.insert(param_names[idx].to_string(), value);
    }
    for (key, value) in call.keyword {
        if !param_names.contains(&key.as_str()) {
            return Err(Error::parse(
                format!("unexpected keyword argument `{key}` in `{}`", call.name),
                Some(call.location),
            ));
        }
        if bound.insert(key.clone(), value).is_some() {
            return Err(Error::parse(
                format!("`{}` got multiple values for argument `{key}`", call.name),
                Some(call.location),
            ));
        }
    }
    Ok(bound)
}

fn take_required(
    args: &mut HashMap<String, RuleValue>,
    param: &str,
    fn_name: &str,
    location: &ErrorLocation,
) -> Result<RuleValue> {
    args.remove(param).ok_or_else(|| {
        Error::parse(
            format!("`{fn_name}` missing required argument `{param}`"),
            Some(location.clone()),
        )
    })
}

fn take_required_str(
    args: &mut HashMap<String, RuleValue>,
    param: &str,
    fn_name: &str,
    location: &ErrorLocation,
) -> Result<String> {
    let val = take_required(args, param, fn_name, location)?;
    match val {
        RuleValue::Str(s) => Ok(s),
        other => Err(Error::parse(
            format!(
                "`{fn_name}` argument `{param}` must be a string (got {})",
                other.type_name()
            ),
            Some(location.clone()),
        )),
    }
}

fn take_optional_str(
    args: &mut HashMap<String, RuleValue>,
    param: &str,
    location: &ErrorLocation,
) -> Result<Option<String>> {
    match args.remove(param) {
        None | Some(RuleValue::None) => Ok(None),
        Some(RuleValue::Str(s)) => Ok(Some(s)),
        Some(other) => Err(Error::parse(
            format!(
                "argument `{param}` must be a string (got {})",
                other.type_name()
            ),
            Some(location.clone()),
        )),
    }
}

fn take_optional_list(
    args: &mut HashMap<String, RuleValue>,
    param: &str,
    location: &ErrorLocation,
) -> Result<Option<Vec<RuleValue>>> {
    match args.remove(param) {
        None | Some(RuleValue::None) => Ok(None),
        Some(RuleValue::List(items)) => Ok(Some(items)),
        Some(other) => Err(Error::parse(
            format!(
                "argument `{param}` must be a list (got {})",
                other.type_name()
            ),
            Some(location.clone()),
        )),
    }
}

fn expect_list(val: RuleValue, param: &str, location: &ErrorLocation) -> Result<Vec<RuleValue>> {
    let type_name = val.type_name();
    val.into_list().ok_or_else(|| {
        Error::parse(
            format!("argument `{param}` must be a list (got {type_name})"),
            Some(location.clone()),
        )
    })
}

#[derive(Debug)]
struct PolicyBuilder {
    rules_by_program: MultiMap<String, RuleRef>,
    network_rules: Vec<NetworkRule>,
    host_executables_by_name: HashMap<String, Arc<[AbsolutePathBuf]>>,
    pending_example_validations: Vec<PendingExampleValidation>,
}

impl PolicyBuilder {
    fn new() -> Self {
        Self {
            rules_by_program: MultiMap::new(),
            network_rules: Vec::new(),
            host_executables_by_name: HashMap::new(),
            pending_example_validations: Vec::new(),
        }
    }

    fn add_rule(&mut self, rule: RuleRef) {
        self.rules_by_program
            .insert(rule.program().to_string(), rule);
    }

    fn add_network_rule(&mut self, rule: NetworkRule) {
        self.network_rules.push(rule);
    }

    fn add_host_executable(&mut self, name: String, paths: Vec<AbsolutePathBuf>) {
        self.host_executables_by_name.insert(name, paths.into());
    }

    fn add_pending_example_validation(
        &mut self,
        rules: Vec<RuleRef>,
        matches: Vec<Vec<String>>,
        not_matches: Vec<Vec<String>>,
        location: Option<ErrorLocation>,
    ) {
        self.pending_example_validations
            .push(PendingExampleValidation {
                rules,
                matches,
                not_matches,
                location,
            });
    }

    fn validate_pending_examples_from(&self, start: usize) -> Result<()> {
        for validation in &self.pending_example_validations[start..] {
            let mut rules_by_program = MultiMap::new();
            for rule in &validation.rules {
                rules_by_program.insert(rule.program().to_string(), rule.clone());
            }

            let policy = crate::policy::Policy::from_parts(
                rules_by_program,
                Vec::new(),
                self.host_executables_by_name.clone(),
            );
            validate_not_match_examples(&policy, &validation.rules, &validation.not_matches)
                .map_err(|error| attach_validation_location(error, validation.location.clone()))?;
            validate_match_examples(&policy, &validation.rules, &validation.matches)
                .map_err(|error| attach_validation_location(error, validation.location.clone()))?;
        }

        Ok(())
    }

    fn build(self) -> crate::policy::Policy {
        crate::policy::Policy::from_parts(
            self.rules_by_program,
            self.network_rules,
            self.host_executables_by_name,
        )
    }
}

#[derive(Debug)]
struct PendingExampleValidation {
    rules: Vec<RuleRef>,
    matches: Vec<Vec<String>>,
    not_matches: Vec<Vec<String>>,
    location: Option<ErrorLocation>,
}

fn parse_pattern(items: Vec<RuleValue>) -> Result<Vec<PatternToken>> {
    let tokens: Vec<PatternToken> = items
        .into_iter()
        .map(parse_pattern_token)
        .collect::<Result<_>>()?;
    if tokens.is_empty() {
        Err(Error::InvalidPattern("pattern cannot be empty".to_string()))
    } else {
        Ok(tokens)
    }
}

fn parse_pattern_token(value: RuleValue) -> Result<PatternToken> {
    match value {
        RuleValue::Str(s) => Ok(PatternToken::Single(s)),
        RuleValue::List(list) => {
            let tokens: Vec<String> = list
                .into_iter()
                .map(|item| match item {
                    RuleValue::Str(s) => Ok(s),
                    other => Err(Error::InvalidPattern(format!(
                        "pattern alternative must be a string (got {})",
                        other.type_name()
                    ))),
                })
                .collect::<Result<_>>()?;

            match tokens.as_slice() {
                [] => Err(Error::InvalidPattern(
                    "pattern alternatives cannot be empty".to_string(),
                )),
                [single] => Ok(PatternToken::Single(single.clone())),
                _ => Ok(PatternToken::Alts(tokens)),
            }
        }
        other => Err(Error::InvalidPattern(format!(
            "pattern element must be a string or list of strings (got {})",
            other.type_name()
        ))),
    }
}

fn parse_examples(examples: Vec<RuleValue>) -> Result<Vec<Vec<String>>> {
    examples.into_iter().map(parse_example).collect()
}

fn parse_literal_absolute_path(raw: &str) -> Result<AbsolutePathBuf> {
    if !Path::new(raw).is_absolute() {
        return Err(Error::InvalidRule(format!(
            "host_executable paths must be absolute (got {raw})"
        )));
    }

    AbsolutePathBuf::try_from(raw.to_string())
        .map_err(|error| Error::InvalidRule(format!("invalid absolute path `{raw}`: {error}")))
}

fn validate_host_executable_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::InvalidRule(
            "host_executable name cannot be empty".to_string(),
        ));
    }

    let path = Path::new(name);
    if path.components().count() != 1
        || path.file_name().and_then(|value| value.to_str()) != Some(name)
    {
        return Err(Error::InvalidRule(format!(
            "host_executable name must be a bare executable name (got {name})"
        )));
    }

    Ok(())
}

fn parse_network_rule_decision(raw: &str) -> Result<Decision> {
    match raw {
        "deny" => Ok(Decision::Forbidden),
        other => Decision::parse(other),
    }
}

fn attach_validation_location(error: Error, location: Option<ErrorLocation>) -> Error {
    match location {
        Some(location) => error.with_location(location),
        None => error,
    }
}

fn parse_example(value: RuleValue) -> Result<Vec<String>> {
    match value {
        RuleValue::Str(raw) => parse_string_example(&raw),
        RuleValue::List(list) => parse_list_example(list),
        other => Err(Error::InvalidExample(format!(
            "example must be a string or list of strings (got {})",
            other.type_name()
        ))),
    }
}

fn parse_string_example(raw: &str) -> Result<Vec<String>> {
    let tokens = shlex::split(raw).ok_or_else(|| {
        Error::InvalidExample("example string has invalid shell syntax".to_string())
    })?;

    if tokens.is_empty() {
        Err(Error::InvalidExample(
            "example cannot be an empty string".to_string(),
        ))
    } else {
        Ok(tokens)
    }
}

fn parse_list_example(list: Vec<RuleValue>) -> Result<Vec<String>> {
    let tokens: Vec<String> = list
        .into_iter()
        .map(|value| match value {
            RuleValue::Str(s) => Ok(s),
            other => Err(Error::InvalidExample(format!(
                "example tokens must be strings (got {})",
                other.type_name()
            ))),
        })
        .collect::<Result<_>>()?;

    if tokens.is_empty() {
        Err(Error::InvalidExample(
            "example cannot be an empty list".to_string(),
        ))
    } else {
        Ok(tokens)
    }
}
