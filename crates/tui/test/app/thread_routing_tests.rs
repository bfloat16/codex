use super::*;
use codex_protocol::models::ActivePermissionProfile;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_WORKSPACE;

async fn config_with_workspace_profile() -> Config {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .harness_overrides(ConfigOverrides {
            default_permissions: Some(BUILT_IN_PERMISSION_PROFILE_WORKSPACE.to_string()),
            ..ConfigOverrides::default()
        })
        .build()
        .await
        .expect("config should build")
}

#[tokio::test]
async fn turn_permissions_use_active_profile_when_available() {
    let config = config_with_workspace_profile().await;
    let active_permission_profile = config.permissions.active_permission_profile();

    assert_eq!(
        App::turn_permissions_override_from_config(
            &config,
            active_permission_profile.as_ref(),
            /*runtime_permission_profile_override*/ None,
        ),
        TurnPermissionsOverride::ActiveProfile(ActivePermissionProfile::new(
            BUILT_IN_PERMISSION_PROFILE_WORKSPACE
        ))
    );
}

#[tokio::test]
async fn turn_permissions_preserve_server_snapshot_without_local_override() {
    let mut config = config_with_workspace_profile().await;
    config
        .permissions
        .set_permission_profile(PermissionProfile::read_only())
        .expect("read-only profile should be allowed");

    assert_eq!(
        App::turn_permissions_override_from_config(
            &config, /*active_permission_profile*/ None,
            /*runtime_permission_profile_override*/ None,
        ),
        TurnPermissionsOverride::Preserve
    );
}

#[tokio::test]
async fn turn_permissions_send_legacy_sandbox_for_local_override() {
    let mut config = config_with_workspace_profile().await;
    let permission_profile = PermissionProfile::workspace_write();
    config
        .permissions
        .set_permission_profile(permission_profile.clone())
        .expect("workspace profile should be allowed");
    let effective_permission_profile = config.permissions.effective_permission_profile();

    assert_eq!(
        App::turn_permissions_override_from_config(
            &config,
            /*active_permission_profile*/ None,
            Some(&permission_profile),
        ),
        TurnPermissionsOverride::LegacySandbox(effective_permission_profile)
    );
}
