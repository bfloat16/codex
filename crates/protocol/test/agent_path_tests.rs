use super::AgentPath;
use pretty_assertions::assert_eq;

#[test]
fn root_has_expected_name() {
    let root = AgentPath::root();
    assert_eq!(root.as_str(), AgentPath::ROOT);
    assert_eq!(root.name(), "root");
    assert!(root.is_root());
}

#[test]
fn morpheus_has_expected_name() {
    let morpheus = AgentPath::morpheus();
    assert_eq!(morpheus.as_str(), AgentPath::MORPHEUS);
    assert_eq!(morpheus.name(), "morpheus");
    assert!(!morpheus.is_root());
}

#[test]
fn join_builds_child_paths() {
    let root = AgentPath::root();
    let child = root.join("researcher").expect("child path");
    assert_eq!(child.as_str(), "/root/researcher");
    assert_eq!(child.name(), "researcher");
}

#[test]
fn resolve_supports_relative_and_absolute_references() {
    let current = AgentPath::try_from("/root/researcher").expect("path");
    assert_eq!(
        current.resolve("worker").expect("relative path"),
        AgentPath::try_from("/root/researcher/worker").expect("path")
    );
    assert_eq!(
        current.resolve("/root/other").expect("absolute path"),
        AgentPath::try_from("/root/other").expect("path")
    );
}

#[test]
fn invalid_names_and_paths_are_rejected() {
    assert_eq!(
        AgentPath::root().join("BadName"),
        Err("agent_name must use only lowercase letters, digits, and underscores".to_string())
    );
    assert_eq!(
        AgentPath::try_from("/not-root"),
        Err("absolute agent paths must start with `/root` or be `/morpheus`".to_string())
    );
    assert_eq!(
        AgentPath::root().resolve("../sibling"),
        Err("agent_name `..` is reserved".to_string())
    );
}
