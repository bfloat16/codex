use crate::context::GuardianContextMode;
use crate::context::GuardianReviewEvidence;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::ask_user_question_spec::ASK_USER_QUESTION_TOOL_NAME;
use crate::tools::handlers::ask_user_question_spec::AskUserQuestionToolArgs;
use crate::tools::handlers::ask_user_question_spec::create_ask_user_question_tool;
use crate::tools::handlers::ask_user_question_spec::validate_and_convert_ask_user_question_args;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_features::Feature;
use codex_history::RetainedContextEvent;
use codex_history::VerifiedAnswer;
use codex_history::VerifiedQuestionAnswer;
use codex_protocol::config_types::ModeKind;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputOutcome;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

pub struct AskUserQuestionHandler;

impl ToolExecutor<ToolInvocation> for AskUserQuestionHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(ASK_USER_QUESTION_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        create_ask_user_question_tool()
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl AskUserQuestionHandler {
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn crate::tools::context::ToolOutput>, FunctionCallError> {
        let ToolInvocation {
            session,
            turn,
            call_id,
            payload,
            ..
        } = invocation;

        let arguments = match payload {
            ToolPayload::Function { arguments } => arguments,
            _ => {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{ASK_USER_QUESTION_TOOL_NAME} handler received unsupported payload"
                )));
            }
        };

        if turn.session_source.is_non_root_agent() {
            return Err(FunctionCallError::RespondToModel(format!(
                "{ASK_USER_QUESTION_TOOL_NAME} can only be used by the root thread"
            )));
        }

        let args: AskUserQuestionToolArgs = parse_arguments(&arguments)?;
        let questions = validate_and_convert_ask_user_question_args(args)
            .map_err(FunctionCallError::RespondToModel)?;

        let mode = turn.collaboration_mode().mode;
        let request_args = RequestUserInputArgs {
            questions: questions.clone(),
            is_blocking: true,
            is_plan_mode: mode == ModeKind::Plan,
            auto_resolution_ms: None,
        };

        let accepted = session
            .request_user_input(turn.as_ref(), call_id.clone(), request_args)
            .await
            .ok_or_else(|| {
                FunctionCallError::RespondToModel(format!(
                    "{ASK_USER_QUESTION_TOOL_NAME} was cancelled before receiving a response"
                ))
            })?;

        let response = accepted.response;
        match response.outcome {
            RequestUserInputOutcome::Cancelled => Ok(boxed_tool_output(
                FunctionToolOutput::from_text(
                    "The user declined to answer the questions. STOP what you are doing and wait for the user to tell you how to proceed."
                        .to_string(),
                    /*success*/ Some(false),
                ),
            )),
            RequestUserInputOutcome::ChatAboutThis => {
                let summary = format_partial_answers_summary(&questions, &response);
                let message = format!(
                    "The user doesn't want to proceed with this tool use. To tell you how to proceed, the user said:\n\
The user wants to clarify these questions.\n\
This means they may have additional information, context or questions for you.\n\
Take their response into account and then reformulate the questions if appropriate.\n\
Start by asking them what they would like to clarify.\n\n\
Questions asked:\n{summary}"
                );
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    message,
                    /*success*/ Some(false),
                )))
            }
            RequestUserInputOutcome::SkipInterview => {
                let summary = format_partial_answers_summary(&questions, &response);
                let message = format!(
                    "The user doesn't want to proceed with this tool use. To tell you how to proceed, the user said:\n\
The user has indicated they have provided enough answers for the plan interview.\n\
Stop asking clarifying questions and proceed to finish the plan with the information you have.\n\n\
Questions asked and answers provided:\n{summary}"
                );
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    message,
                    /*success*/ Some(false),
                )))
            }
            RequestUserInputOutcome::Submitted => {
                if turn.config.features.enabled(Feature::GuardianApproval) {
                    session
                        .services
                        .thread_extension_data
                        .get_or_init(GuardianReviewEvidence::default)
                        .record_user_input(&call_id, &questions, &response);
                }
                if turn.config.features.enabled(Feature::GuardianApproval)
                    && session.guardian_context_mode == GuardianContextMode::ThreadOwned
                {
                    let user_input = collect_verified_answers(&questions, &response);
                    if !user_input.is_empty() {
                        session
                            .record_retained_context(RetainedContextEvent::VerifiedAnswer {
                                answer: VerifiedAnswer {
                                    turn_id: turn.sub_id.clone(),
                                    call_id,
                                    questions: user_input,
                                },
                                acceptance_order: accepted.acceptance_order,
                            })
                            .await;
                    }
                }

                let content = format_submitted_answers(&questions, &response);
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    content,
                    /*success*/ Some(true),
                )))
            }
        }
    }
}

fn normalized_answer_entries(answer: &RequestUserInputAnswer) -> (Vec<String>, Option<String>) {
    let mut values = Vec::new();
    let mut notes = answer
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string);

    for entry in &answer.answers {
        if let Some(legacy_note) = entry.strip_prefix("user_note: ") {
            let trimmed = legacy_note.trim();
            if !trimmed.is_empty() && notes.is_none() {
                notes = Some(trimmed.to_string());
            }
        } else {
            let trimmed = entry.trim();
            if !trimmed.is_empty() {
                values.push(trimmed.to_string());
            }
        }
    }

    (values, notes)
}

fn format_submitted_answers(
    questions: &[RequestUserInputQuestion],
    response: &RequestUserInputResponse,
) -> String {
    let mut rendered_entries = Vec::new();
    let mut skipped_questions = Vec::new();

    for question in questions {
        let Some(answer) = response.answers.get(&question.id) else {
            skipped_questions.push(format!("\"{}\"", question.question));
            continue;
        };
        let (values, notes) = normalized_answer_entries(answer);
        if values.is_empty() && notes.is_none() {
            skipped_questions.push(format!("\"{}\"", question.question));
            continue;
        }
        let joined = values.join(", ");
        let mut parts = vec![format!("\"{}\"=\"{joined}\"", question.question)];

        if values.len() == 1
            && let Some(preview) = question
                .options
                .iter()
                .flatten()
                .find(|option| option.label == values[0])
                .and_then(|option| option.preview.as_deref())
                .map(str::trim)
                .filter(|preview| !preview.is_empty())
        {
            parts.push(format!("selected preview:\n{preview}"));
        }

        if let Some(notes) = notes {
            parts.push(format!("user notes: {notes}"));
        }

        rendered_entries.push(parts.join(" "));
    }

    if rendered_entries.is_empty() {
        return "User did not provide answers to your questions. Continue using your best judgment or ask again if clarification is strictly required."
            .to_string();
    }

    let skipped_suffix = if skipped_questions.is_empty() {
        String::new()
    } else {
        format!(
            " Skipped/unanswered questions (use your best judgment without re-asking unless strictly blocked): {}.",
            skipped_questions.join(", ")
        )
    };

    format!(
        "User has answered your questions: {}.{skipped_suffix} You can now continue with the user's answers in mind.",
        rendered_entries.join(", ")
    )
}

fn format_partial_answers_summary(
    questions: &[RequestUserInputQuestion],
    response: &RequestUserInputResponse,
) -> String {
    questions
        .iter()
        .map(|question| {
            let formatted = response
                .answers
                .get(&question.id)
                .map(normalized_answer_entries)
                .and_then(|(values, notes)| match (values.is_empty(), notes) {
                    (false, Some(notes)) => Some(format!("{} (notes: {notes})", values.join(", "))),
                    (false, None) => Some(values.join(", ")),
                    (true, Some(notes)) => Some(notes),
                    (true, None) => None,
                })
                .unwrap_or_else(|| "(No answer provided)".to_string());
            format!("- \"{}\"\n  Answer: {formatted}", question.question)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn collect_verified_answers(
    questions: &[RequestUserInputQuestion],
    response: &RequestUserInputResponse,
) -> Vec<VerifiedQuestionAnswer> {
    questions
        .iter()
        .filter_map(|question| {
            let answer = response.answers.get(&question.id)?;
            let (mut values, notes) = normalized_answer_entries(answer);
            if let Some(notes) = notes {
                values.push(format!("user notes: {notes}"));
            }
            if values.is_empty() {
                return None;
            }
            let mut question_text = question.question.clone();
            for option in question
                .options
                .iter()
                .flatten()
                .filter(|option| values.contains(&option.label))
            {
                question_text.push_str(&format!("\n{}: {}", option.label, option.description));
            }
            Some(VerifiedQuestionAnswer {
                question: question_text,
                answer: values.join("\n"),
            })
        })
        .collect()
}

impl CoreToolRuntime for AskUserQuestionHandler {
    fn is_builtin_control_tool(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "../../../test/tools/handlers/ask_user_question_tests.rs"]
mod tests;
