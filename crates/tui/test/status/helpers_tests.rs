use super::*;
use crate::legacy_core::config::ConfigBuilder;
use codex_utils_absolute_path::test_support::PathBufExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

async fn test_config(codex_home: &TempDir, cwd: &TempDir) -> Config {
    ConfigBuilder::default()
        .codex_home(codex_home.path().to_path_buf())
        .fallback_cwd(Some(cwd.path().to_path_buf()))
        .build()
        .await
        .expect("load config")
}

#[test]
fn plan_type_display_name_remaps_display_labels() {
    let cases = [
        (PlanType::Free, "Free"),
        (PlanType::Go, "Go"),
        (PlanType::Plus, "Plus"),
        (PlanType::Pro, "Pro"),
        (PlanType::ProLite, "Pro Lite"),
        (PlanType::Team, "Business"),
        (PlanType::SelfServeBusinessUsageBased, "Business"),
        (PlanType::Business, "Enterprise"),
        (PlanType::EnterpriseCbpAutomation, "Enterprise (Automation)"),
        (PlanType::EnterpriseCbpUsageBased, "Enterprise"),
        (PlanType::Enterprise, "Enterprise"),
        (PlanType::Edu, "Edu"),
        (PlanType::Unknown, "Unknown"),
    ];

    for (plan_type, expected) in cases {
        assert_eq!(plan_type_display_name(plan_type), expected);
    }
    insta::assert_snapshot!(
        plan_type_display_name(PlanType::SelfServeBusinessProLite),
        @"Business Premium"
    );
    insta::assert_snapshot!(
        "education_plan_display_names",
        [PlanType::Edu, PlanType::EduPlus, PlanType::EduPro]
            .map(plan_type_display_name)
            .join("\n")
    );
}

#[test]
fn format_directory_display_truncates_halfwidth_sound_marks() {
    let directory = Path::new("workspace").join("ｶﾞ").join("project");
    let max_width = display_width(directory.to_string_lossy().as_ref()) - 1;
    let formatted = format_directory_display(&directory, Some(max_width));

    insta::assert_snapshot!(formatted.replace('\\', "/"), @"workspace/…/project");
}

#[tokio::test]
async fn compose_agents_summary_includes_global_agents_path() {
    let codex_home = TempDir::new().expect("temp codex home");
    let cwd = TempDir::new().expect("temp cwd");
    let global_agents_path = codex_home.path().join("global.md");
    let config = test_config(&codex_home, &cwd).await;

    assert_eq!(
        compose_agents_summary(
            &config,
            &[PathUri::from_abs_path(&global_agents_path.abs())]
        ),
        format_directory_display(&global_agents_path, /*max_width*/ None)
    );
}

#[tokio::test]
async fn compose_agents_summary_collapses_home_and_preserves_project_relative_paths() {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let codex_home = TempDir::new().expect("temp codex home");
    let cwd = TempDir::new().expect("temp cwd");
    let mut config = test_config(&codex_home, &cwd).await;
    config.cwd = home.join("workspace").join("project").abs();

    let paths = [
        home.join(".codex").join("AGENTS.md"),
        home.join("workspace").join("AGENTS.md"),
        config.cwd.join("AGENTS.md").to_path_buf(),
        config.cwd.join("nested").join("AGENTS.md").to_path_buf(),
    ]
    .map(|path| PathUri::from_abs_path(&path.abs()));

    let summary = compose_agents_summary(&config, &paths);

    insta::assert_snapshot!(
        summary.replace('\\', "/"),
        @"~/.codex/AGENTS.md, ../AGENTS.md, AGENTS.md, nested/AGENTS.md"
    );
}

#[tokio::test]
async fn compose_agents_summary_names_global_agents_override() {
    let codex_home = TempDir::new().expect("temp codex home");
    let cwd = TempDir::new().expect("temp cwd");
    let override_path = codex_home.path().join("override.md");
    let config = test_config(&codex_home, &cwd).await;

    assert_eq!(
        compose_agents_summary(&config, &[PathUri::from_abs_path(&override_path.abs())]),
        format_directory_display(&override_path, /*max_width*/ None)
    );
}

#[tokio::test]
async fn compose_agents_summary_shows_relative_native_and_full_foreign_paths() {
    let codex_home = TempDir::new().expect("temp codex home");
    let cwd = TempDir::new().expect("temp cwd");
    let config = test_config(&codex_home, &cwd).await;
    let native_source = PathUri::from_abs_path(&config.cwd.join("AGENTS.md"));
    let foreign_source = if cfg!(windows) {
        PathUri::parse("file:///remote%20workspace/AGENTS.md").expect("POSIX instruction source")
    } else {
        PathUri::parse("file:///C:/remote%20workspace/AGENTS.md")
            .expect("Windows instruction source")
    };

    let summary = compose_agents_summary(&config, &[native_source, foreign_source]);
    if cfg!(windows) {
        insta::assert_snapshot!(summary, @r"AGENTS.md, /remote workspace/AGENTS.md");
    } else {
        insta::assert_snapshot!(summary, @r"AGENTS.md, C:\remote workspace\AGENTS.md");
    }
}

#[tokio::test]
async fn compose_agents_summary_orders_global_before_project_agents() {
    let codex_home = TempDir::new().expect("temp codex home");
    let cwd = TempDir::new().expect("temp cwd");
    let global_agents_path = codex_home.path().join("global.md");
    let project_agents_path = cwd.path().join("project.md");
    let config = test_config(&codex_home, &cwd).await;

    let summary = compose_agents_summary(
        &config,
        &[
            PathUri::from_abs_path(&global_agents_path.clone().abs()),
            PathUri::from_abs_path(&project_agents_path.clone().abs()),
        ],
    );
    let mut paths = summary.split(", ");
    assert_eq!(
        paths.next(),
        Some(format_directory_display(&global_agents_path, /*max_width*/ None).as_str())
    );
    let project_path = paths.next().expect("project agents path");
    assert!(project_path.ends_with("project.md"));
    assert_eq!(paths.next(), None);
}
