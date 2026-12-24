use super::BIN_DIRNAME;
use super::CopyOutcome;
use super::DEV_BUILD_VERSION_SENTINEL;
use super::HelperExecutable;
use super::RESOURCES_DIRNAME;
use super::bundled_executable_path_for_exe;
use super::copy_from_source_if_needed;
use super::destination_is_fresh;
use super::dev_build_suffix;
use super::helper_bin_dir;
use super::helper_version_suffix;
use super::materialized_file_name;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn copy_from_source_if_needed_copies_missing_destination() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("source.exe");
    let destination = tmp.path().join("bin").join("helper.exe");

    fs::write(&source, b"runner-v1").expect("write source");

    let outcome = copy_from_source_if_needed(&source, &destination).expect("copy helper");

    assert_eq!(CopyOutcome::ReCopied, outcome);
    assert_eq!(
        b"runner-v1".as_slice(),
        fs::read(&destination).expect("read destination")
    );
}

#[test]
fn destination_is_fresh_uses_size_and_mtime() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("source.exe");
    let destination = tmp.path().join("destination.exe");

    fs::write(&destination, b"same-size").expect("write destination");
    std::thread::sleep(std::time::Duration::from_secs(1));
    fs::write(&source, b"same-size").expect("write source");
    assert!(!destination_is_fresh(&source, &destination).expect("stale metadata"));

    fs::write(&destination, b"same-size").expect("rewrite destination");
    assert!(destination_is_fresh(&source, &destination).expect("fresh metadata"));
}

#[test]
fn copy_from_source_if_needed_reuses_fresh_destination() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("source.exe");
    let destination = tmp.path().join("bin").join("helper.exe");

    fs::write(&source, b"runner-v1").expect("write source");
    copy_from_source_if_needed(&source, &destination).expect("initial copy");

    let outcome = copy_from_source_if_needed(&source, &destination).expect("revalidate helper");

    assert_eq!(CopyOutcome::Reused, outcome);
    assert_eq!(
        b"runner-v1".as_slice(),
        fs::read(&destination).expect("read destination")
    );
}

#[test]
fn helper_bin_dir_is_under_sandbox_bin() {
    let codex_home = Path::new(r"C:\Users\example\.codex");

    assert_eq!(
        PathBuf::from(r"C:\Users\example\.codex\.sandbox-bin"),
        helper_bin_dir(codex_home)
    );
}

#[test]
fn copy_runner_into_shared_bin_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let source_dir = tmp.path().join("sibling-source");
    fs::create_dir_all(&source_dir).expect("create source dir");
    let runner_source = source_dir.join("codex-command-runner.exe");
    fs::write(&runner_source, b"runner").expect("runner");
    let runner_suffix = helper_version_suffix(&runner_source).expect("runner suffix");
    let runner_destination = helper_bin_dir(&codex_home).join(materialized_file_name(
        HelperExecutable::CommandRunner,
        &runner_suffix,
    ));

    let runner_outcome =
        copy_from_source_if_needed(&runner_source, &runner_destination).expect("runner copy");

    assert_eq!(CopyOutcome::ReCopied, runner_outcome);
    assert_eq!(
        b"runner".as_slice(),
        fs::read(&runner_destination).expect("read runner")
    );
}

#[test]
fn helper_source_lookup_checks_resource_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let release_dir = tmp.path().join("release");
    let resources_dir = release_dir.join(RESOURCES_DIRNAME);
    fs::create_dir_all(&resources_dir).expect("create resources dir");
    let exe = release_dir.join("codex.exe");
    let helper = resources_dir.join("codex-command-runner.exe");
    fs::write(&exe, b"codex").expect("write exe");
    fs::write(&helper, b"runner").expect("write helper");

    let resolved =
        bundled_executable_path_for_exe(&exe, /*file_name*/ "codex-command-runner.exe")
            .expect("helper path");

    assert_eq!(resolved, helper);
}

#[test]
fn helper_source_lookup_checks_package_resource_dir_for_bin_exe() {
    let tmp = TempDir::new().expect("tempdir");
    let package_dir = tmp.path().join("package");
    let bin_dir = package_dir.join(BIN_DIRNAME);
    let resources_dir = package_dir.join(RESOURCES_DIRNAME);
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    fs::create_dir_all(&resources_dir).expect("create resources dir");
    let exe = bin_dir.join("codex.exe");
    let helper = resources_dir.join("codex-command-runner.exe");
    fs::write(&exe, b"codex").expect("write exe");
    fs::write(&helper, b"runner").expect("write helper");

    let resolved =
        bundled_executable_path_for_exe(&exe, /*file_name*/ "codex-command-runner.exe")
            .expect("helper path");

    assert_eq!(resolved, helper);
}

#[test]
fn helper_source_lookup_resolves_bin_junctions() {
    let tmp = TempDir::new().expect("tempdir");
    let package_dir = tmp.path().join("package");
    let bin_dir = package_dir.join(BIN_DIRNAME);
    let resources_dir = package_dir.join(RESOURCES_DIRNAME);
    let install_dir = tmp.path().join("install");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    fs::create_dir_all(&resources_dir).expect("create resources dir");
    fs::create_dir_all(&install_dir).expect("create install dir");
    fs::write(bin_dir.join("codex.exe"), b"codex").expect("write exe");
    let helper = resources_dir.join("codex-windows-sandbox-setup.exe");
    fs::write(&helper, b"setup").expect("write helper");

    let junction = install_dir.join(BIN_DIRNAME);
    let output = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&bin_dir)
        .output()
        .expect("create bin junction");
    assert!(output.status.success());

    assert_eq!(
        bundled_executable_path_for_exe(
            &junction.join("codex.exe"),
            /*file_name*/ "codex-windows-sandbox-setup.exe"
        ),
        Some(dunce::canonicalize(&helper).expect("canonical helper"))
    );
}

#[test]
fn helper_source_lookup_prefers_package_resource_dir_over_bin_resource_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let package_dir = tmp.path().join("package");
    let bin_dir = package_dir.join(BIN_DIRNAME);
    let package_resources_dir = package_dir.join(RESOURCES_DIRNAME);
    let bin_resources_dir = bin_dir.join(RESOURCES_DIRNAME);
    fs::create_dir_all(&package_resources_dir).expect("create package resources dir");
    fs::create_dir_all(&bin_resources_dir).expect("create bin resources dir");
    let exe = bin_dir.join("codex.exe");
    let package_helper = package_resources_dir.join("codex-command-runner.exe");
    let bin_helper = bin_resources_dir.join("codex-command-runner.exe");
    fs::write(&exe, b"codex").expect("write exe");
    fs::write(&package_helper, b"package runner").expect("write package helper");
    fs::write(&bin_helper, b"bin runner").expect("write bin helper");

    let resolved =
        bundled_executable_path_for_exe(&exe, /*file_name*/ "codex-command-runner.exe")
            .expect("helper path");

    assert_eq!(resolved, package_helper);
}

#[test]
fn helper_source_lookup_prefers_direct_sibling_over_resource_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let release_dir = tmp.path().join("release");
    let resources_dir = release_dir.join(RESOURCES_DIRNAME);
    fs::create_dir_all(&resources_dir).expect("create resources dir");
    let exe = release_dir.join("codex.exe");
    let sibling_helper = release_dir.join("codex-command-runner.exe");
    let resource_helper = resources_dir.join("codex-command-runner.exe");
    fs::write(&exe, b"codex").expect("write exe");
    fs::write(&sibling_helper, b"sibling runner").expect("write sibling helper");
    fs::write(&resource_helper, b"resource runner").expect("write resource helper");

    let resolved =
        bundled_executable_path_for_exe(&exe, /*file_name*/ "codex-command-runner.exe")
            .expect("helper path");

    assert_eq!(resolved, sibling_helper);
}

#[test]
fn helper_version_suffix_uses_cli_version_or_dev_build_metadata() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("source.exe");
    fs::write(&source, b"runner-v1").expect("write source");
    let suffix = helper_version_suffix(&source).expect("suffix");

    if env!("CARGO_PKG_VERSION") == DEV_BUILD_VERSION_SENTINEL {
        assert_eq!(suffix, dev_build_suffix(&source).expect("dev build suffix"));
    } else {
        assert_eq!(suffix, env!("CARGO_PKG_VERSION"));
    }
}

#[test]
fn materialized_file_name_adds_suffix_before_extension() {
    let file_name = materialized_file_name(HelperExecutable::CommandRunner, "test-suffix");

    assert_eq!(file_name, "codex-command-runner-test-suffix.exe");
}
