use std::io::ErrorKind;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::MODELS_CATALOG_FILENAME;
use super::default_models_catalog_candidates;
use super::load_models_response_from_candidates;

fn catalog_json(slug: &str) -> String {
    let model = crate::model_info::model_info_from_slug(slug);
    serde_json::to_string(&codex_protocol::openai_models::ModelsResponse {
        models: vec![model],
    })
    .expect("serialize test catalog")
}

#[test]
fn default_catalog_prefers_codex_home_then_exe_dir_then_package_root() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let pkg_root = tmp.path().join("package");
    let bin_dir = pkg_root.join("bin");
    let resources_dir = pkg_root.join("codex-resources");
    std::fs::create_dir_all(&codex_home).expect("create codex_home");
    std::fs::create_dir_all(&bin_dir).expect("create bin_dir");
    std::fs::create_dir_all(&resources_dir).expect("create resources_dir");
    let fake_exe = bin_dir.join("codex");

    // 1. Only codex-resources/models.json exists.
    std::fs::write(
        resources_dir.join(MODELS_CATALOG_FILENAME),
        catalog_json("from-resources"),
    )
    .expect("write resources models.json");
    let candidates = default_models_catalog_candidates(&codex_home, Some(&fake_exe));
    let loaded = load_models_response_from_candidates(&candidates)
        .expect("load resources")
        .expect("catalog present");
    assert_eq!(loaded.models[0].slug, "from-resources");

    // 2. Package root (<exe_dir>/../models.json) overrides codex-resources.
    std::fs::write(
        pkg_root.join(MODELS_CATALOG_FILENAME),
        catalog_json("from-package-root"),
    )
    .expect("write package root models.json");
    let loaded = load_models_response_from_candidates(&candidates)
        .expect("load package root")
        .expect("catalog present");
    assert_eq!(loaded.models[0].slug, "from-package-root");

    // 3. Executable sibling (<exe_dir>/models.json) overrides package root.
    std::fs::write(
        bin_dir.join(MODELS_CATALOG_FILENAME),
        catalog_json("from-exe-dir"),
    )
    .expect("write exe dir models.json");
    let loaded = load_models_response_from_candidates(&candidates)
        .expect("load exe dir")
        .expect("catalog present");
    assert_eq!(loaded.models[0].slug, "from-exe-dir");

    // 4. CODEX_HOME/models.json always takes top priority.
    std::fs::write(
        codex_home.join(MODELS_CATALOG_FILENAME),
        catalog_json("from-codex-home"),
    )
    .expect("write codex_home models.json");
    let loaded = load_models_response_from_candidates(&candidates)
        .expect("load codex_home")
        .expect("catalog present");
    assert_eq!(loaded.models[0].slug, "from-codex-home");
}

#[test]
fn default_catalog_propagates_invalid_json_instead_of_silently_falling_back() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let pkg_root = tmp.path().join("package");
    let bin_dir = pkg_root.join("bin");
    std::fs::create_dir_all(&codex_home).expect("create codex_home");
    std::fs::create_dir_all(&bin_dir).expect("create bin_dir");
    let fake_exe = bin_dir.join("codex");

    std::fs::write(codex_home.join(MODELS_CATALOG_FILENAME), "{not-valid-json")
        .expect("write malformed models.json");
    std::fs::write(
        pkg_root.join(MODELS_CATALOG_FILENAME),
        catalog_json("from-package-root"),
    )
    .expect("write valid fallback models.json");

    let candidates = default_models_catalog_candidates(&codex_home, Some(&fake_exe));
    let err = load_models_response_from_candidates(&candidates)
        .expect_err("malformed CODEX_HOME/models.json must error");
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}
