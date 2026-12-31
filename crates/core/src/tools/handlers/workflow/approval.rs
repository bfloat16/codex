use std::sync::Arc;

use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_protocol::config_types::ModeKind;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::WarningEvent;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputOutcome;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_utils_string::truncate_middle_chars;
use codex_workflows::Meta;

const RUN_ONCE: &str = "Run once";
const COST_WARNING: &str =
    "Workflows can start multiple agents. Each agent uses tokens and may increase costs.";

struct WorkflowCostWarningShown;

pub(crate) fn check_policy(
    turn: &TurnContext,
    name: Option<&str>,
    meta: &Meta,
) -> Result<(), FunctionCallError> {
    let policy = &turn.config.workflows;
    if !crate::tools::spec_plan::workflows_enabled(turn) {
        return Err(FunctionCallError::RespondToModel(
            "Workflows are disabled.".into(),
        ));
    }
    if policy.named_only && name.is_none() {
        return Err(FunctionCallError::RespondToModel(
            "Only saved workflows invoked by name are allowed.".into(),
        ));
    }
    // Inline code controls its own metadata. Only a saved script's lookup name
    // can grant access, but either name can trigger a denial.
    let denied = policy.deny.iter().any(|blocked| {
        blocked.eq_ignore_ascii_case(&meta.name)
            || name.is_some_and(|saved| blocked.eq_ignore_ascii_case(saved))
    });
    let allowed = policy.allow.is_empty()
        || name.is_some_and(|saved| policy.allow.iter().any(|entry| entry == saved));
    if denied || !allowed {
        return Err(FunctionCallError::RespondToModel(
            "Workflow blocked by the configured workflow access policy.".into(),
        ));
    }

    Ok(())
}

pub(crate) async fn authorize(
    session: &Arc<Session>,
    turn: &Arc<TurnContext>,
    call_id: &str,
    name: Option<&str>,
    script: &str,
    meta: &Meta,
) -> Result<(), FunctionCallError> {
    check_policy(turn, name, meta)?;
    let policy = &turn.config.workflows;
    if policy.require_approval {
        // Workflow scripts use the same granular prompt category as skill scripts.
        let can_ask = match turn.approval_policy() {
            AskForApproval::Never => false,
            AskForApproval::Granular(config) => config.allows_skill_approval(),
            AskForApproval::OnRequest | AskForApproval::UnlessTrusted => true,
        };
        if !can_ask {
            return Err(FunctionCallError::RespondToModel(
                "Workflow requires approval, but the current approval policy forbids prompting."
                    .into(),
            ));
        }
    }

    let first_use = session
        .services
        .thread_extension_data
        .insert(WorkflowCostWarningShown)
        .is_none();
    if !policy.require_approval {
        if first_use {
            session
                .send_event(
                    turn,
                    EventMsg::Warning(WarningEvent {
                        message: COST_WARNING.into(),
                    }),
                )
                .await;
        }
        return Ok(());
    }

    let saved = name.map(|name| format!(" ({name}.js)")).unwrap_or_default();
    let mut question = format!("Run workflow {:?}{saved}? {}", meta.name, meta.description);
    if first_use {
        question.push('\n');
        question.push_str(COST_WARNING);
    }
    let mut phases = String::from("**Declared phases**\n\n");
    if meta.phases.is_empty() {
        phases.push_str("No phases declared.");
    }
    for (index, phase) in meta.phases.iter().enumerate() {
        let number = index + 1;
        phases.push_str(&format!("    {number}. {}", phase.title));
        if let Some(model) = &phase.model {
            phases.push_str(&format!(" [{model}]"));
        }
        if let Some(detail) = &phase.detail {
            phases.push_str(" - ");
            phases.push_str(detail);
        }
        phases.push('\n');
    }
    // Indent each source line so embedded Markdown cannot end the code block.
    let mut source = String::from("**Script preview**\n\n");
    for line in truncate_middle_chars(script, /*max_bytes*/ 4096).lines() {
        source.push_str("    ");
        source.push_str(&line.replace(char::is_control, " "));
        source.push('\n');
    }
    let args = RequestUserInputArgs {
        questions: vec![RequestUserInputQuestion {
            id: call_id.to_owned(),
            header: "Workflow".into(),
            question,
            is_other: false,
            is_secret: false,
            multi_select: false,
            options: Some(vec![
                RequestUserInputQuestionOption {
                    label: "Deny".into(),
                    description: "Review phases and decline this run.".into(),
                    preview: Some(truncate_middle_chars(&phases, /*max_bytes*/ 1024)),
                },
                RequestUserInputQuestionOption {
                    label: RUN_ONCE.into(),
                    description: "Review the script and approve this run only.".into(),
                    preview: Some(source),
                },
            ]),
        }],
        is_blocking: true,
        is_plan_mode: turn.mode() == ModeKind::Plan,
        auto_resolution_ms: None,
    };
    if let Some(accepted) = session
        .request_user_input(turn, call_id.to_owned(), args)
        .await
        && accepted.response.outcome == RequestUserInputOutcome::Submitted
        && let Some(answer) = accepted.response.answers.get(call_id)
        && answer.answers == [RUN_ONCE]
    {
        return Ok(());
    }
    Err(FunctionCallError::RespondToModel(
        "Workflow was not approved. Do not retry without user authorization.".into(),
    ))
}
