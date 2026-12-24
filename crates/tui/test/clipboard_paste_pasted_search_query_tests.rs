use super::*;

#[test]
fn collapses_whitespace() {
    assert_eq!(
        normalize_pasted_search_query("  alpha\n\tbeta\r\n gamma  "),
        Some(String::from("alpha beta gamma"))
    );
}
