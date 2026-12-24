use super::RemoteControlEnrollmentRecord;
use super::StateRuntime;
use super::test_support::unique_temp_dir;
use crate::migrations::STATE_MIGRATOR;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use sqlx::migrate::Migrator;
use std::borrow::Cow;

#[tokio::test]
async fn remote_control_enrollment_round_trips_by_target_and_account() {
    let codex_home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(codex_home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("initialize runtime");

    runtime
        .upsert_remote_control_enrollment(&RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-a".to_string(),
            app_server_client_name: Some("desktop-client".to_string()),
            server_id: "srv_e_first".to_string(),
            environment_id: "env_first".to_string(),
            server_name: "first-server".to_string(),
            remote_control_enabled: Some(false),
        })
        .await
        .expect("insert first enrollment");
    runtime
        .upsert_remote_control_enrollment(&RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-b".to_string(),
            app_server_client_name: Some("desktop-client".to_string()),
            server_id: "srv_e_second".to_string(),
            environment_id: "env_second".to_string(),
            server_name: "second-server".to_string(),
            remote_control_enabled: Some(true),
        })
        .await
        .expect("insert second enrollment");

    assert_eq!(
        runtime
            .get_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-a",
                Some("desktop-client"),
            )
            .await
            .expect("load first enrollment"),
        Some(RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-a".to_string(),
            app_server_client_name: Some("desktop-client".to_string()),
            server_id: "srv_e_first".to_string(),
            environment_id: "env_first".to_string(),
            server_name: "first-server".to_string(),
            remote_control_enabled: Some(false),
        })
    );
    assert_eq!(
        runtime
            .get_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-missing",
                Some("desktop-client"),
            )
            .await
            .expect("load missing enrollment"),
        None
    );
    assert_eq!(
        runtime
            .get_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-a",
                Some("other-client"),
            )
            .await
            .expect("load wrong client enrollment"),
        None
    );

    let _ = tokio::fs::remove_dir_all(codex_home).await;
}

#[tokio::test]
async fn delete_remote_control_enrollment_removes_only_matching_entry() {
    let codex_home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(codex_home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("initialize runtime");

    runtime
        .upsert_remote_control_enrollment(&RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-a".to_string(),
            app_server_client_name: None,
            server_id: "srv_e_first".to_string(),
            environment_id: "env_first".to_string(),
            server_name: "first-server".to_string(),
            remote_control_enabled: Some(false),
        })
        .await
        .expect("insert first enrollment");
    runtime
        .upsert_remote_control_enrollment(&RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-b".to_string(),
            app_server_client_name: None,
            server_id: "srv_e_second".to_string(),
            environment_id: "env_second".to_string(),
            server_name: "second-server".to_string(),
            remote_control_enabled: Some(true),
        })
        .await
        .expect("insert second enrollment");

    assert_eq!(
        runtime
            .delete_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-a",
                /*app_server_client_name*/ None,
            )
            .await
            .expect("delete first enrollment"),
        1
    );
    assert_eq!(
        runtime
            .get_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-a",
                /*app_server_client_name*/ None,
            )
            .await
            .expect("load deleted enrollment"),
        None
    );
    assert_eq!(
        runtime
            .get_remote_control_enrollment(
                "wss://example.com/backend-api/wham/remote/control/server",
                "account-b",
                /*app_server_client_name*/ None,
            )
            .await
            .expect("load retained enrollment"),
        Some(RemoteControlEnrollmentRecord {
            websocket_url: "wss://example.com/backend-api/wham/remote/control/server".to_string(),
            account_id: "account-b".to_string(),
            app_server_client_name: None,
            server_id: "srv_e_second".to_string(),
            environment_id: "env_second".to_string(),
            server_name: "second-server".to_string(),
            remote_control_enabled: Some(true),
        })
    );

    let _ = tokio::fs::remove_dir_all(codex_home).await;
}

#[tokio::test]
async fn migration_preserves_legacy_remote_control_preference_as_null() {
    let codex_home = unique_temp_dir();
    tokio::fs::create_dir_all(&codex_home)
        .await
        .expect("create codex home");
    let old_state_migrator = Migrator {
        migrations: Cow::Owned(
            STATE_MIGRATOR
                .migrations
                .iter()
                .filter(|migration| migration.version <= 36)
                .cloned()
                .collect(),
        ),
        ignore_missing: false,
        locking: true,
        no_tx: false,
        table_name: STATE_MIGRATOR.table_name.clone(),
        create_schemas: STATE_MIGRATOR.create_schemas.clone(),
    };
    let sqlite = crate::SqliteConfig::new_for_testing(codex_home.as_path().abs());
    let pool = sqlite
        .open_read_write_pool(&sqlite.state_db_path())
        .await
        .expect("open old state db");
    old_state_migrator
        .run(&pool)
        .await
        .expect("apply old state schema");
    sqlx::query("INSERT INTO remote_control_enrollments (websocket_url, account_id, app_server_client_name, server_id, environment_id, server_name, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
    .bind("wss://example.com/backend-api/wham/remote/control/server")
    .bind("account-a")
    .bind("desktop-client")
    .bind("srv_e_first")
    .bind("env_first")
    .bind("first-server")
    .bind(1_i64)
    .execute(&pool)
    .await
    .expect("insert legacy enrollment");
    pool.close().await;

    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(codex_home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("initialize runtime");
    let actual = runtime
        .get_remote_control_enrollment(
            "wss://example.com/backend-api/wham/remote/control/server",
            "account-a",
            Some("desktop-client"),
        )
        .await
        .expect("load migrated enrollment")
        .expect("legacy enrollment should remain");
    assert_eq!(actual.remote_control_enabled, None);

    let _ = tokio::fs::remove_dir_all(codex_home).await;
}
