use super::Payload;
use super::SETUP_VERSION;
use super::WRITE_ROOT_ALLOW_MASK;
use super::convert_string_sid_to_sid;
use super::workspace_write_cap_sids_for_path;
use codex_otel::StatsigMetricsSettings;
use codex_windows_sandbox::ensure_allow_mask_aces;
use codex_windows_sandbox::ensure_allow_write_aces;
use codex_windows_sandbox::load_or_create_cap_sids;
use codex_windows_sandbox::path_mask_allows;
use codex_windows_sandbox::path_write_aces_need_refresh;
use codex_windows_sandbox::workspace_write_cap_sid_for_root;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;
use windows_sys::Win32::Foundation::HLOCAL;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Storage::FileSystem::FILE_DELETE_CHILD;

fn payload_json() -> serde_json::Value {
    json!({
        "version": SETUP_VERSION,
        "offline_username": "CodexSandboxOffline",
        "online_username": "CodexSandboxOnline",
        "codex_home": "C:\\codex-home",
        "command_cwd": "C:\\workspace",
        "read_roots": [],
        "write_roots": [],
        "proxy_ports": [],
        "real_user": "User",
    })
}

#[test]
fn payload_defaults_otel_absent() {
    let payload: Payload = serde_json::from_value(payload_json()).expect("payload");

    assert_eq!(payload.otel, None);
}

#[test]
fn payload_accepts_provision_only_mode() {
    let mut payload = payload_json();
    payload["mode"] = json!("provision-only");
    let payload: Payload = serde_json::from_value(payload).expect("payload");

    assert_eq!(payload.mode, super::SetupMode::ProvisionOnly);
}

#[test]
fn payload_accepts_interactive_provision_mode() {
    let mut payload = payload_json();
    payload["mode"] = json!("interactive-provision");
    let payload: Payload = serde_json::from_value(payload).expect("payload");

    assert_eq!(payload.mode, super::SetupMode::InteractiveProvision);
}

#[test]
fn payload_accepts_otel_settings() {
    let mut payload = payload_json();
    payload["otel"] = json!({
        "environment": "prod",
    });
    let payload: Payload = serde_json::from_value(payload).expect("payload");

    assert_eq!(
        payload.otel,
        Some(StatsigMetricsSettings {
            environment: "prod".to_string(),
        })
    );
}

#[test]
fn write_root_refresh_replaces_stale_delete_child_grant() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");

    let sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let psid = unsafe { convert_string_sid_to_sid(&sid).expect("convert workspace sid") };
    let stale_write_mask = WRITE_ROOT_ALLOW_MASK | FILE_DELETE_CHILD;
    let seeded = unsafe { ensure_allow_mask_aces(&workspace, &[psid], stale_write_mask) }
        .expect("seed stale write ACE");
    let needs_refresh_before =
        path_write_aces_need_refresh(&workspace, &[psid]).expect("check stale write ACE");
    let replaced =
        unsafe { ensure_allow_write_aces(&workspace, &[psid]) }.expect("replace stale write ACE");
    let needs_refresh_after =
        path_write_aces_need_refresh(&workspace, &[psid]).expect("check refreshed write ACE");
    unsafe {
        LocalFree(psid as HLOCAL);
    }

    assert_eq!(
        (seeded, needs_refresh_before, replaced, needs_refresh_after),
        (true, true, true, false)
    );
}

#[test]
fn write_root_refresh_checks_each_sid() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let other_root = temp.path().join("other-root");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&other_root).expect("create other root");

    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let other_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &other_root)
        .expect("other root sid");
    let workspace_psid =
        unsafe { convert_string_sid_to_sid(&workspace_sid).expect("convert workspace sid") };
    let other_psid =
        unsafe { convert_string_sid_to_sid(&other_sid).expect("convert other root sid") };

    let seeded = unsafe { ensure_allow_write_aces(&workspace, &[workspace_psid]) }
        .expect("seed workspace SID");
    let needs_refresh_before =
        path_write_aces_need_refresh(&workspace, &[workspace_psid, other_psid])
            .expect("check both SIDs");
    let refreshed = unsafe { ensure_allow_write_aces(&workspace, &[workspace_psid, other_psid]) }
        .expect("refresh both SIDs");
    let needs_refresh_after =
        path_write_aces_need_refresh(&workspace, &[workspace_psid, other_psid])
            .expect("recheck both SIDs");
    unsafe {
        LocalFree(workspace_psid as HLOCAL);
        LocalFree(other_psid as HLOCAL);
    }

    assert_eq!(
        (seeded, needs_refresh_before, refreshed, needs_refresh_after,),
        (true, true, true, false)
    );
}

#[test]
fn write_root_refresh_ignores_inherited_delete_child_grant() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let parent = temp.path().join("parent");
    let workspace = parent.join("workspace");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");

    let sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let psid = unsafe { convert_string_sid_to_sid(&sid).expect("convert workspace sid") };
    let seeded_explicit =
        unsafe { ensure_allow_mask_aces(&workspace, &[psid], WRITE_ROOT_ALLOW_MASK) }
            .expect("seed explicit write ACE");
    let seeded_parent = unsafe {
        ensure_allow_mask_aces(&parent, &[psid], WRITE_ROOT_ALLOW_MASK | FILE_DELETE_CHILD)
    }
    .expect("seed inherited stale write ACE");
    let has_inherited_delete_child = path_mask_allows(
        &workspace,
        &[psid],
        FILE_DELETE_CHILD,
        /*require_all_bits*/ false,
    )
    .expect("check inherited stale write ACE");
    let needs_refresh =
        path_write_aces_need_refresh(&workspace, &[psid]).expect("check inherited stale write ACE");
    let first_refresh = unsafe { ensure_allow_write_aces(&workspace, &[psid]) }
        .expect("first inherited write ACE refresh");
    let second_refresh = unsafe { ensure_allow_write_aces(&workspace, &[psid]) }
        .expect("second inherited write ACE refresh");
    unsafe {
        LocalFree(psid as HLOCAL);
    }

    assert_eq!(
        (
            seeded_explicit,
            seeded_parent,
            has_inherited_delete_child,
            needs_refresh,
            first_refresh,
            second_refresh,
        ),
        (true, true, true, false, false, false)
    );
}

#[test]
fn deny_path_under_active_root_uses_only_matching_root_sid() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let active_root = temp.path().join("active-root");
    let stale_root = temp.path().join("stale-root");
    let deny_path = active_root.join("protected");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&active_root).expect("create active root");
    fs::create_dir_all(&stale_root).expect("create stale root");
    fs::create_dir_all(&deny_path).expect("create deny path");

    let stale_sid =
        workspace_write_cap_sid_for_root(&codex_home, &workspace, &stale_root).expect("stale sid");
    let active_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &active_root)
        .expect("active sid");
    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let caps = load_or_create_cap_sids(&codex_home).expect("load caps");

    let deny_sids = workspace_write_cap_sids_for_path(
        &codex_home,
        &workspace,
        &[workspace.clone(), active_root],
        &deny_path,
    )
    .expect("deny sids");

    assert_eq!(deny_sids, vec![active_sid]);
    assert!(!deny_sids.contains(&workspace_sid));
    assert!(!deny_sids.contains(&stale_sid));
    assert!(!deny_sids.contains(&caps.workspace));
}

#[test]
fn deny_path_outside_active_roots_falls_back_to_all_active_root_sids() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let active_root = temp.path().join("active-root");
    let stale_root = temp.path().join("stale-root");
    let deny_path = temp.path().join("outside-deny");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&active_root).expect("create active root");
    fs::create_dir_all(&stale_root).expect("create stale root");
    fs::create_dir_all(&deny_path).expect("create deny path");

    let stale_sid =
        workspace_write_cap_sid_for_root(&codex_home, &workspace, &stale_root).expect("stale sid");
    let active_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &active_root)
        .expect("active sid");
    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let caps = load_or_create_cap_sids(&codex_home).expect("load caps");

    let deny_sids = workspace_write_cap_sids_for_path(
        &codex_home,
        &workspace,
        &[workspace.clone(), active_root],
        &deny_path,
    )
    .expect("deny sids");

    assert_eq!(deny_sids.len(), 2);
    assert!(deny_sids.contains(&workspace_sid));
    assert!(deny_sids.contains(&active_sid));
    assert!(!deny_sids.contains(&stale_sid));
    assert!(!deny_sids.contains(&caps.workspace));
}

#[test]
fn deny_path_includes_nested_active_root_sid() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let protected_dir = workspace.join(".codex");
    let nested_root = protected_dir.join("nested-root");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&nested_root).expect("create nested root");

    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let nested_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &nested_root)
        .expect("nested sid");

    let deny_sids = workspace_write_cap_sids_for_path(
        &codex_home,
        &workspace,
        &[workspace.clone(), nested_root],
        &protected_dir,
    )
    .expect("deny sids");

    assert_eq!(deny_sids, vec![workspace_sid, nested_sid]);
}
