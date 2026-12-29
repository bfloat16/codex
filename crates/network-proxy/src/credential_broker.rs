use std::collections::HashMap;

pub const CREDENTIAL_BROKER_ACTIVE_ENV_KEY: &str = "CODEX_NETWORK_PROXY_CREDENTIAL_BROKER_ACTIVE";
pub(crate) const BROKERED_CREDENTIALS_ENV_KEY: &str = "CODEX_NETWORK_PROXY_BROKERED_CREDENTIALS";

struct CredentialSourceEnv {
    env_vars: &'static [&'static str],
    binding_env_vars: &'static [&'static str],
}

struct CredentialProviderEnv {
    context_env_vars: &'static [&'static str],
    sources: &'static [CredentialSourceEnv],
}

const CREDENTIAL_PROVIDERS: &[CredentialProviderEnv] = &[
    CredentialProviderEnv {
        context_env_vars: &["GH_HOST"],
        sources: &[
            CredentialSourceEnv {
                env_vars: &["GH_TOKEN", "GITHUB_TOKEN"],
                binding_env_vars: &[],
            },
            CredentialSourceEnv {
                env_vars: &["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"],
                binding_env_vars: &["GH_HOST"],
            },
        ],
    },
    CredentialProviderEnv {
        context_env_vars: &["OPENAI_BASE_URL"],
        sources: &[CredentialSourceEnv {
            env_vars: &["OPENAI_API_KEY"],
            binding_env_vars: &["OPENAI_BASE_URL"],
        }],
    },
];

fn env_key_matches(candidate: &str, expected: &str) -> bool {
    if cfg!(windows) {
        candidate.eq_ignore_ascii_case(expected)
    } else {
        candidate == expected
    }
}

fn env_entry<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<(&'a str, &'a str)> {
    env.iter()
        .find(|(candidate, _)| env_key_matches(candidate, key))
        .map(|(key, value)| (key.as_str(), value.as_str()))
}

fn env_value<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env_entry(env, key).map(|(_, value)| value)
}

fn credential_env_keys() -> impl Iterator<Item = &'static str> {
    CREDENTIAL_PROVIDERS
        .iter()
        .flat_map(|provider| provider.sources.iter())
        .flat_map(|source| source.env_vars.iter().copied())
}

pub fn brokered_credential_dummy_env_keys(env: &HashMap<String, String>) -> Vec<String> {
    let mut keys = env_value(env, BROKERED_CREDENTIALS_ENV_KEY)
        .and_then(|marker| serde_json::from_str::<Vec<(String, String)>>(marker).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, dummy_value)| {
            credential_env_keys()
                .any(|candidate| env_key_matches(&key, candidate))
                .then_some(())?;
            let (actual_key, actual_value) = env_entry(env, &key)?;
            (actual_value == dummy_value.as_str()).then(|| actual_key.to_string())
        })
        .collect::<Vec<_>>();
    let context_bound = |key: &str| {
        CREDENTIAL_PROVIDERS.iter().any(|provider| {
            provider.sources.iter().any(|source| {
                !source.binding_env_vars.is_empty()
                    && source
                        .env_vars
                        .iter()
                        .any(|candidate| env_key_matches(key, candidate))
            })
        })
    };
    if keys.iter().any(|key| !context_bound(key)) {
        keys.retain(|key| {
            !context_bound(key)
                || CREDENTIAL_PROVIDERS
                    .iter()
                    .flat_map(|provider| provider.sources.iter())
                    .filter(|source| {
                        source
                            .env_vars
                            .iter()
                            .any(|candidate| env_key_matches(key, candidate))
                    })
                    .all(|source| {
                        source
                            .binding_env_vars
                            .iter()
                            .all(|binding| env_value(env, binding).is_some())
                    })
        });
    }
    keys
}

pub fn brokered_credential_binding_env_keys(
    env: &HashMap<String, String>,
) -> impl Iterator<Item = &'static str> {
    let brokered_keys = brokered_credential_dummy_env_keys(env);
    CREDENTIAL_PROVIDERS
        .iter()
        .flat_map(|provider| provider.sources.iter())
        .filter(move |source| {
            source.env_vars.iter().any(|key| {
                brokered_keys
                    .iter()
                    .any(|brokered_key| env_key_matches(brokered_key, key))
            })
        })
        .flat_map(|source| source.binding_env_vars.iter().copied())
        .filter(|key| env_value(env, key).is_some())
        .collect::<Vec<_>>()
        .into_iter()
}

pub fn credential_broker_provider_context_env_keys() -> impl Iterator<Item = &'static str> {
    CREDENTIAL_PROVIDERS
        .iter()
        .flat_map(|provider| provider.context_env_vars.iter().copied())
}

pub fn is_credential_broker_provider_env_key(key: &str) -> bool {
    CREDENTIAL_PROVIDERS.iter().any(|provider| {
        provider
            .sources
            .iter()
            .flat_map(|source| source.env_vars.iter().copied())
            .chain(provider.context_env_vars.iter().copied())
            .any(|candidate| env_key_matches(key, candidate))
    })
}

pub fn brokered_credential_env_keys(
    env: &HashMap<String, String>,
) -> impl Iterator<Item = &'static str> {
    let active = env_value(env, CREDENTIAL_BROKER_ACTIVE_ENV_KEY).is_some_and(|value| value == "1");
    let mut keys = Vec::new();
    if active {
        let brokered_keys = brokered_credential_dummy_env_keys(env);
        keys.extend(credential_env_keys().filter(|key| {
            brokered_keys
                .iter()
                .any(|brokered_key| env_key_matches(brokered_key, key))
        }));
        keys.extend(
            CREDENTIAL_PROVIDERS
                .iter()
                .filter(|provider| {
                    provider.sources.iter().any(|source| {
                        source.env_vars.iter().any(|key| {
                            brokered_keys
                                .iter()
                                .any(|brokered_key| env_key_matches(brokered_key, key))
                        })
                    })
                })
                .flat_map(|provider| provider.context_env_vars.iter().copied())
                .filter(|key| env_value(env, key).is_some()),
        );
    }
    keys.into_iter()
}
