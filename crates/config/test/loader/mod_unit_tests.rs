
use super::*;
#[cfg(windows)]
use std::path::Path;
use tempfile::tempdir;

#[test]
fn ensure_resolve_relative_paths_in_config_toml_preserves_all_fields() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let base_dir = tmp.path();
    let contents = r#"
# This is a field recognized by config.toml that is an AbsolutePathBuf in
# the ConfigToml struct.
model_instructions_file = "./some_file.md"

# This is a field recognized by config.toml.
model = "gpt-1000"

# This is a field not recognized by config.toml.
foo = "xyzzy"
"#;
    let user_config: TomlValue = toml::from_str(contents)?;

    let normalized_toml_value = resolve_relative_paths_in_config_toml(user_config, base_dir)?;
    let mut expected_toml_value = toml::map::Map::new();
    expected_toml_value.insert(
        "model_instructions_file".to_string(),
        TomlValue::String(
            AbsolutePathBuf::resolve_path_against_base("./some_file.md", base_dir)
                .as_path()
                .to_string_lossy()
                .to_string(),
        ),
    );
    expected_toml_value.insert(
        "model".to_string(),
        TomlValue::String("gpt-1000".to_string()),
    );
    expected_toml_value.insert("foo".to_string(), TomlValue::String("xyzzy".to_string()));
    assert_eq!(normalized_toml_value, TomlValue::Table(expected_toml_value));
    Ok(())
}

#[test]
fn legacy_managed_config_backfill_includes_read_only_sandbox_mode() -> io::Result<()> {
    let legacy = LegacyManagedConfigToml {
        approval_policy: None,
        approvals_reviewer: None,
        sandbox_mode: Some(SandboxMode::WorkspaceWrite),
    };

    assert_eq!(
        legacy_requirements_to_toml_value(legacy)?,
        TomlValue::Table(toml::map::Map::from_iter([(
            "allowed_sandbox_modes".to_string(),
            TomlValue::Array(vec![
                TomlValue::String("read-only".to_string()),
                TomlValue::String("workspace-write".to_string()),
            ]),
        )]))
    );
    Ok(())
}

#[test]
fn legacy_managed_config_backfill_allows_user_when_guardian_is_required() -> io::Result<()> {
    let legacy = LegacyManagedConfigToml {
        approval_policy: None,
        approvals_reviewer: Some(ApprovalsReviewer::AutoReview),
        sandbox_mode: None,
    };

    assert_eq!(
        legacy_requirements_to_toml_value(legacy)?,
        TomlValue::Table(toml::map::Map::from_iter([(
            "allowed_approvals_reviewers".to_string(),
            TomlValue::Array(vec![
                TomlValue::String("auto_review".to_string()),
                TomlValue::String("user".to_string()),
            ]),
        )]))
    );
    Ok(())
}

#[test]
fn legacy_managed_config_backfill_preserves_user_only_approvals_reviewer() -> io::Result<()> {
    let legacy = LegacyManagedConfigToml {
        approval_policy: None,
        approvals_reviewer: Some(ApprovalsReviewer::User),
        sandbox_mode: None,
    };

    assert_eq!(
        legacy_requirements_to_toml_value(legacy)?,
        TomlValue::Table(toml::map::Map::from_iter([(
            "allowed_approvals_reviewers".to_string(),
            TomlValue::Array(vec![TomlValue::String("user".to_string())]),
        )]))
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_system_requirements_toml_file_uses_expected_suffix() {
    let expected = windows_program_data_dir_from_known_folder()
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_PROGRAM_DATA_DIR_WINDOWS))
        .join("OpenAI")
        .join("Codex")
        .join("requirements.toml");
    assert_eq!(
        windows_system_requirements_toml_file()
            .expect("requirements.toml path")
            .as_path(),
        expected.as_path()
    );
    assert!(
        windows_system_requirements_toml_file()
            .expect("requirements.toml path")
            .as_path()
            .ends_with(Path::new("OpenAI").join("Codex").join("requirements.toml"))
    );
}

#[cfg(windows)]
#[test]
fn windows_system_config_toml_file_uses_expected_suffix() {
    let expected = windows_program_data_dir_from_known_folder()
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_PROGRAM_DATA_DIR_WINDOWS))
        .join("OpenAI")
        .join("Codex")
        .join("config.toml");
    assert_eq!(
        windows_system_config_toml_file()
            .expect("config.toml path")
            .as_path(),
        expected.as_path()
    );
    assert!(
        windows_system_config_toml_file()
            .expect("config.toml path")
            .as_path()
            .ends_with(Path::new("OpenAI").join("Codex").join("config.toml"))
    );
}
