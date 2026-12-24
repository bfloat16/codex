use super::map_requirements_toml_to_api;
use codex_app_server_protocol::AllowDenyRequirement;
use codex_app_server_protocol::AutoReviewRequirements;
use codex_app_server_protocol::BrowserUseAccessApprovalLifetime;
use codex_app_server_protocol::BrowserUseOriginPolicy;
use codex_app_server_protocol::BrowserUseRequirements;
use codex_app_server_protocol::ComputerUseMacosRequirements;
use codex_app_server_protocol::ComputerUseRequirements;
use codex_app_server_protocol::ComputerUseWindowsExeRequirement;
use codex_app_server_protocol::ComputerUseWindowsRequirements;
use codex_app_server_protocol::FeedbackRequirements;
use codex_app_server_protocol::WindowsSandboxSetupMode;
use codex_config::AllowDenyRequirementToml;
use codex_config::AutoReviewRequirementsToml;
use codex_config::BrowserUseAccessApprovalLifetimeToml;
use codex_config::BrowserUseOriginPolicyToml;
use codex_config::BrowserUseRequirementsToml;
use codex_config::ComputerUseMacosRequirementsToml;
use codex_config::ComputerUseRequirementsToml;
use codex_config::ComputerUseWindowsExeRequirementToml;
use codex_config::ComputerUseWindowsRequirementsToml;
use codex_config::ConfigRequirementsToml;
use codex_config::ModelsRequirementsToml;
use codex_config::NewThreadModelDefaultsToml;
use codex_config::WindowsRequirementsToml;
use codex_config::types::FeedbackConfigToml;
use codex_protocol::openai_models::ReasoningEffort;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

#[test]
fn requirements_api_includes_allow_managed_hooks_only() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        allow_managed_hooks_only: Some(true),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(mapped.allow_managed_hooks_only, Some(true));
    assert_eq!(mapped.hooks, None);
}

#[test]
fn requirements_api_includes_permission_default_and_allowlist() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        allowed_permission_profiles: Some(BTreeMap::from([
            ("managed-build".to_string(), false),
            ("managed-standard".to_string(), true),
        ])),
        default_permissions: Some("managed-standard".to_string()),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(
        mapped.allowed_permission_profiles,
        Some(BTreeMap::from([
            ("managed-build".to_string(), false),
            ("managed-standard".to_string(), true),
        ]))
    );
    assert_eq!(
        mapped.default_permissions,
        Some("managed-standard".to_string())
    );
}

#[test]
fn requirements_api_includes_allow_appshots() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        allow_appshots: Some(false),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(mapped.allow_appshots, Some(false));
    assert_eq!(mapped.hooks, None);
}

#[test]
fn requirements_api_includes_allow_remote_control() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        allow_remote_control: Some(false),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(mapped.allow_remote_control, Some(false));
}

#[test]
fn requirements_api_includes_model_auto_review_and_new_thread_defaults() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        auto_review: Some(AutoReviewRequirementsToml {
            required_on_models: Some(vec!["gpt-protected".to_string()]),
            ignore_rules: Some(vec!["gpt-protected".to_string()]),
        }),
        models: Some(ModelsRequirementsToml {
            new_thread: Some(NewThreadModelDefaultsToml {
                model: Some("gpt-managed".to_string()),
                model_reasoning_effort: Some(ReasoningEffort::Medium),
                service_tier: Some("fast".to_string()),
            }),
        }),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(
        mapped.auto_review,
        Some(AutoReviewRequirements {
            required_on_models: Some(vec!["gpt-protected".to_string()]),
            ignore_rules: Some(vec!["gpt-protected".to_string()]),
        })
    );
    let models = mapped.models.expect("managed model requirements");
    let defaults = models.new_thread.expect("new-thread defaults");
    assert_eq!(defaults.model.as_deref(), Some("gpt-managed"));
    assert_eq!(
        defaults.model_reasoning_effort,
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(defaults.service_tier.as_deref(), Some("fast"));
}

#[test]
fn requirements_api_includes_browser_and_computer_use_requirements() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        allow_browser_and_computer_use: Some(false),
        browser_use: Some(BrowserUseRequirementsToml {
            allow_webmcp: Some(true),
            allow_history_access: Some(false),
            disable_auto_review: Some(true),
            allow_global_persistent_approval: Some(false),
            default_origin_policy: Some(BrowserUseOriginPolicyToml {
                access: Some(AllowDenyRequirementToml::Deny),
                downloads: Some(AllowDenyRequirementToml::Allow),
                uploads: Some(AllowDenyRequirementToml::Deny),
                full_cdp_access: Some(AllowDenyRequirementToml::Allow),
                auto_review: Some(AllowDenyRequirementToml::Deny),
                persistent_approval: Some(false),
                access_approval_lifetime: Some(BrowserUseAccessApprovalLifetimeToml::Turn),
            }),
            origins: Some(BTreeMap::from([(
                "https://example.com".to_string(),
                BrowserUseOriginPolicyToml {
                    access: Some(AllowDenyRequirementToml::Allow),
                    downloads: Some(AllowDenyRequirementToml::Deny),
                    uploads: Some(AllowDenyRequirementToml::Allow),
                    full_cdp_access: Some(AllowDenyRequirementToml::Deny),
                    auto_review: Some(AllowDenyRequirementToml::Deny),
                    persistent_approval: Some(true),
                    access_approval_lifetime: Some(BrowserUseAccessApprovalLifetimeToml::Thread),
                },
            )])),
        }),
        computer_use: Some(ComputerUseRequirementsToml {
            allow_locked_computer_use: Some(false),
            allow_persistent_approval: Some(false),
            default_app_access: Some(AllowDenyRequirementToml::Deny),
            macos: Some(ComputerUseMacosRequirementsToml {
                bundle_ids: Some(BTreeMap::from([(
                    "com.apple.Safari".to_string(),
                    AllowDenyRequirementToml::Allow,
                )])),
            }),
            windows: Some(ComputerUseWindowsRequirementsToml {
                aumids: Some(BTreeMap::from([(
                    "Microsoft.Paint_8wekyb3d8bbwe!App".to_string(),
                    AllowDenyRequirementToml::Allow,
                )])),
                exes: Some(vec![ComputerUseWindowsExeRequirementToml {
                    publisher_name: "CN=Google LLC".to_string(),
                    product_name: "Google Chrome".to_string(),
                    binary_name: Some("chrome.exe".to_string()),
                    access: AllowDenyRequirementToml::Deny,
                }]),
            }),
        }),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(mapped.allow_browser_and_computer_use, Some(false));
    assert_eq!(
        mapped.browser_use,
        Some(BrowserUseRequirements {
            allow_webmcp: Some(true),
            allow_history_access: Some(false),
            disable_auto_review: Some(true),
            allow_global_persistent_approval: Some(false),
            default_origin_policy: Some(BrowserUseOriginPolicy {
                access: Some(AllowDenyRequirement::Deny),
                downloads: Some(AllowDenyRequirement::Allow),
                uploads: Some(AllowDenyRequirement::Deny),
                full_cdp_access: Some(AllowDenyRequirement::Allow),
                auto_review: Some(AllowDenyRequirement::Deny),
                persistent_approval: Some(false),
                access_approval_lifetime: Some(BrowserUseAccessApprovalLifetime::Turn),
            }),
            origins: Some(BTreeMap::from([(
                "https://example.com".to_string(),
                BrowserUseOriginPolicy {
                    access: Some(AllowDenyRequirement::Allow),
                    downloads: Some(AllowDenyRequirement::Deny),
                    uploads: Some(AllowDenyRequirement::Allow),
                    full_cdp_access: Some(AllowDenyRequirement::Deny),
                    auto_review: Some(AllowDenyRequirement::Deny),
                    persistent_approval: Some(true),
                    access_approval_lifetime: Some(BrowserUseAccessApprovalLifetime::Thread),
                },
            )])),
        })
    );
    assert_eq!(
        mapped.computer_use,
        Some(ComputerUseRequirements {
            allow_locked_computer_use: Some(false),
            allow_persistent_approval: Some(false),
            default_app_access: Some(AllowDenyRequirement::Deny),
            macos: Some(ComputerUseMacosRequirements {
                bundle_ids: Some(BTreeMap::from([(
                    "com.apple.Safari".to_string(),
                    AllowDenyRequirement::Allow,
                )])),
            }),
            windows: Some(ComputerUseWindowsRequirements {
                aumids: Some(BTreeMap::from([(
                    "Microsoft.Paint_8wekyb3d8bbwe!App".to_string(),
                    AllowDenyRequirement::Allow,
                )])),
                exes: Some(vec![ComputerUseWindowsExeRequirement {
                    publisher_name: "CN=Google LLC".to_string(),
                    product_name: "Google Chrome".to_string(),
                    binary_name: Some("chrome.exe".to_string()),
                    access: AllowDenyRequirement::Deny,
                }]),
            }),
        })
    );
}

#[test]
fn requirements_api_includes_allowed_windows_sandbox_implementations() {
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        windows: Some(WindowsRequirementsToml {
            allowed_sandbox_implementations: Some(vec![
                codex_config::types::WindowsSandboxModeToml::Elevated,
                codex_config::types::WindowsSandboxModeToml::Unelevated,
            ]),
            sandbox_private_desktop: Some(false),
        }),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(
        mapped.allowed_windows_sandbox_implementations,
        Some(vec![
            WindowsSandboxSetupMode::Elevated,
            WindowsSandboxSetupMode::Unelevated,
        ])
    );
    assert_eq!(mapped.windows_sandbox_private_desktop, Some(false));
}

#[test]
fn requirements_api_includes_exact_managed_values() {
    let sqlite_home = AbsolutePathBuf::try_from(std::env::temp_dir().join("managed-state"))
        .expect("managed sqlite home should be absolute");
    let log_dir = AbsolutePathBuf::try_from(std::env::temp_dir().join("managed-logs"))
        .expect("managed log dir should be absolute");
    let model_catalog_json =
        AbsolutePathBuf::try_from(std::env::temp_dir().join("managed-models.json"))
            .expect("managed model catalog path should be absolute");
    let mapped = map_requirements_toml_to_api(ConfigRequirementsToml {
        sqlite_home: Some(sqlite_home.clone()),
        log_dir: Some(log_dir.clone()),
        model_catalog_json: Some(model_catalog_json.clone()),
        allow_login_shell: Some(false),
        feedback: Some(FeedbackConfigToml {
            enabled: Some(false),
        }),
        ..ConfigRequirementsToml::default()
    });

    assert_eq!(mapped.sqlite_home, Some(PathUri::from(sqlite_home)));
    assert_eq!(mapped.log_dir, Some(PathUri::from(log_dir)));
    assert_eq!(
        mapped.model_catalog_json,
        Some(PathUri::from(model_catalog_json))
    );
    assert_eq!(mapped.allow_login_shell, Some(false));
    assert_eq!(
        mapped.feedback,
        Some(FeedbackRequirements {
            enabled: Some(false),
        })
    );
}
