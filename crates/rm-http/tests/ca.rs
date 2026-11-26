// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, Barrier};

use rm_core::KeyStoreType;
use rm_http::tls::{
    CaKeyStoreSettings, CertificateAuthority, LeafCacheOptions, LeafCertCache, LeafKeyKind,
    default_ca_keystore_path, load_or_generate_ca,
};

fn parse(der: &[u8]) -> x509_parser::certificate::X509Certificate<'_> {
    let (_, certificate) = x509_parser::parse_x509_certificate(der).expect("certificate");
    certificate
}

fn common_name(der: &[u8]) -> String {
    let certificate = parse(der);
    certificate
        .subject()
        .iter_common_name()
        .next()
        .expect("common name")
        .as_str()
        .expect("utf8")
        .to_owned()
}

#[test]
fn generated_ca_matches_java_shape() {
    let ca = CertificateAuthority::generate().expect("ca");
    let der = ca.ca_der();
    let certificate = parse(der);
    assert_eq!(common_name(der), "Rmock Local Self Signed Root Certificate");

    let validity = certificate.validity();
    let days = (validity.not_after.timestamp() - validity.not_before.timestamp()) / 86_400;
    assert!((3640..=3660).contains(&days), "validity days: {days}");

    let constraints = certificate
        .basic_constraints()
        .expect("extension")
        .expect("basic constraints");
    assert!(constraints.value.ca);

    let usage = certificate
        .key_usage()
        .expect("extension")
        .expect("key usage");
    assert!(usage.value.key_cert_sign());
    assert!(usage.value.crl_sign());

    let public_key = certificate.public_key().parsed().expect("public key");
    assert!(matches!(
        public_key,
        x509_parser::public_key::PublicKey::RSA(_)
    ));
    assert_eq!(public_key.key_size(), 2048);
    assert_eq!(
        certificate.signature_algorithm.algorithm.to_id_string(),
        "1.2.840.113549.1.1.11"
    );

    assert!(ca.ca_pem().starts_with("-----BEGIN CERTIFICATE-----\r\n"));
    assert!(ca.ca_pem().ends_with("-----END CERTIFICATE-----"));
    assert!(!ca.ca_pem().contains("PRIVATE KEY"));
}

#[test]
fn ca_roundtrips_through_jks_pkcs12_and_pem() {
    let dir = tempfile::tempdir().expect("tempdir");

    for (kind, name) in [
        (KeyStoreType::Jks, "ca.jks"),
        (KeyStoreType::Pkcs12, "ca.p12"),
        (KeyStoreType::Pem, "ca.pem"),
    ] {
        let path = dir.path().join(name);
        let settings = CaKeyStoreSettings::new(&path, "password", kind);
        let first = load_or_generate_ca(&settings).expect("generate");
        assert!(path.exists());
        let second = load_or_generate_ca(&settings).expect("load");
        assert_eq!(second.ca_der(), first.ca_der());
        assert_eq!(second.ca_pem(), first.ca_pem());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{kind:?} permissions");
        }
    }
}

#[test]
fn leaf_matches_host_and_is_signed_by_ca() {
    let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
    let leaf = ca.generate_leaf("example.test").expect("leaf");
    assert_eq!(leaf.cert.len(), 2);
    assert_eq!(leaf.cert[1].as_ref(), ca.ca_der());

    let certificate = parse(leaf.cert[0].as_ref());
    assert_eq!(
        certificate.issuer().to_string(),
        parse(ca.ca_der()).subject().to_string()
    );
    let san = certificate
        .subject_alternative_name()
        .expect("extension")
        .expect("san");
    let names: Vec<_> = san
        .value
        .general_names
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert!(
        names.iter().any(|name| name.contains("example.test")),
        "{names:?}"
    );

    let validity = certificate.validity();
    let days = (validity.not_after.timestamp() - validity.not_before.timestamp()) / 86_400;
    assert!((360..=370).contains(&days), "validity days: {days}");
}

#[test]
fn leaf_for_ip_contains_ip_san() {
    let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
    let leaf = ca.generate_leaf("127.0.0.1").expect("leaf");
    let certificate = parse(leaf.cert[0].as_ref());
    let san = certificate
        .subject_alternative_name()
        .expect("extension")
        .expect("san");
    assert!(
        san.value.general_names.iter().any(|name| matches!(
            name,
            x509_parser::extensions::GeneralName::IPAddress(bytes) if *bytes == [127, 0, 0, 1]
        )),
        "{:?}",
        san.value.general_names
    );
}

#[test]
fn cache_is_concurrency_safe() {
    let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
    let cache = Arc::new(LeafCertCache::new(ca, LeafCacheOptions::default()));
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let cache = Arc::clone(&cache);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let cert = cache
                .get("concurrent.test", LeafKeyKind::Rsa2048)
                .expect("cert");
            Arc::as_ptr(&cert) as usize
        }));
    }
    let pointers: Vec<usize> = handles
        .into_iter()
        .map(|handle| handle.join().expect("join"))
        .collect();
    assert!(
        pointers.windows(2).all(|pair| pair[0] == pair[1]),
        "different certificates generated: {pointers:?}"
    );
}

#[test]
fn default_path_uses_rmock_home_directory() {
    let path = default_ca_keystore_path().expect("home");
    assert!(path.ends_with(".rmock/ca-keystore.jks") || path.ends_with(".rmock\\ca-keystore.jks"));
}
