use super::*;
use pretty_assertions::assert_eq;

#[test]
fn classifies_extended_sqlite_codes() {
    assert_eq!(classify_sqlite_code("5"), "busy");
    assert_eq!(classify_sqlite_code("6"), "locked");
    assert_eq!(classify_sqlite_code("2067"), "constraint");
}
