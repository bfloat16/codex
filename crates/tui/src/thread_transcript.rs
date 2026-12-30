//! Render persisted thread turns into history-cell building blocks.

use std::sync::Arc;
use std::time::Duration;

use crate::app_server_approval_conversions::file_update_changes_to_display;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::HistoryHydrationScope;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::new_active_exec_command;
use crate::exec_command::split_command_string;
use crate::git_action_directives::parse_assistant_markdown;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::HistoryCell;
use crate::history_cell::McpInvocation;
use crate::history_cell::PlainHistoryCell;
use crate::history_cell::PrefixedWrappedHistoryCell;
use crate::history_cell::ReasoningSummaryCell;
use crate::history_cell::SubagentCallEntry;
use crate::history_cell::SubagentCell;
use crate::history_cell::UserHistoryCell;
use crate::history_cell::new_active_mcp_tool_call;
use crate::history_cell::new_image_generation_call;
use crate::history_cell::new_patch_apply_failure;
use crate::history_cell::new_patch_events;
use crate::history_cell::new_reasoning_summary_block;
use crate::history_cell::new_view_image_tool_call;
use crate::history_cell::new_web_search_call;
use crate::history_cell::split_reasoning_summary_parts;
use crate::inline_visualization::InlineVisualizationContext;
use crate::legacy_core::config::Config;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadItem;
use codex_protocol::ThreadId;
use codex_protocol::items::UserMessageItem;
use codex_utils_absolute_path::AbsolutePathBuf;
use ratatui::style::Stylize as _;

pub(crate) type TranscriptCells = Vec<Arc<dyn HistoryCell>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RawReasoningVisibility {
    Hidden,
    Visible,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum TranscriptSurface {
    Chat,
    FullTranscript,
}

/// Use the same reasoning projection for streamed completions, replay and older pages.
/// Some providers mirror the same text in both fields; never concatenate them.
pub(crate) fn reasoning_cell(
    summary: Vec<String>,
    content: Vec<String>,
    visibility: RawReasoningVisibility,
    surface: TranscriptSurface,
    cwd: &std::path::Path,
) -> Option<Box<dyn HistoryCell>> {
    if surface == TranscriptSurface::Chat && visibility == RawReasoningVisibility::Hidden {
        return (!summary.is_empty()).then(|| new_reasoning_summary_block(summary, cwd));
    }
    let (header, text) = if visibility == RawReasoningVisibility::Visible
        && content.iter().any(|part| !part.trim().is_empty())
    {
        ("Reasoning".to_string(), content.join("\n\n"))
    } else {
        split_reasoning_summary_parts(&summary)
    };
    if text.trim().is_empty() {
        return None;
    }
    Some(Box::new(ReasoningSummaryCell::new(
        header, text, cwd, /*transcript_only*/ false,
    )))
}

pub(crate) async fn load_session_transcript(
    app_server: &mut AppServerSession,
    thread_id: ThreadId,
    raw_reasoning_visibility: RawReasoningVisibility,
    config: Option<&Config>,
) -> std::io::Result<TranscriptCells> {
    let mut thread = app_server
        .thread_read(thread_id, /*include_turns*/ false)
        .await
        .map_err(std::io::Error::other)?;
    app_server
        .hydrate_initial_thread_history(
            &mut thread,
            /*turn_cursor*/ None,
            /*item_cursor*/ None,
            /*config*/ None,
            /*local_settings*/ None,
            HistoryHydrationScope::Complete,
        )
        .await
        .map_err(std::io::Error::other)?;
    Ok(thread_to_transcript_cells(
        thread,
        raw_reasoning_visibility,
        config,
    ))
}

pub(crate) fn thread_to_transcript_cells(
    thread: Thread,
    raw_reasoning_visibility: RawReasoningVisibility,
    config: Option<&Config>,
) -> TranscriptCells {
    let cwd = thread.cwd;
    let thread_id = ThreadId::from_string(&thread.id).ok();
    let mut cells = thread_turn_items_to_transcript_cells(
        thread_id,
        &cwd,
        thread.turns.into_iter().flat_map(|turn| {
            let turn_id = turn.id;
            turn.items
                .into_iter()
                .map(move |item| (Some(turn_id.clone()), item))
        }),
        raw_reasoning_visibility,
        TranscriptSurface::FullTranscript,
        config,
    );
    if cells.is_empty() {
        cells.push(Arc::new(PlainHistoryCell::new(vec![
            "No transcript content available".italic().dim().into(),
        ])));
    }
    cells
}

pub(crate) fn thread_items_to_transcript_cells(
    thread_id: Option<ThreadId>,
    cwd: &AbsolutePathBuf,
    items: impl IntoIterator<Item = ThreadItem>,
    raw_reasoning_visibility: RawReasoningVisibility,
    config: Option<&Config>,
) -> TranscriptCells {
    thread_turn_items_to_transcript_cells(
        thread_id,
        cwd,
        items.into_iter().map(|item| (None, item)),
        raw_reasoning_visibility,
        TranscriptSurface::FullTranscript,
        config,
    )
}

pub(crate) fn thread_turn_items_to_transcript_cells(
    thread_id: Option<ThreadId>,
    cwd: &AbsolutePathBuf,
    items: impl IntoIterator<Item = (Option<String>, ThreadItem)>,
    raw_reasoning_visibility: RawReasoningVisibility,
    surface: TranscriptSurface,
    config: Option<&Config>,
) -> TranscriptCells {
    let inline_visualization_context = config.and_then(|config| {
        thread_id.and_then(|thread_id| InlineVisualizationContext::from_config(config, thread_id))
    });
    let mut cells: TranscriptCells = Vec::new();
    let mut seen_user_turns: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (turn_id, item) in items {
        match item {
            ThreadItem::UserMessage {
                id,
                client_id,
                content,
            } => {
                // The first prompt in a turn binds to the turn's checkpoint (`turn_id`);
                // subsequent steered prompts bind to their own `UserMessage.id` checkpoint.
                let checkpoint_id = match turn_id {
                    Some(tid) if seen_user_turns.insert(tid.clone()) => Some(tid),
                    Some(_) => Some(id.clone()),
                    None => None,
                };
                let item = UserMessageItem {
                    id,
                    client_id,
                    content: content
                        .into_iter()
                        .map(codex_app_server_protocol::UserInput::into_core)
                        .collect(),
                };
                cells.push(Arc::new(UserHistoryCell {
                    message: item.message(),
                    text_elements: item.text_elements(),
                    local_image_paths: item.local_image_paths(),
                    remote_image_urls: item.image_urls(),
                    local_audio_paths: item.local_audio_paths(),
                    remote_audio_urls: item.audio_urls(),
                    turn_id: checkpoint_id,
                }));
            }
            ThreadItem::AgentMessage { text, .. } => {
                let parsed = parse_assistant_markdown(&text, cwd.as_path());
                if !parsed.visible_markdown.trim().is_empty() {
                    cells.push(Arc::new(AgentMarkdownCell::new_with_inline_visualizations(
                        parsed.visible_markdown,
                        cwd.as_path(),
                        inline_visualization_context.clone(),
                    )));
                }
            }
            ThreadItem::FunctionCallOutput {
                name,
                namespace,
                output,
                ..
            } => {
                if let Some((source_thread_id, prompt)) =
                    crate::dynamic_tools::parse_delegated_tool_output(
                        &name,
                        namespace.as_deref(),
                        &output,
                    )
                {
                    cells.push(Arc::new(PrefixedWrappedHistoryCell::new(
                        format!("Sent by Codex from task {source_thread_id}\n{prompt}"),
                        "• ".dim(),
                        "  ",
                    )));
                }
            }
            ThreadItem::Plan { text, .. } => {
                if !text.trim().is_empty() {
                    cells.push(Arc::new(crate::history_cell::new_proposed_plan(
                        text,
                        cwd.as_path(),
                    )));
                }
            }
            ThreadItem::Reasoning {
                summary, content, ..
            } => {
                if let Some(cell) = reasoning_cell(
                    summary,
                    content,
                    raw_reasoning_visibility,
                    surface,
                    cwd.as_path(),
                ) {
                    cells.push(cell.into());
                }
            }
            ThreadItem::CommandExecution {
                id,
                command,
                source,
                status,
                command_actions,
                aggregated_output,
                exit_code,
                duration_ms,
                ..
            } => {
                if source
                    == codex_app_server_protocol::CommandExecutionSource::UnifiedExecInteraction
                {
                    continue;
                }
                let mut cell = new_active_exec_command(
                    id.clone(),
                    split_command_string(&command),
                    command_actions
                        .into_iter()
                        .map(codex_app_server_protocol::CommandAction::into_core)
                        .collect(),
                    source,
                    /*animations_enabled*/ false,
                );
                if status != codex_app_server_protocol::CommandExecutionStatus::InProgress {
                    let exit_code =
                        if status == codex_app_server_protocol::CommandExecutionStatus::Completed {
                            exit_code.unwrap_or_default()
                        } else {
                            exit_code.filter(|code| *code != 0).unwrap_or(1)
                        };
                    let duration = Duration::from_millis(
                        u64::try_from(duration_ms.unwrap_or_default().max(0)).unwrap_or_default(),
                    );
                    let completed = cell.complete_call(
                        &id,
                        CommandOutput::new(exit_code, aggregated_output.unwrap_or_default()),
                        duration,
                    );
                    debug_assert!(completed, "projected exec cell should contain {id}");
                }
                cells.push(Arc::new(cell));
            }
            ThreadItem::FileChange {
                changes, status, ..
            } => {
                cells.extend(
                    new_patch_events(file_update_changes_to_display(changes), cwd.as_path())
                        .into_iter()
                        .map(|cell| Arc::new(cell) as Arc<dyn HistoryCell>),
                );
                if status == codex_app_server_protocol::PatchApplyStatus::Failed {
                    cells.push(Arc::new(new_patch_apply_failure(String::new())));
                }
            }
            ThreadItem::WebSearch(item) => {
                cells.push(Arc::new(new_web_search_call(
                    item.id,
                    item.query,
                    item.action
                        .unwrap_or(codex_app_server_protocol::WebSearchAction::Other),
                )));
            }
            ThreadItem::ImageView { path, .. } => {
                cells.push(Arc::new(new_view_image_tool_call(path, cwd.as_path())));
            }
            ThreadItem::ImageGeneration(item) => {
                cells.push(Arc::new(new_image_generation_call(
                    item.id,
                    &item.status,
                    item.revised_prompt,
                    item.saved_path,
                )));
            }
            ThreadItem::McpToolCall {
                id,
                server,
                tool,
                status,
                arguments,
                result,
                error,
                duration_ms,
                ..
            } => {
                let mut cell = new_active_mcp_tool_call(
                    id,
                    McpInvocation {
                        server,
                        tool,
                        arguments: Some(arguments),
                    },
                    /*animations_enabled*/ false,
                );
                if status != codex_app_server_protocol::McpToolCallStatus::InProgress {
                    let duration = Duration::from_millis(
                        u64::try_from(duration_ms.unwrap_or_default().max(0)).unwrap_or_default(),
                    );
                    let call_result = match (result, error) {
                        (_, Some(error)) => Err(error.message),
                        (Some(result), None) => {
                            let result = *result;
                            Ok(codex_protocol::mcp::CallToolResult {
                                content: result.content,
                                structured_content: result.structured_content,
                                is_error: Some(
                                    status == codex_app_server_protocol::McpToolCallStatus::Failed,
                                ),
                                meta: None,
                            })
                        }
                        (None, None) => Err("MCP tool call completed without a result".to_string()),
                    };
                    cell.complete(duration, call_result);
                }
                cells.push(Arc::new(cell));
            }
            ThreadItem::SubagentToolCall {
                id,
                tool,
                status,
                agent_id,
                agent_type,
                description,
                run_in_background: is_background,
                prompt,
                recent_activities,
                last_activity,
                result_preview,
                error,
                tool_use_count,
                total_tokens,
                duration_ms,
                ..
            } => {
                let now = std::time::Instant::now();
                let entry = SubagentCallEntry {
                    item_id: id,
                    tool,
                    agent_id,
                    agent_type: agent_type.unwrap_or_else(|| "general-purpose".to_string()),
                    description: description.unwrap_or_default(),
                    status,
                    is_background,
                    tool_use_count,
                    total_tokens,
                    duration_ms,
                    last_activity: last_activity.or_else(|| recent_activities.last().cloned()),
                    recent_activities,
                    prompt,
                    result_preview,
                    error,
                    started_at: now,
                    completed_at: (status
                        != codex_app_server_protocol::SubagentToolCallStatus::InProgress)
                        .then_some(now),
                };
                cells.push(Arc::new(SubagentCell::new(
                    entry, /*animations_enabled*/ false,
                    /*background_tasks_enabled*/ false,
                )));
            }
            other => {
                if let Some(cell) = fallback_transcript_cell(&other) {
                    cells.push(Arc::new(cell));
                }
            }
        }
    }
    cells
}

fn fallback_transcript_cell(item: &ThreadItem) -> Option<PlainHistoryCell> {
    let lines = match item {
        ThreadItem::HookPrompt { fragments, .. } => fragments
            .iter()
            .map(|fragment| {
                vec![
                    "hook prompt: ".dim(),
                    fragment.text.trim().to_string().into(),
                ]
                .into()
            })
            .collect::<Vec<_>>(),
        ThreadItem::DynamicToolCall {
            namespace,
            tool,
            status,
            ..
        } => {
            let name = namespace
                .as_ref()
                .map(|namespace| format!("{namespace}/{tool}"))
                .unwrap_or_else(|| tool.clone());
            vec![format!("tool: {name} · {status:?}").dim().into()]
        }
        ThreadItem::EnteredReviewMode { review, .. } => {
            vec![vec!["review started: ".dim(), review.clone().into()].into()]
        }
        ThreadItem::ExitedReviewMode { review, .. } => {
            vec![vec!["review finished: ".dim(), review.clone().into()].into()]
        }
        ThreadItem::ContextCompaction { .. } => {
            vec!["context compacted".dim().into()]
        }
        ThreadItem::CommandExecution { .. }
        | ThreadItem::FileChange { .. }
        | ThreadItem::McpToolCall { .. }
        | ThreadItem::SubagentToolCall { .. }
        | ThreadItem::WebSearch(_)
        | ThreadItem::ImageView { .. }
        | ThreadItem::ImageGeneration(_)
        | ThreadItem::UserMessage { .. }
        | ThreadItem::AgentMessage { .. }
        | ThreadItem::FunctionCallOutput { .. }
        | ThreadItem::Plan { .. }
        | ThreadItem::Reasoning { .. }
        | ThreadItem::Sleep(_) => return None,
    };
    (!lines.is_empty()).then(|| PlainHistoryCell::new(lines))
}
