use super::*;
use crate::chatwidget::ActiveToolDisplay;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::new_active_exec_command;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::new_reasoning_summary_block;
use crate::keymap::RuntimeKeymap;
use codex_app_server_protocol::CommandExecutionSource;
use pretty_assertions::assert_eq;
use std::path::Path;
use std::time::Duration;

const AREA: Rect = Rect::new(
    /*x*/ 0, /*y*/ 0, /*width*/ 64, /*height*/ 24,
);

fn command(id: &str) -> Arc<dyn HistoryCell> {
    let mut cell = new_active_exec_command(
        id.into(),
        vec!["echo".into(), id.into()],
        vec![],
        CommandExecutionSource::Agent,
        /*animations_enabled*/ false,
    );
    assert!(cell.complete_call(
        id,
        CommandOutput::new(/*exit_code*/ 0, String::new()),
        Duration::ZERO
    ));
    Arc::new(cell)
}

fn reasoning(text: &str) -> Arc<dyn HistoryCell> {
    new_reasoning_summary_block(vec![text.into()], Path::new(".")).into()
}

fn draw(view: &mut ConversationViewport) -> String {
    let mut buf = Buffer::empty(AREA);
    view.render(AREA, &mut buf);
    buf.content()
        .chunks(usize::from(AREA.width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

#[test]
fn replay_and_live_append_group_across_transcript_only_reasoning() {
    let mut cells = vec![reasoning("Before the first batch")];
    for batch in 0..4 {
        for call in 0..4 {
            cells.push(command(&format!("{batch}-{call}")));
        }
        cells.push(reasoning("Internal summary"));
    }
    cells.push(Arc::new(AgentMarkdownCell::new(
        "Progress update".into(),
        Path::new("."),
    )));
    cells.push(command("next"));
    cells.push(reasoning("**Heading**\n\nVisible summary"));
    cells.push(command("last"));
    let mut view = ConversationViewport::new(
        vec![],
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    for cell in &cells {
        view.push_cell(cell.clone());
    }
    let live = draw(&mut view);
    insta::assert_snapshot!(live);
    view.replace_cells(cells.clone());
    assert_eq!(draw(&mut view), live);
    assert_eq!(view.tool_group_at(/*index*/ 18), Some(1..21));
    assert!(!view.cells()[5].transcript_lines(AREA.width).is_empty());
    view.set_render_mode(HistoryRenderMode::Raw);
    let raw = draw(&mut view);
    cells.retain(|cell| !cell.is_transcript_only());
    view.replace_cells(cells);
    assert_eq!(draw(&mut view), raw);
}

#[test]
fn inserted_hidden_reasoning_preserves_click_targets_and_live_preview() {
    let mut view = ConversationViewport::new(
        vec![command("one"), command("two")],
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    let collapsed = draw(&mut view);
    view.insert_cells(/*index*/ 1, vec![reasoning("Hidden")], AREA.width);
    view.push_cell(reasoning("Also hidden"));
    assert_eq!(draw(&mut view), collapsed);
    let top = Position::new(/*x*/ 2, /*y*/ 0);
    assert!(view.handle_left_click(AREA, top));
    insta::assert_snapshot!(draw(&mut view));
    assert!(view.handle_left_click(AREA, top));
    assert_eq!(draw(&mut view), collapsed);
    let next = command("three");
    view.sync_live_tail(
        AREA.width,
        /*active_key*/ None,
        ActiveToolGroupState {
            accepting_content: true,
            ..Default::default()
        },
        |width| {
            Some(ActiveCellDisplay {
                lines: vec![],
                auxiliary_lines: vec![],
                tool: Some(ActiveToolDisplay {
                    activity: next.tool_activity().unwrap(),
                    previews: Vec::new(),
                    detail_lines: next.tool_group_detail_lines(width),
                    is_stream_continuation: false,
                }),
            })
        },
    );
    assert_eq!(view.synthetic_live_tool_group_index(), None);
    assert!(draw(&mut view).starts_with("  Ran 3 shell commands"));
}

#[test]
fn paged_reasoning_respects_visibility_and_uses_one_copy() {
    use crate::thread_transcript::RawReasoningVisibility;
    use crate::thread_transcript::TranscriptSurface;
    use crate::thread_transcript::thread_turn_items_to_transcript_cells;
    use codex_app_server_protocol::ThreadItem;
    use codex_utils_absolute_path::AbsolutePathBuf;

    let cwd = AbsolutePathBuf::current_dir().unwrap();
    let project = |visibility, surface| {
        let entries = [
            (vec!["Plain summary"], vec![]),
            (vec!["Mirrored text"], vec!["Mirrored text"]),
            (vec![], vec!["Raw only"]),
            (vec!["Summary"], vec!["Detailed text"]),
        ];
        thread_turn_items_to_transcript_cells(
            /*thread_id*/ None,
            &cwd,
            entries
                .into_iter()
                .enumerate()
                .map(|(index, (summary, content))| {
                    (
                        None,
                        ThreadItem::Reasoning {
                            id: index.to_string(),
                            summary: summary.into_iter().map(String::from).collect(),
                            content: content.into_iter().map(String::from).collect(),
                        },
                    )
                }),
            visibility,
            surface,
            /*config*/ None,
        )
    };
    let compact = project(RawReasoningVisibility::Hidden, TranscriptSurface::Chat);
    let full = project(
        RawReasoningVisibility::Hidden,
        TranscriptSurface::FullTranscript,
    );
    let transcript = |cells: &[Arc<dyn HistoryCell>]| {
        cells
            .iter()
            .flat_map(|cell| cell.transcript_lines(AREA.width))
            .collect::<Vec<_>>()
    };
    assert_eq!(transcript(&compact), transcript(&full));
    let mut view = ConversationViewport::new(
        compact,
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    assert_eq!(draw(&mut view), "");
    view.replace_cells(project(
        RawReasoningVisibility::Visible,
        TranscriptSurface::Chat,
    ));
    insta::assert_snapshot!(draw(&mut view));
}
