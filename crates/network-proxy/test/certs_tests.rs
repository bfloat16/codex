use super::*;

use codex_utils_rustls_provider::ensure_rustls_crypto_provider;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

#[test]
fn managed_ca_private_key_is_not_persisted() {
    ensure_rustls_crypto_provider();
    let dir = tempdir().unwrap();
    let ca = ManagedMitmCa::create(dir.path()).unwrap();
    ca.tls_acceptor_data_for_host("example.com").unwrap();
    let mut persisted_files = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    persisted_files.sort();
    let mut expected_files = vec![
        ca.certificate_path().to_path_buf(),
        managed_ca_certificate_lock_path(ca.certificate_path()).unwrap(),
        dir.path().join(MANAGED_MITM_CA_ARTIFACT_LOCK),
    ];
    expected_files.sort();

    assert_eq!(persisted_files, expected_files);
    assert_eq!(
        fs::read(managed_ca_certificate_lock_path(ca.certificate_path()).unwrap()).unwrap(),
        Vec::<u8>::new()
    );
}

#[test]
fn managed_ca_artifact_pruning_preserves_only_active_certificates() {
    let dir = tempdir().unwrap();
    let mut artifacts = Vec::new();
    let mut active_lease = None;
    for index in 0..3 {
        let certificate = format!("certificate {index}\n");
        let certificate_path = persist_managed_ca_certificate(dir.path(), &certificate).unwrap();
        let lease = lock_managed_ca_certificate(&certificate_path).unwrap();
        if index == 0 {
            active_lease = Some(lease);
        } else {
            drop(lease);
        }
        let bundle_path =
            persist_managed_ca_trust_bundle(&certificate_path, &format!("roots\n{certificate}"))
                .unwrap();
        artifacts.push((certificate_path, bundle_path));
    }
    let unrelated_path = dir.path().join("ca-user.pem");
    fs::write(&unrelated_path, "user managed").unwrap();

    prune_managed_ca_artifacts(dir.path());

    let remaining_certificate_count =
        generated_managed_ca_artifact_paths(dir.path(), MANAGED_MITM_CA_CERT_PREFIX).len();
    assert_eq!(remaining_certificate_count, 1);
    assert!(artifacts[0].0.exists());
    assert!(artifacts[0].1.exists());
    assert!(!artifacts[1].0.exists());
    assert!(!artifacts[1].1.exists());
    assert!(!artifacts[2].0.exists());
    assert!(!artifacts[2].1.exists());
    assert!(unrelated_path.exists());

    drop(active_lease.take());
    prune_managed_ca_artifacts(dir.path());

    let remaining_certificates =
        generated_managed_ca_artifact_paths(dir.path(), MANAGED_MITM_CA_CERT_PREFIX);
    assert!(remaining_certificates.is_empty());
    assert!(!artifacts[0].0.exists());
    assert!(!artifacts[0].1.exists());
}

#[test]
fn current_generated_trust_bundle_path_rejects_stale_bundle() {
    let dir = tempdir().unwrap();
    let managed_ca_cert_path = dir.path().join("ca.pem");
    let trust_bundle_path = dir.path().join("ca-bundle-123.pem");
    fs::write(&managed_ca_cert_path, "managed ca\n").unwrap();
    fs::write(&trust_bundle_path, "stale managed bundle\n").unwrap();
    assert!(!is_current_generated_trust_bundle_path(
        &trust_bundle_path,
        &managed_ca_cert_path,
    ));
}

#[test]
fn generated_trust_bundle_path_requires_matching_content_hash() {
    let dir = tempdir().unwrap();
    let managed_ca_cert_path = dir.path().join("ca.pem");
    let trust_bundle_path =
        persist_managed_ca_trust_bundle(&managed_ca_cert_path, "trusted roots").unwrap();

    assert!(is_generated_trust_bundle_path(
        &trust_bundle_path,
        dir.path()
    ));
    fs::write(&trust_bundle_path, "tampered roots").unwrap();
    assert!(!is_generated_trust_bundle_path(
        &trust_bundle_path,
        dir.path()
    ));
}

#[test]
fn managed_ca_trust_bundle_appends_startup_file_and_directory_certificates() {
    let dir = tempdir().unwrap();
    let managed_ca_cert_path = dir.path().join("ca.pem");
    let startup_ca_bundle_path = dir.path().join("startup-ca.pem");
    let startup_ca_dir = dir.path().join("startup-certs");
    let (managed_ca_cert, _) = generate_ca().unwrap();
    let (startup_ca_cert, startup_ca_key) = generate_ca().unwrap();
    let startup_ca_key = startup_ca_key.serialize_pem();
    let (directory_ca_cert, _) = generate_ca().unwrap();
    let mut trusted_ca_der = CertificateDer::from_pem_slice(startup_ca_cert.as_bytes())
        .unwrap()
        .as_ref()
        .to_vec();
    trusted_ca_der.extend_from_slice(&[0x30, 0x00]);
    let mut trusted_ca_cert = String::new();
    push_certificate_pem(&mut trusted_ca_cert, &trusted_ca_der);
    let trusted_ca_cert = trusted_ca_cert.replace("CERTIFICATE", "TRUSTED CERTIFICATE");
    fs::write(&managed_ca_cert_path, &managed_ca_cert).unwrap();
    fs::write(
        &startup_ca_bundle_path,
        format!("{trusted_ca_cert}{startup_ca_key}"),
    )
    .unwrap();
    fs::create_dir(&startup_ca_dir).unwrap();
    fs::write(startup_ca_dir.join("directory-ca.pem"), &directory_ca_cert).unwrap();
    let startup_ca_bundle_path = startup_ca_bundle_path.display().to_string();
    let env = HashMap::from([
        ("SSL_CERT_FILE", startup_ca_bundle_path.clone()),
        (SSL_CERT_DIR_ENV_KEY, startup_ca_dir.display().to_string()),
    ]);

    let trust_bundle = managed_ca_trust_bundle_for_cert_path(&managed_ca_cert_path, &env).unwrap();
    assert_eq!(
        trust_bundle.startup_env_values,
        HashMap::from([("SSL_CERT_FILE", startup_ca_bundle_path)])
    );
    let baseline_bundle = fs::read_to_string(&trust_bundle.path).unwrap();
    let baseline_certs = CertificateDer::pem_slice_iter(baseline_bundle.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    let expected_certs = [&startup_ca_cert, &directory_ca_cert, &managed_ca_cert]
        .map(|cert| CertificateDer::from_pem_slice(cert.as_bytes()).unwrap());

    assert!(
        expected_certs
            .iter()
            .all(|cert| baseline_certs.contains(cert))
    );
    assert!(!baseline_bundle.contains(&startup_ca_key));
    assert!(!baseline_bundle.contains("TRUSTED CERTIFICATE"));
}

#[test]
fn managed_ca_trust_bundle_skips_inherited_current_bundle() {
    let dir = tempdir().unwrap();
    let managed_ca_cert_path = dir.path().join("ca.pem");
    let inherited_bundle_path = dir.path().join("ca-bundle-parent.pem");
    let (managed_ca_cert, _) = generate_ca().unwrap();
    fs::write(&managed_ca_cert_path, &managed_ca_cert).unwrap();
    fs::write(
        &inherited_bundle_path,
        format!("parent roots\n{managed_ca_cert}"),
    )
    .unwrap();
    let env = HashMap::from([(
        "REQUESTS_CA_BUNDLE",
        inherited_bundle_path.display().to_string(),
    )]);

    let trust_bundle = managed_ca_trust_bundle_for_cert_path(&managed_ca_cert_path, &env).unwrap();
    let baseline_bundle = fs::read_to_string(&trust_bundle.path).unwrap();

    assert_eq!(baseline_bundle.matches(&managed_ca_cert).count(), 1);
}

#[cfg(unix)]
#[test]
fn write_atomic_create_new_or_reuse_rejects_matching_symlink_target() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let target = dir.path().join("real-bundle.pem");
    let link = dir.path().join("ca-bundle.pem");
    fs::write(&target, "bundle").unwrap();
    symlink(&target, &link).unwrap();

    let err = write_atomic_create_new_or_reuse(&link, b"bundle", /*mode*/ 0o644).unwrap_err();

    assert_eq!(
        err.to_string(),
        format!("refusing to reuse symlink {}", link.display())
    );
}
