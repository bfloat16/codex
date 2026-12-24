use super::apply_capability_denies_to_paths;
use super::gather_candidates;
use crate::token::LocalSid;
use anyhow::anyhow;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::fs;

#[test]
fn gathers_path_entries_by_list_separator() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir_a = tmp.path().join("Tools");
    let dir_b = tmp.path().join("Bin");
    let dir_space = tmp.path().join("Program Files");
    fs::create_dir_all(&dir_a).expect("dir a");
    fs::create_dir_all(&dir_b).expect("dir b");
    fs::create_dir_all(&dir_space).expect("dir space");

    let mut env_map = HashMap::new();
    env_map.insert(
        "PATH".to_string(),
        format!(
            "{};{};{}",
            dir_a.display(),
            dir_b.display(),
            dir_space.display()
        ),
    );

    let candidates = gather_candidates(tmp.path(), &env_map);
    let canon_a = dir_a.canonicalize().expect("canon a");
    let canon_b = dir_b.canonicalize().expect("canon b");
    let canon_space = dir_space.canonicalize().expect("canon space");

    assert!(candidates.contains(&canon_a));
    assert!(candidates.contains(&canon_b));
    assert!(candidates.contains(&canon_space));
}

#[test]
fn deny_ace_failure_is_propagated_after_other_paths_are_attempted() {
    let failed_path = std::path::PathBuf::from(r"C:\failed");
    let successful_path = std::path::PathBuf::from(r"C:\protected");
    let flagged = vec![failed_path.clone(), successful_path];
    let active_sids = vec![LocalSid::from_string("S-1-1-0").expect("world SID")];
    let mut attempted = Vec::new();

    let error =
        apply_capability_denies_to_paths(&flagged, &[], &active_sids, None, |path, _sid| {
            attempted.push(path.to_path_buf());
            if path == failed_path {
                Err(anyhow!("access denied"))
            } else {
                Ok(true)
            }
        })
        .expect_err("a failed deny ACE must fail preflight");

    assert_eq!(attempted, flagged);
    assert!(error.to_string().contains(r"C:\failed"));
}
