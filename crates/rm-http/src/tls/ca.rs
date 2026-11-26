// SPDX-License-Identifier: Apache-2.0

//! Certificate authority and dynamic leaf certificate generation.
//!
//! The CA subject, lifetime and key algorithm match Java Rmock: an RSA 2048
//! self-signed root with `CN=Rmock Local Self Signed Root Certificate` valid
//! for ten years, and leaf certificates valid for one year with a subject
//! alternative name for the requested host.

use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose,
    PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_ED25519, PKCS_RSA_SHA256,
};
use rm_core::{KeyStoreType, SecretString};
use rustls::{
    crypto::ring as ring_provider,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey as RustlsCertifiedKey,
};
use time::{Duration as TimeDuration, OffsetDateTime};

use super::keystore::{KeyStoreSettings, TlsError, load_key_material, save_key_store};

const CA_SUBJECT: &str = "Rmock Local Self Signed Root Certificate";
const CA_VALIDITY_DAYS: i64 = 3650;
const LEAF_VALIDITY_DAYS: i64 = 365;

/// Default leaf certificate cache TTL.
pub const DEFAULT_LEAF_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
/// Default maximum number of cached leaf certificates.
pub const DEFAULT_LEAF_CACHE_ENTRIES: usize = 1000;

/// Key type used for generated leaf certificates.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LeafKeyKind {
    /// RSA 2048/SHA-256, matching Java Rmock.
    #[default]
    Rsa2048,
}

impl LeafKeyKind {
    fn cache_token(self) -> &'static str {
        match self {
            Self::Rsa2048 => "rsa2048",
        }
    }
}

/// A certificate authority able to issue leaf certificates.
pub struct CertificateAuthority {
    key_pair: KeyPair,
    private_key_pkcs8: Vec<u8>,
    issuer: rcgen::Certificate,
    chain: Vec<CertificateDer<'static>>,
    ca_pem: String,
}

impl std::fmt::Debug for CertificateAuthority {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CertificateAuthority")
            .field("certificates", &self.chain.len())
            .field("private_key", &"<redacted>")
            .finish()
    }
}

impl CertificateAuthority {
    /// Generates a new RSA 2048 CA.
    pub fn generate() -> Result<Self, TlsError> {
        let (key_pair, private_key_pkcs8) = generate_rsa_key()?;
        let params = ca_params();
        let certificate = params
            .self_signed(&key_pair)
            .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
        let chain = vec![certificate.der().clone()];
        let ca_pem = encode_pem_mime(chain[0].as_ref());
        Ok(Self {
            key_pair,
            private_key_pkcs8,
            issuer: certificate,
            chain,
            ca_pem,
        })
    }

    /// Loads a CA from a private key and certificate chain.
    ///
    /// The private key must be in PKCS#8, PKCS#1 or SEC1 DER form. The first
    /// certificate in the chain must carry the `keyCertSign` key usage.
    pub fn from_key_and_chain(
        private_key: PrivateKeyDer<'static>,
        chain: Vec<Vec<u8>>,
    ) -> Result<Self, TlsError> {
        if chain.is_empty() {
            return Err(TlsError::NoCertificateAuthority {
                path: PathBuf::from("<keystore>"),
            });
        }

        let issuer_der = CertificateDer::from(chain[0].clone());
        let params = CertificateParams::from_ca_cert_der(&issuer_der)
            .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;
        let is_ca = matches!(params.is_ca, IsCa::Ca(_))
            || params.key_usages.contains(&KeyUsagePurpose::KeyCertSign);
        if !is_ca {
            return Err(TlsError::NoCertificateAuthority {
                path: PathBuf::from("<keystore>"),
            });
        }

        let key_pair = key_pair_from_der(&private_key)?;
        // `signed_by` needs an `rcgen::Certificate` as issuer. The synthetic
        // certificate is only used for its subject and key identifier, so the
        // real CA DER remains untouched.
        let issuer = params
            .self_signed(&key_pair)
            .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;

        let private_key_pkcs8 = private_key_pkcs8(private_key);
        let chain: Vec<CertificateDer<'static>> =
            chain.into_iter().map(CertificateDer::from).collect();
        let ca_pem = encode_pem_mime(chain[0].as_ref());

        Ok(Self {
            key_pair,
            private_key_pkcs8,
            issuer,
            chain,
            ca_pem,
        })
    }

    /// Returns the CA certificate as a PEM encoded string with CRLF line
    /// endings, matching Java's `GetCaCertTask`.
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// Returns the DER encoded CA certificate.
    pub fn ca_der(&self) -> &[u8] {
        self.chain[0].as_ref()
    }

    /// Returns the certificate chain, leaf first.
    pub fn chain(&self) -> &[CertificateDer<'static>] {
        &self.chain
    }

    /// Returns the CA private key in PKCS#8 DER form. Never log this value.
    pub(crate) fn private_key_pkcs8(&self) -> &[u8] {
        &self.private_key_pkcs8
    }

    /// Generates a leaf certificate for `host`.
    pub fn generate_leaf(&self, host: &str) -> Result<Arc<RustlsCertifiedKey>, TlsError> {
        let (leaf_key_pair, leaf_key_pkcs8) = generate_rsa_key()?;
        let params = leaf_params(host)?;
        let certificate = params
            .signed_by(&leaf_key_pair, &self.issuer, &self.key_pair)
            .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;

        let mut chain = Vec::with_capacity(self.chain.len() + 1);
        chain.push(certificate.der().clone());
        chain.extend(self.chain.iter().cloned());

        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key_pkcs8));
        let signing_key = ring_provider::sign::any_supported_type(&key)
            .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;

        Ok(Arc::new(RustlsCertifiedKey::new(chain, signing_key)))
    }
}

/// Settings for the CA keystore.
#[derive(Clone, Debug)]
pub struct CaKeyStoreSettings {
    /// Path to the CA keystore.
    pub path: PathBuf,
    /// Keystore password.
    pub password: SecretString,
    /// Keystore format.
    pub kind: KeyStoreType,
}

impl CaKeyStoreSettings {
    /// Creates settings.
    pub fn new(
        path: impl Into<PathBuf>,
        password: impl Into<SecretString>,
        kind: KeyStoreType,
    ) -> Self {
        Self {
            path: path.into(),
            password: password.into(),
            kind,
        }
    }
}

/// Options controlling the leaf certificate cache.
#[derive(Clone, Copy, Debug)]
pub struct LeafCacheOptions {
    /// Maximum age of a cached certificate.
    pub ttl: Duration,
    /// Maximum number of cached certificates.
    pub max_entries: usize,
}

impl Default for LeafCacheOptions {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_LEAF_CACHE_TTL,
            max_entries: DEFAULT_LEAF_CACHE_ENTRIES,
        }
    }
}

/// Thread-safe cache of leaf certificates keyed by host name and key type.
pub struct LeafCertCache {
    ca: Arc<CertificateAuthority>,
    options: LeafCacheOptions,
    inner: Mutex<CacheInner>,
}

impl std::fmt::Debug for LeafCertCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LeafCertCache")
            .field("max_entries", &self.options.max_entries)
            .field("ttl", &self.options.ttl)
            .finish()
    }
}

#[derive(Default)]
struct CacheInner {
    slots: HashMap<String, Arc<Mutex<Slot>>>,
    order: VecDeque<String>,
}

#[derive(Default)]
struct Slot {
    cert: Option<Arc<RustlsCertifiedKey>>,
    created: Option<Instant>,
}

impl LeafCertCache {
    /// Creates a cache backed by a loaded CA.
    pub fn new(ca: Arc<CertificateAuthority>, options: LeafCacheOptions) -> Self {
        Self {
            ca,
            options,
            inner: Mutex::new(CacheInner::default()),
        }
    }

    /// Returns the CA certificate PEM.
    pub fn ca_pem(&self) -> Arc<str> {
        Arc::from(self.ca.ca_pem())
    }

    /// Returns the CA certificate DER.
    pub fn ca_der(&self) -> Vec<u8> {
        self.ca.ca_der().to_vec()
    }

    /// Returns the CA.
    pub fn certificate_authority(&self) -> Arc<CertificateAuthority> {
        Arc::clone(&self.ca)
    }

    /// Returns a certificate for `host`, generating it once per host and key
    /// type.
    pub fn get(&self, host: &str, kind: LeafKeyKind) -> Result<Arc<RustlsCertifiedKey>, TlsError> {
        let host = normalise_host(host);
        let key = format!("{}|{}", host.to_ascii_lowercase(), kind.cache_token());
        let slot = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = inner
                .slots
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(Slot::default())))
                .clone();
            inner.order.retain(|candidate| candidate != &key);
            inner.order.push_back(key.clone());
            evict(&mut inner, self.options.max_entries, &key);
            slot
        };

        let mut guard = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cert) = &guard.cert
            && guard
                .created
                .is_some_and(|created| created.elapsed() < self.options.ttl)
        {
            return Ok(Arc::clone(cert));
        }

        let cert = self.ca.generate_leaf(&host)?;
        guard.cert = Some(Arc::clone(&cert));
        guard.created = Some(Instant::now());
        Ok(cert)
    }
}

fn evict(inner: &mut CacheInner, max_entries: usize, current: &str) {
    while inner.slots.len() > max_entries {
        let Some(candidate) = inner.order.pop_front() else {
            break;
        };
        if candidate == current {
            inner.order.push_back(candidate);
            break;
        }
        let evictable = inner
            .slots
            .get(&candidate)
            .is_some_and(|slot| slot.try_lock().is_ok());
        if evictable {
            inner.slots.remove(&candidate);
        } else {
            inner.order.push_back(candidate);
            break;
        }
    }
}

/// Resolves a certificate for the SNI name presented by a client, falling back
/// to the CONNECT authority when no SNI is available.
pub struct DynamicCertResolver {
    cache: Arc<LeafCertCache>,
    fallback: String,
    kind: LeafKeyKind,
}

impl std::fmt::Debug for DynamicCertResolver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DynamicCertResolver")
            .field("fallback", &self.fallback)
            .field("kind", &self.kind)
            .finish()
    }
}

impl DynamicCertResolver {
    /// Creates a resolver.
    pub fn new(cache: Arc<LeafCertCache>, fallback: impl Into<String>, kind: LeafKeyKind) -> Self {
        Self {
            cache,
            fallback: fallback.into(),
            kind,
        }
    }
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<RustlsCertifiedKey>> {
        let host = hello
            .server_name()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.fallback);
        match self.cache.get(host, self.kind) {
            Ok(cert) => Some(cert),
            Err(error) => {
                tracing::warn!(%error, host = %host, "failed to generate leaf certificate");
                None
            }
        }
    }
}

/// Returns the default CA keystore path, `~/.rmock/ca-keystore.jks`.
pub fn default_ca_keystore_path() -> Option<PathBuf> {
    home_dir().map(|home| home.join(".rmock").join("ca-keystore.jks"))
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// Loads the CA from `settings.path`, generating and saving it atomically when
/// the file does not exist.
pub fn load_or_generate_ca(
    settings: &CaKeyStoreSettings,
) -> Result<Arc<CertificateAuthority>, TlsError> {
    static CA_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CA_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if settings.path.exists() {
        return load_ca(settings).map(Arc::new);
    }

    let ca = CertificateAuthority::generate()?;
    save_ca(settings, &ca)?;
    Ok(Arc::new(ca))
}

fn load_ca(settings: &CaKeyStoreSettings) -> Result<CertificateAuthority, TlsError> {
    let key_settings = KeyStoreSettings {
        path: settings.path.clone(),
        password: settings.password.clone(),
        key_password: Some(settings.password.clone()),
        kind: settings.kind,
    };
    let material = load_key_material(&key_settings)?;
    let chain = material
        .cert_chain
        .iter()
        .map(|cert| cert.as_ref().to_vec())
        .collect();
    CertificateAuthority::from_key_and_chain(material.private_key, chain).map_err(|error| {
        match error {
            TlsError::NoCertificateAuthority { .. } => TlsError::NoCertificateAuthority {
                path: settings.path.clone(),
            },
            other => other,
        }
    })
}

fn save_ca(settings: &CaKeyStoreSettings, ca: &CertificateAuthority) -> Result<(), TlsError> {
    let key_settings = KeyStoreSettings {
        path: settings.path.clone(),
        password: settings.password.clone(),
        key_password: None,
        kind: settings.kind,
    };
    let bytes = save_key_store(&key_settings, ca.private_key_pkcs8(), ca.ca_der())?;
    atomic_write(&settings.path, &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), TlsError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent).map_err(|source| TlsError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    let directory = parent.unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|source| TlsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.write_all(bytes).map_err(|source| TlsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.as_file().sync_all().map_err(|source| TlsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(0o600);
        temp.as_file()
            .set_permissions(permissions.clone())
            .map_err(|source| TlsError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        temp.persist(path).map_err(|error| TlsError::Io {
            path: path.to_path_buf(),
            source: error.error,
        })?;
        fs::set_permissions(path, permissions).map_err(|source| TlsError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    #[cfg(not(unix))]
    {
        temp.persist(path).map_err(|error| TlsError::Io {
            path: path.to_path_buf(),
            source: error.error,
        })?;
    }
    Ok(())
}

fn ca_params() -> CertificateParams {
    let now = OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, CA_SUBJECT);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.use_authority_key_identifier_extension = true;
    params.not_before = now - TimeDuration::days(1);
    params.not_after = now + TimeDuration::days(CA_VALIDITY_DAYS);
    params
}

fn leaf_params(host: &str) -> Result<CertificateParams, TlsError> {
    let now = OffsetDateTime::now_utc();
    let mut params = CertificateParams::new(vec![host.to_owned()])
        .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, host);
    params.is_ca = IsCa::NoCa;
    params.use_authority_key_identifier_extension = true;
    params.not_before = now - TimeDuration::days(1);
    params.not_after = now + TimeDuration::days(LEAF_VALIDITY_DAYS);
    Ok(params)
}

fn generate_rsa_key() -> Result<(KeyPair, Vec<u8>), TlsError> {
    use rsa::pkcs8::EncodePrivateKey;

    let mut rng = getrandom::SysRng;
    let key = rsa::PrivateKey::new(&mut rng, 2048)
        .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    let der = key
        .to_pkcs8_der()
        .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    let pkcs8 = der.as_bytes().to_vec();
    let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(
        &PrivatePkcs8KeyDer::from(pkcs8.clone()),
        &PKCS_RSA_SHA256,
    )
    .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    Ok((key_pair, pkcs8))
}

fn key_pair_from_der(key: &PrivateKeyDer<'static>) -> Result<KeyPair, TlsError> {
    for algorithm in [
        &PKCS_RSA_SHA256,
        &PKCS_ECDSA_P256_SHA256,
        &PKCS_ECDSA_P384_SHA384,
        &PKCS_ED25519,
    ] {
        if let Ok(key_pair) = KeyPair::from_der_and_sign_algo(key, algorithm) {
            return Ok(key_pair);
        }
    }
    Err(TlsError::CertificateAuthority(
        "unsupported certificate authority private key algorithm".to_owned(),
    ))
}

fn private_key_pkcs8(key: PrivateKeyDer<'static>) -> Vec<u8> {
    match key {
        PrivateKeyDer::Pkcs8(key) => key.secret_pkcs8_der().to_vec(),
        PrivateKeyDer::Pkcs1(key) => key.secret_pkcs1_der().to_vec(),
        PrivateKeyDer::Sec1(key) => key.secret_sec1_der().to_vec(),
        _ => Vec::new(),
    }
}

fn normalise_host(host: &str) -> String {
    let host = host.trim();
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.parse::<IpAddr>().is_ok() {
        host.to_owned()
    } else {
        host.to_ascii_lowercase()
    }
}

/// Encodes a DER certificate as PEM with 64-character lines and CRLF endings.
pub fn encode_pem_mime(der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let mut output = String::with_capacity(encoded.len() + 64);
    output.push_str("-----BEGIN CERTIFICATE-----\r\n");
    for chunk in encoded.as_bytes().chunks(64) {
        output.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        output.push_str("\r\n");
    }
    output.push_str("-----END CERTIFICATE-----");
    output
}

/// Generates a self-signed certificate and key for the HTTPS listener when no
/// keystore is supplied.
pub fn generate_self_signed_material(
    hosts: &[String],
) -> Result<super::keystore::LoadedKeyMaterial, TlsError> {
    let (key_pair, private_key_pkcs8) = generate_rsa_key()?;
    let san = if hosts.is_empty() {
        vec!["localhost".to_owned()]
    } else {
        hosts.to_vec()
    };
    let mut params = CertificateParams::new(san)
        .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    params.is_ca = IsCa::NoCa;
    params.not_before = OffsetDateTime::now_utc() - TimeDuration::days(1);
    params.not_after = OffsetDateTime::now_utc() + TimeDuration::days(LEAF_VALIDITY_DAYS);
    let certificate = params
        .self_signed(&key_pair)
        .map_err(|error| TlsError::CertificateGeneration(error.to_string()))?;
    Ok(super::keystore::LoadedKeyMaterial {
        cert_chain: vec![certificate.der().clone()],
        private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(private_key_pkcs8)),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{CertificateAuthority, LeafCacheOptions, LeafCertCache, LeafKeyKind};

    #[test]
    fn generated_ca_and_leaf_have_expected_shape() {
        let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
        assert!(ca.ca_pem().starts_with("-----BEGIN CERTIFICATE-----\r\n"));
        assert!(!ca.ca_pem().contains("PRIVATE KEY"));

        let leaf = ca.generate_leaf("example.test").expect("leaf");
        assert!(leaf.cert.len() >= 2);
        assert_eq!(leaf.cert[1].as_ref(), ca.ca_der());
    }

    #[test]
    fn cache_reuses_certificates_per_host() {
        let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
        let cache = LeafCertCache::new(ca, LeafCacheOptions::default());
        let first = cache
            .get("example.test", LeafKeyKind::Rsa2048)
            .expect("first");
        let second = cache
            .get("EXAMPLE.test.", LeafKeyKind::Rsa2048)
            .expect("second");
        assert!(Arc::ptr_eq(&first, &second));
        let other = cache
            .get("other.test", LeafKeyKind::Rsa2048)
            .expect("other");
        assert!(!Arc::ptr_eq(&first, &other));
    }
}
