use super::*;
use crate::error_code::INVALID_REQUEST_ERROR_CODE;
use codex_config::ConfigRequirements;
use codex_config::Constrained;
use codex_config::ConstrainedWithSource;
use codex_config::types::WindowsSandboxModeToml;

#[test]
fn resolve_allowed_windows_sandbox_setup_mode_rejects_disallowed_mode() {
    let requirements = ConfigRequirements {
        windows_sandbox_mode: ConstrainedWithSource::new(
            Constrained::allow_only(Some(WindowsSandboxModeToml::Elevated)),
            /*source*/ None,
        ),
        ..Default::default()
    };

    let err = resolve_allowed_windows_sandbox_setup_mode(
        &requirements,
        WindowsSandboxSetupMode::Unelevated,
    )
    .expect_err("unelevated setup should be rejected");

    assert_eq!(err.code, INVALID_REQUEST_ERROR_CODE);
    assert!(
        err.message.contains("invalid Windows sandbox setup mode"),
        "{err:?}"
    );
}

#[test]
fn determine_windows_sandbox_readiness_reports_not_configured_when_disabled() {
    let response = determine_windows_sandbox_readiness_from_state(
        WindowsSandboxLevel::Disabled,
        /*sandbox_setup_is_complete*/ false,
    );

    assert_eq!(response.status, WindowsSandboxReadiness::NotConfigured);
}

#[test]
fn determine_windows_sandbox_readiness_reports_ready_for_unelevated_mode() {
    let response = determine_windows_sandbox_readiness_from_state(
        WindowsSandboxLevel::RestrictedToken,
        /*sandbox_setup_is_complete*/ false,
    );

    assert_eq!(response.status, WindowsSandboxReadiness::Ready);
}

#[test]
fn determine_windows_sandbox_readiness_reports_ready_for_complete_elevated_mode() {
    let response = determine_windows_sandbox_readiness_from_state(
        WindowsSandboxLevel::Elevated,
        /*sandbox_setup_is_complete*/ true,
    );

    assert_eq!(response.status, WindowsSandboxReadiness::Ready);
}

#[test]
fn determine_windows_sandbox_readiness_reports_update_required_when_elevated_setup_is_stale() {
    let response = determine_windows_sandbox_readiness_from_state(
        WindowsSandboxLevel::Elevated,
        /*sandbox_setup_is_complete*/ false,
    );

    assert_eq!(response.status, WindowsSandboxReadiness::UpdateRequired);
}
