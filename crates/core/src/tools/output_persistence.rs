//! Session-scoped disk persistence and per-turn aggregate budgeting for large tool outputs.
//!
//! Aligns Codex tool output handling with Claude Code's `toolResultStorage.ts`:
//! - Oversized shell and tool outputs are persisted losslessly (up to 64 MiB) under
//!   `<codex_home>/tmp/tasks/<session>/tool-results/<call_id>.{txt,json}` instead of
//!   being destructively truncated in memory.
//! - The model receives a compact `<persisted-output>` block containing the original
//!   byte size, full file path, and a newline-aligned 2 KiB preview (preserving any
//!   leading tool metadata header such as `Wall time:` / `Process exited with code`).
//! - Parallel tool outputs in a single turn share a 200K-char aggregate budget; when
//!   exceeded, the largest fresh outputs in that batch are persisted before being
//!   recorded into conversation history (preserving prompt-cache immutability).

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;

use codex_history::ResponseItemEnvelope;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ResponseItem;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_output_truncation::persisted::BASH_MAX_OUTPUT_LENGTH_ENV;
use codex_utils_output_truncation::persisted::DEFAULT_MAX_TOOL_RESULT_CHARS;
use codex_utils_output_truncation::persisted::MAX_MCP_RESULT_SIZE_CHARS_OVERRIDE;
use codex_utils_output_truncation::persisted::MAX_PERSISTED_TOOL_RESULT_BYTES;
use codex_utils_output_truncation::persisted::MAX_TOOL_RESULTS_PER_MESSAGE_CHARS;
use codex_utils_output_truncation::persisted::PREVIEW_SIZE_BYTES;
use codex_utils_output_truncation::persisted::empty_tool_result_message;
use codex_utils_output_truncation::persisted::fit_persisted_output_message;
use codex_utils_output_truncation::persisted::is_persisted_output_text;
use codex_utils_output_truncation::persisted::resolve_bash_max_output_chars;
use codex_utils_string::take_bytes_at_char_boundary;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tracing::warn;

use crate::unified_exec::disk_output::create_private_dir_all;
use crate::unified_exec::disk_output::open_private_new_output_file;
use crate::unified_exec::disk_output::sanitize_path_component;

/// Subdirectory holding persisted tool outputs for a session.
pub(crate) const TOOL_RESULTS_SUBDIR: &str = "tool-results";

const OUTPUT_HEADER_SEPARATOR: &str = "\nOutput:\n";
const OUTPUT_HEADER_EMPTY_SUFFIX: &str = "\nOutput:";

/// Metadata returned when a tool output has been persisted to disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PersistedToolOutput {
    pub(crate) path: PathBuf,
    pub(crate) original_size: u64,
    /// Pre-captured preview snippet (at most `PREVIEW_SIZE_BYTES` + small margin) so callers
    /// like `McpToolOutput` do not re-serialize huge payloads to build the preview.
    pub(crate) preview_source: String,
}

/// Returns `<codex_home>/tmp/tasks/<safe_session>/tool-results`.
pub(crate) fn tool_results_dir(codex_home: &Path, session_id: &str) -> PathBuf {
    let safe_session = sanitize_path_component(session_id, /*max_len*/ 64);
    codex_home
        .join("tmp")
        .join("tasks")
        .join(safe_session)
        .join(TOOL_RESULTS_SUBDIR)
}

/// Returns `<codex_home>/tmp/tasks/<safe_session>/tool-results/<unique_call_id>.{txt,json}`.
///
/// Appends a deterministic 64-bit FNV-1a hash suffix whenever `call_id` is truncated or
/// contains sanitized characters so distinct `call_id`s never collide on disk.
pub(crate) fn tool_result_path(
    codex_home: &Path,
    session_id: &str,
    call_id: &str,
    is_json: bool,
) -> PathBuf {
    let safe_call_id = unique_safe_call_id(call_id);
    let ext = if is_json { "json" } else { "txt" };
    tool_results_dir(codex_home, session_id).join(format!("{safe_call_id}.{ext}"))
}

fn unique_safe_call_id(call_id: &str) -> String {
    const MAX_PLAIN_LEN: usize = 48;
    let is_plain_safe = !call_id.is_empty()
        && call_id.len() <= MAX_PLAIN_LEN
        && call_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
    if is_plain_safe {
        return call_id.to_string();
    }
    let prefix = sanitize_path_component(call_id, /*max_len*/ 32);
    let hash = fnv1a_64(call_id.as_bytes());
    format!("{prefix}-{hash:016x}")
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Resolves the inline byte budget for shell commands (`exec_command` / `write_stdin`).
///
/// When `BASH_MAX_OUTPUT_LENGTH` is explicitly configured in the environment (up to
/// `BASH_MAX_OUTPUT_UPPER_LIMIT_CHARS`), it takes precedence over the default model
/// truncation policy unless the caller passed an explicit smaller `max_output_tokens`.
pub(crate) fn exec_command_inline_byte_budget(
    truncation_policy: TruncationPolicy,
    max_output_tokens: Option<usize>,
) -> usize {
    let env_raw = std::env::var(BASH_MAX_OUTPUT_LENGTH_ENV).ok();
    let has_explicit_env = env_raw
        .as_deref()
        .map(str::trim)
        .is_some_and(|raw| raw.parse::<usize>().is_ok_and(|value| value > 0));
    let bash_limit = resolve_bash_max_output_chars(env_raw.as_deref());
    let policy_bytes = truncation_policy.byte_budget();
    if let Some(tokens) = max_output_tokens {
        TruncationPolicy::Tokens(tokens)
            .byte_budget()
            .min(policy_bytes)
    } else if has_explicit_env {
        bash_limit
    } else {
        bash_limit.min(policy_bytes)
    }
}

/// Resolves the inline byte threshold for an MCP tool result.
pub(crate) fn mcp_tool_inline_byte_budget(
    truncation_policy: TruncationPolicy,
    explicit_output_token_limit: Option<usize>,
) -> usize {
    if let Some(limit) = explicit_output_token_limit {
        TruncationPolicy::Tokens(limit)
            .byte_budget()
            .min(MAX_MCP_RESULT_SIZE_CHARS_OVERRIDE)
    } else {
        DEFAULT_MAX_TOOL_RESULT_CHARS.min(truncation_policy.byte_budget())
    }
}

/// Persists an existing non-empty task output file into `tool-results/<call_id>.txt`.
///
/// Uses a zero-copy hardlink when the file fits within `MAX_PERSISTED_TOOL_RESULT_BYTES`,
/// falling back to a private `create_new` copy (capped at 64 MiB). Returns `None` if the
/// source file is missing or 0 bytes so callers can fall back to in-memory text persistence.
pub(crate) async fn persist_disk_file_to_tool_results(
    codex_home: &Path,
    session_id: &str,
    call_id: &str,
    src_path: &Path,
) -> Option<PersistedToolOutput> {
    let metadata = match tokio::fs::metadata(src_path).await {
        Ok(meta) => meta,
        Err(err) => {
            warn!(path = %src_path.display(), %err, "failed to stat task output file for persistence");
            return None;
        }
    };
    let original_size = metadata.len();
    if original_size == 0 {
        return None;
    }

    let dir = tool_results_dir(codex_home, session_id);
    if let Err(err) = create_private_dir_all(&dir).await {
        warn!(path = %dir.display(), %err, "failed to create tool-results directory");
        return None;
    }

    let dest = tool_result_path(codex_home, session_id, call_id, /*is_json*/ false);
    if original_size <= MAX_PERSISTED_TOOL_RESULT_BYTES {
        match tokio::fs::hard_link(src_path, &dest).await {
            Ok(()) => {
                let preview_source = read_preview_prefix(&dest).await;
                return Some(PersistedToolOutput {
                    path: dest,
                    original_size,
                    preview_source,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let preview_source = read_preview_prefix(&dest).await;
                return Some(PersistedToolOutput {
                    path: dest,
                    original_size,
                    preview_source,
                });
            }
            Err(_) => {
                // Cross-device or unsupported filesystem: fall through to private copy.
            }
        }
    }

    match copy_prefix_to_private_file(src_path, &dest, MAX_PERSISTED_TOOL_RESULT_BYTES).await {
        Ok(()) => {
            let preview_source = read_preview_prefix(&dest).await;
            Some(PersistedToolOutput {
                path: dest,
                original_size,
                preview_source,
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let preview_source = read_preview_prefix(&dest).await;
            Some(PersistedToolOutput {
                path: dest,
                original_size,
                preview_source,
            })
        }
        Err(err) => {
            warn!(
                src = %src_path.display(),
                dest = %dest.display(),
                %err,
                "failed to copy task output file into tool-results"
            );
            None
        }
    }
}

/// Persists raw UTF-8 tool output text into `tool-results/<call_id>.{txt,json}`.
pub(crate) async fn persist_text_to_tool_results(
    codex_home: &Path,
    session_id: &str,
    call_id: &str,
    content: &str,
    is_json: bool,
) -> Option<PersistedToolOutput> {
    let dir = tool_results_dir(codex_home, session_id);
    if let Err(err) = create_private_dir_all(&dir).await {
        warn!(path = %dir.display(), %err, "failed to create tool-results directory");
        return None;
    }

    let dest = tool_result_path(codex_home, session_id, call_id, is_json);
    let original_size = content.len() as u64;
    let write_slice = if original_size > MAX_PERSISTED_TOOL_RESULT_BYTES {
        take_bytes_at_char_boundary(content, MAX_PERSISTED_TOOL_RESULT_BYTES as usize)
    } else {
        content
    };
    let preview_source =
        take_bytes_at_char_boundary(content, PREVIEW_SIZE_BYTES.saturating_add(/*margin*/ 512))
            .to_string();

    match open_private_new_output_file(&dest).await {
        Ok(mut file) => {
            if let Err(err) = file.write_all(write_slice.as_bytes()).await {
                warn!(path = %dest.display(), %err, "failed to write persisted tool result");
                let _ = tokio::fs::remove_file(&dest).await;
                return None;
            }
            let _ = file.flush().await;
            Some(PersistedToolOutput {
                path: dest,
                original_size,
                preview_source,
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Some(PersistedToolOutput {
            path: dest,
            original_size,
            preview_source,
        }),
        Err(err) => {
            warn!(path = %dest.display(), %err, "failed to create persisted tool result file");
            None
        }
    }
}

/// Enforces empty-output protection, per-tool persistence, and the 200K-char per-turn
/// aggregate budget across all tool outputs drained in a single turn.
pub(crate) async fn apply_tool_result_persistence_for_turn_batch(
    codex_home: &Path,
    session_id: &str,
    envelopes: &mut [ResponseItemEnvelope],
    tool_names: &HashMap<String, String>,
    truncation_policy: TruncationPolicy,
) {
    apply_tool_result_persistence_for_turn_batch_with_limits(
        codex_home,
        session_id,
        envelopes,
        tool_names,
        truncation_policy,
        DEFAULT_MAX_TOOL_RESULT_CHARS.min((truncation_policy * 1.2).byte_budget()),
        MAX_TOOL_RESULTS_PER_MESSAGE_CHARS,
    )
    .await;
}

pub(crate) async fn apply_tool_result_persistence_for_turn_batch_with_limits(
    codex_home: &Path,
    session_id: &str,
    envelopes: &mut [ResponseItemEnvelope],
    tool_names: &HashMap<String, String>,
    truncation_policy: TruncationPolicy,
    default_per_tool_threshold: usize,
    per_turn_aggregate_limit: usize,
) {
    // Pass 1: empty-result guard + per-tool persistence for oversized text results.
    let mut aggregate_candidates: Vec<(usize, usize)> = Vec::new();
    let mut aggregate_bytes: usize = 0;

    for (idx, envelope) in envelopes.iter_mut().enumerate() {
        let fallback_token_limit = envelope
            .metadata
            .as_ref()
            .and_then(|meta| meta.fallback_token_limit_override);
        let Some((call_id, payload)) = tool_output_parts_mut(&mut envelope.item) else {
            continue;
        };
        let Some(extracted) = extract_text_only_content(&payload.body) else {
            // Skip payloads containing images, audio, or encrypted blocks.
            continue;
        };
        if is_persisted_output_text(&extracted.text) {
            aggregate_bytes = aggregate_bytes.saturating_add(extracted.text.len());
            continue;
        }

        let tool_name = tool_names
            .get(call_id.as_str())
            .map(String::as_str)
            .unwrap_or("tool");
        let (header, body) = split_output_header(&extracted.text);

        // Guard empty successful tool results so models never see blank tool_result blocks.
        if body.trim().is_empty()
            && payload.success != Some(false)
            && !matches!(tool_name, "exec_command" | "write_stdin")
        {
            let marker = empty_tool_result_message(tool_name);
            let replacement = match header {
                Some(header) => format!("{header}{OUTPUT_HEADER_SEPARATOR}{marker}"),
                None => marker,
            };
            aggregate_bytes = aggregate_bytes.saturating_add(replacement.len());
            payload.body = FunctionCallOutputBody::Text(replacement);
            continue;
        }

        let effective_threshold =
            effective_item_threshold(tool_name, default_per_tool_threshold, fallback_token_limit);
        let max_model_bytes = effective_model_budget(truncation_policy, fallback_token_limit);

        if body.len() > effective_threshold {
            let (content_to_save, is_json) = serialize_for_persistence(&payload.body, body);
            if let Some(persisted) = persist_text_to_tool_results(
                codex_home,
                session_id,
                &call_id,
                &content_to_save,
                is_json,
            )
            .await
            {
                let header_overhead = header
                    .map(|h| h.len().saturating_add(OUTPUT_HEADER_SEPARATOR.len()))
                    .unwrap_or(0);
                let notice_budget = max_model_bytes.saturating_sub(header_overhead);
                if let Some(notice) = fit_persisted_output_message(
                    &persisted.path.display().to_string(),
                    persisted.original_size,
                    body,
                    notice_budget,
                ) {
                    let replacement = match header {
                        Some(header) => format!("{header}{OUTPUT_HEADER_SEPARATOR}{notice}"),
                        None => notice,
                    };
                    aggregate_bytes = aggregate_bytes.saturating_add(replacement.len());
                    payload.body = FunctionCallOutputBody::Text(replacement);
                    continue;
                }
            }
        }

        aggregate_bytes = aggregate_bytes.saturating_add(extracted.text.len());
        aggregate_candidates.push((idx, body.len()));
    }

    // Pass 2: per-turn aggregate budget across parallel tool outputs.
    if aggregate_bytes <= per_turn_aggregate_limit {
        return;
    }

    aggregate_candidates.sort_by_key(|&(_, size)| std::cmp::Reverse(size));
    let mut remaining = aggregate_bytes;
    for (idx, body_size) in aggregate_candidates {
        if remaining <= per_turn_aggregate_limit {
            break;
        }
        // Replacing a tiny result with a ~2 KiB `<persisted-output>` block would only bloat context.
        if body_size <= PREVIEW_SIZE_BYTES + 256 {
            break;
        }
        let fallback_token_limit = envelopes[idx]
            .metadata
            .as_ref()
            .and_then(|meta| meta.fallback_token_limit_override);
        let Some((call_id, payload)) = tool_output_parts_mut(&mut envelopes[idx].item) else {
            continue;
        };
        let Some(extracted) = extract_text_only_content(&payload.body) else {
            continue;
        };
        if is_persisted_output_text(&extracted.text) {
            continue;
        }
        let (header, body) = split_output_header(&extracted.text);
        let (content_to_save, is_json) = serialize_for_persistence(&payload.body, body);
        let max_model_bytes = effective_model_budget(truncation_policy, fallback_token_limit);
        let header_overhead = header
            .map(|h| h.len().saturating_add(OUTPUT_HEADER_SEPARATOR.len()))
            .unwrap_or(0);
        let notice_budget = max_model_bytes.saturating_sub(header_overhead);

        let Some(persisted) = persist_text_to_tool_results(
            codex_home,
            session_id,
            &call_id,
            &content_to_save,
            is_json,
        )
        .await
        else {
            continue;
        };
        let Some(notice) = fit_persisted_output_message(
            &persisted.path.display().to_string(),
            persisted.original_size,
            body,
            notice_budget,
        ) else {
            continue;
        };
        let replacement = match header {
            Some(header) => format!("{header}{OUTPUT_HEADER_SEPARATOR}{notice}"),
            None => notice,
        };
        if replacement.len() >= extracted.text.len() {
            continue;
        }

        remaining = remaining
            .saturating_sub(extracted.text.len())
            .saturating_add(replacement.len());
        payload.body = FunctionCallOutputBody::Text(replacement);
    }
}

fn effective_item_threshold(
    tool_name: &str,
    default_per_tool_threshold: usize,
    fallback_token_limit: Option<usize>,
) -> usize {
    if matches!(tool_name, "exec_command" | "write_stdin") {
        // Shell tools already apply their own exact `BASH_MAX_OUTPUT_LENGTH` / `max_output_tokens`
        // threshold; honor explicit overrides so Pass 1 does not clobber `BASH_MAX_OUTPUT_LENGTH`.
        if let Some(tokens) = fallback_token_limit {
            return TruncationPolicy::Tokens(tokens)
                .byte_budget()
                .max(default_per_tool_threshold);
        }
        return default_per_tool_threshold;
    }
    if let Some(tokens) = fallback_token_limit {
        return TruncationPolicy::Tokens(tokens)
            .byte_budget()
            .min(MAX_MCP_RESULT_SIZE_CHARS_OVERRIDE)
            .max(default_per_tool_threshold);
    }
    default_per_tool_threshold
}

fn effective_model_budget(
    truncation_policy: TruncationPolicy,
    fallback_token_limit: Option<usize>,
) -> usize {
    let base = (truncation_policy * 1.2).byte_budget();
    match fallback_token_limit {
        Some(tokens) => base.max(TruncationPolicy::Tokens(tokens).byte_budget()),
        None => base,
    }
}

fn split_output_header(text: &str) -> (Option<&str>, &str) {
    if let Some((header, body)) = text.split_once(OUTPUT_HEADER_SEPARATOR) {
        return (Some(header), body);
    }
    if let Some(header) = text.strip_suffix(OUTPUT_HEADER_EMPTY_SUFFIX) {
        return (Some(header), "");
    }
    (None, text)
}

/// Returns `(serialized_content, is_json)`. Only writes `.json` when `serialized_content`
/// is guaranteed valid JSON.
fn serialize_for_persistence(body: &FunctionCallOutputBody, stripped_body: &str) -> (String, bool) {
    if let FunctionCallOutputBody::ContentItems(items) = body {
        let non_header_texts: Vec<&str> = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| match item {
                FunctionCallOutputContentItem::InputText { text } => {
                    if i == 0 && text.ends_with(OUTPUT_HEADER_EMPTY_SUFFIX) {
                        None
                    } else {
                        Some(text.as_str())
                    }
                }
                FunctionCallOutputContentItem::InputImage { .. }
                | FunctionCallOutputContentItem::InputAudio { .. }
                | FunctionCallOutputContentItem::EncryptedContent { .. } => None,
            })
            .collect();
        if non_header_texts.len() > 1
            && let Ok(json) = serde_json::to_string_pretty(&non_header_texts)
        {
            return (json, true);
        }
        return (non_header_texts.join("\n"), false);
    }
    (stripped_body.to_string(), false)
}

pub(crate) struct ExtractedTextContent {
    pub(crate) text: String,
    pub(crate) is_json: bool,
}

fn tool_output_parts_mut(
    item: &mut ResponseItem,
) -> Option<(String, &mut FunctionCallOutputPayload)> {
    match item {
        ResponseItem::FunctionCallOutput {
            call_id: Some(call_id),
            output,
            ..
        } => Some((call_id.clone(), output)),
        ResponseItem::CustomToolCallOutput {
            call_id, output, ..
        } => Some((call_id.clone(), output)),
        _ => None,
    }
}

/// Extracts text from a `FunctionCallOutputBody`, returning `None` if any non-text
/// media block (image, audio, encrypted content) is present.
pub(crate) fn extract_text_only_content(
    body: &FunctionCallOutputBody,
) -> Option<ExtractedTextContent> {
    match body {
        FunctionCallOutputBody::Text(text) => Some(ExtractedTextContent {
            text: text.clone(),
            is_json: false,
        }),
        FunctionCallOutputBody::ContentItems(items) => {
            let mut segments = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    FunctionCallOutputContentItem::InputText { text } => {
                        segments.push(text.as_str());
                    }
                    FunctionCallOutputContentItem::InputImage { .. }
                    | FunctionCallOutputContentItem::InputAudio { .. }
                    | FunctionCallOutputContentItem::EncryptedContent { .. } => return None,
                }
            }
            let non_header_count = segments
                .iter()
                .enumerate()
                .filter(|(i, s)| !(*i == 0 && s.ends_with(OUTPUT_HEADER_EMPTY_SUFFIX)))
                .count();
            Some(ExtractedTextContent {
                text: segments.join("\n"),
                is_json: non_header_count > 1,
            })
        }
    }
}

async fn read_preview_prefix(path: &Path) -> String {
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return String::new();
    };
    let mut buf = vec![0u8; PREVIEW_SIZE_BYTES.saturating_add(/*margin*/ 512)];
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]).await {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    buf.truncate(total);
    String::from_utf8_lossy(&buf).into_owned()
}

async fn copy_prefix_to_private_file(
    src_path: &Path,
    dest_path: &Path,
    max_bytes: u64,
) -> std::io::Result<()> {
    let mut src = tokio::fs::File::open(src_path).await?;
    let mut dst = open_private_new_output_file(dest_path).await?;
    let result: std::io::Result<()> = async {
        let mut remaining = max_bytes;
        let mut buf = vec![0u8; 64 * 1024];
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = src.read(&mut buf[..to_read]).await?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await?;
            remaining = remaining.saturating_sub(n as u64);
        }
        dst.flush().await
    }
    .await;
    if result.is_err() {
        drop(dst);
        let _ = tokio::fs::remove_file(dest_path).await;
    }
    result
}

#[cfg(test)]
#[path = "../../test/tools/output_persistence_tests.rs"]
mod tests;
