use super::plan_deny_read_acl_paths;
use pretty_assertions::assert_eq;
use std::collections::HashSet;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn plan_preserves_missing_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let missing = tmp.path().join("future-secret.env");

    assert_eq!(
        plan_deny_read_acl_paths(std::slice::from_ref(&missing)),
        vec![missing]
    );
}

#[test]
fn plan_includes_existing_canonical_targets() {
    let tmp = TempDir::new().expect("tempdir");
    let existing = tmp.path().join("secret.env");
    std::fs::write(&existing, "secret").expect("write secret");

    let planned: HashSet<PathBuf> = plan_deny_read_acl_paths(std::slice::from_ref(&existing))
        .into_iter()
        .collect();
    let expected: HashSet<PathBuf> = [
        existing.clone(),
        dunce::canonicalize(&existing).expect("canonical path"),
    ]
    .into_iter()
    .collect();

    assert_eq!(planned, expected);
}
