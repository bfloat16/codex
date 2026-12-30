use super::ReasoningStream;
use crate::history_cell::HistoryCell;
use pretty_assertions::assert_eq;
use std::path::Path;

#[test]
fn reasoning_preview_and_completion_select_one_source_per_item() {
    let mut stream = ReasoningStream::default();
    let cwd = Path::new(".");
    let lines = |cell: crate::history_cell::ReasoningCell| {
        cell.transcript_lines(/*width*/ 64)
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
    };
    stream.for_item("first").summary.push_str("Summary");
    assert_eq!(lines(stream.preview(cwd).unwrap()), ["∴ Summary"]);
    stream.for_item("first").content.push_str("Partial");
    assert_eq!(lines(stream.preview(cwd).unwrap()), ["∴ Partial"]);
    let done = vec!["Complete".to_string()];
    assert_eq!(
        lines(stream.finish("first", &done, &done, cwd).unwrap()),
        ["∴ Complete"]
    );
    stream.for_item("second").summary.push_str("Delta only");
    assert_eq!(
        lines(stream.finish("second", &[], &[], cwd).unwrap()),
        ["∴ Delta only"]
    );
    stream.for_item("third").content.push_str("Interrupted");
    assert!(stream.finish("fourth", &[], &[], cwd).is_none());
}
