use super::*;
use pretty_assertions::assert_eq;

#[test]
fn call_tool_result_includes_thread_id_in_structured_content() {
    let thread_id = ThreadId::new();
    let result = create_call_tool_result_with_thread_id(
        thread_id,
        "done".to_string(),
        /*is_error*/ None,
    );
    assert_eq!(
        result.structured_content,
        Some(json!({
            "threadId": thread_id,
            "content": "done",
        }))
    );
}
