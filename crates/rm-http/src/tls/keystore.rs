// SPDX-License-Identifier: Apache-2.0

//! Keystore and truststore loading for JKS, PKCS#12 and PEM files.
//!
//! Passwords are held in [`SecretString`] values and never included in error
//! messages or debug output.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jks::{
    Certificate as JksCertificate, KeyStore as JksKeyStore, KeyStoreOptions,
    PrivateKeyEntry as JksPrivateKeyEntry,
};
use p12_keystore::{
    Certificate as P12Certificate, KeyStore as P12KeyStore, KeyStoreEntry as P12Entry,
    Pkcs12ImportPolicy, PrivateKey as P12PrivateKey, PrivateKeyChain as P12PrivateKeyChain,
};
use rm_core::{KeyStoreType, SecretString};
use rustls::RootCertStore;
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer,
};
use thiserror::Error;

/// Settings for a keystore or truststore file.
#[derive(Clone, Debug)]
pub struct KeyStoreSettings {
    /// Path to the file.
    pub path: PathBuf,
    /// Store password.
    pub password: SecretString,
    /// Password protecting private keys. Defaults to the store password.
    pub key_password: Option<SecretString>,
    /// Store format.
    pub kind: KeyStoreType,
}

impl KeyStoreSettings {
    /// Creates settings with the store password also used for keys.
    pub fn new(
        path: impl Into<PathBuf>,
        password: impl Into<SecretString>,
        kind: KeyStoreType,
    ) -> Self {
        Self {
            path: path.into(),
            password: password.into(),
            key_password: None,
            kind,
        }
    }

    /// Overrides the private key password.
    #[must_use]
    pub fn with_key_password(mut self, password: impl Into<SecretString>) -> Self {
        self.key_password = Some(password.into());
        self
    }

    fn key_password(&self) -> &SecretString {
        self.key_password.as_ref().unwrap_or(&self.password)
    }
}

/// Private key and certificate chain loaded from a keystore.
pub struct LoadedKeyMaterial {
    /// Certificate chain, leaf first.
    pub cert_chain: Vec<CertificateDer<'static>>,
    /// Private key.
    pub private_key: PrivateKeyDer<'static>,
}

impl std::fmt::Debug for LoadedKeyMaterial {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoadedKeyMaterial")
            .field("certificates", &self.cert_chain.len())
            .field("private_key", &"<redacted>")
            .finish()
    }
}

/// Errors produced while loading TLS material or building TLS configuration.
#[derive(Debug, Error)]
pub enum TlsError {
    /// A keystore or truststore file could not be read.
    #[error("failed to read TLS file {path}: {source}")]
    Io {
        /// File path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The configured keystore type is not supported for this operation.
    #[error("TLS file {path} has an unsupported keystore type {kind}")]
    UnsupportedType {
        /// File path.
        path: PathBuf,
        /// Configured type.
        kind: &'static str,
    },

    /// A keystore or truststore could not be parsed.
    #[error("failed to load TLS file {path}: wrong password or corrupt store")]
    InvalidStore {
        /// File path.
        path: PathBuf,
    },

    /// The private key password did not unlock the key.
    #[error("failed to load private key from {path}: wrong key manager password")]
    InvalidKeyPassword {
        /// File path.
        path: PathBuf,
    },

    /// The keystore did not contain a private key.
    #[error("keystore {path} does not contain a private key entry")]
    NoPrivateKey {
        /// File path.
        path: PathBuf,
    },

    /// The PEM file did not contain a usable private key.
    #[error("PEM file {path} does not contain an unencrypted private key")]
    NoPemPrivateKey {
        /// File path.
        path: PathBuf,
    },

    /// The PEM file contained an encrypted private key.
    #[error("PEM file {path} contains an encrypted private key, which is not supported")]
    EncryptedPemKey {
        /// File path.
        path: PathBuf,
    },

    /// A certificate authority could not be generated or loaded.
    #[error("certificate authority error: {0}")]
    CertificateAuthority(String),

    /// Certificate generation failed.
    #[error("failed to generate certificate: {0}")]
    CertificateGeneration(String),

    /// Client authentication was configured without a truststore.
    #[error("client authentication requires an HTTPS truststore")]
    ClientAuthWithoutTrustStore,

    /// The rustls configuration was rejected.
    #[error("invalid TLS configuration: {0}")]
    Configuration(String),

    /// The configured CA keystore does not contain a usable CA key entry.
    #[error("CA keystore {path} does not contain a certificate authority key entry")]
    NoCertificateAuthority {
        /// File path.
        path: PathBuf,
    },
}

impl TlsError {
    pub(crate) fn invalid_store(path: &Path) -> Self {
        Self::InvalidStore {
            path: path.to_path_buf(),
        }
    }
}

/// Loads a private key and certificate chain from a keystore.
pub fn load_key_material(settings: &KeyStoreSettings) -> Result<LoadedKeyMaterial, TlsError> {
    let bytes = fs::read(&settings.path).map_err(|source| TlsError::Io {
        path: settings.path.clone(),
        source,
    })?;

    match settings.kind {
        KeyStoreType::Pem => load_pem_material(&settings.path, &bytes),
        KeyStoreType::Jks => load_jks_material(settings, &bytes),
        KeyStoreType::Pkcs12 => load_pkcs12_material(settings, &bytes),
    }
}

/// Loads trusted certificates from an optional store together with system
/// roots. When `settings` is `None`, only system roots are loaded.
pub fn load_root_store(
    settings: Option<&KeyStoreSettings>,
) -> Result<Arc<RootCertStore>, TlsError> {
    let mut roots = RootCertStore::empty();
    add_system_roots(&mut roots);

    if let Some(settings) = settings {
        let bytes = fs::read(&settings.path).map_err(|source| TlsError::Io {
            path: settings.path.clone(),
            source,
        })?;
        match settings.kind {
            KeyStoreType::Pem => add_pem_roots(&settings.path, &bytes, &mut roots)?,
            KeyStoreType::Jks => add_jks_roots(settings, &bytes, &mut roots)?,
            KeyStoreType::Pkcs12 => add_pkcs12_roots(settings, &bytes, &mut roots)?,
        }
    }

    Ok(Arc::new(roots))
}

/// Loads trusted certificates from a store without adding system roots.
pub fn load_explicit_root_store(
    settings: &KeyStoreSettings,
) -> Result<Arc<RootCertStore>, TlsError> {
    let bytes = fs::read(&settings.path).map_err(|source| TlsError::Io {
        path: settings.path.clone(),
        source,
    })?;
    let mut roots = RootCertStore::empty();
    match settings.kind {
        KeyStoreType::Pem => add_pem_roots(&settings.path, &bytes, &mut roots)?,
        KeyStoreType::Jks => add_jks_roots(settings, &bytes, &mut roots)?,
        KeyStoreType::Pkcs12 => add_pkcs12_roots(settings, &bytes, &mut roots)?,
    }
    Ok(Arc::new(roots))
}

fn load_jks_material(
    settings: &KeyStoreSettings,
    bytes: &[u8],
) -> Result<LoadedKeyMaterial, TlsError> {
    let mut store = jks_keystore();
    store
        .load(
            Cursor::new(bytes),
            settings.password.expose_secret().as_bytes(),
        )
        .map_err(|_| TlsError::invalid_store(&settings.path))?;

    let alias = store
        .aliases()
        .into_iter()
        .find(|alias| store.is_private_key_entry(alias))
        .ok_or_else(|| TlsError::NoPrivateKey {
            path: settings.path.clone(),
        })?;
    let entry = store
        .get_private_key_entry(&alias, settings.key_password().expose_secret().as_bytes())
        .map_err(|_| TlsError::InvalidKeyPassword {
            path: settings.path.clone(),
        })?;

    Ok(LoadedKeyMaterial {
        cert_chain: entry
            .certificate_chain
            .iter()
            .map(|cert| CertificateDer::from(cert.content.clone()))
            .collect(),
        private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(entry.private_key)),
    })
}

fn load_pkcs12_material(
    settings: &KeyStoreSettings,
    bytes: &[u8],
) -> Result<LoadedKeyMaterial, TlsError> {
    let store = P12KeyStore::from_pkcs12(
        bytes,
        settings.password.expose_secret(),
        Pkcs12ImportPolicy::Relaxed,
    )
    .map_err(|_| TlsError::invalid_store(&settings.path))?;
    let (_, chain) = store
        .private_key_chain()
        .ok_or_else(|| TlsError::NoPrivateKey {
            path: settings.path.clone(),
        })?;
    Ok(LoadedKeyMaterial {
        cert_chain: chain
            .certs()
            .iter()
            .map(|cert| CertificateDer::from(cert.as_der().to_vec()))
            .collect(),
        private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(chain.key().as_der().to_vec())),
    })
}

fn load_pem_material(path: &Path, bytes: &[u8]) -> Result<LoadedKeyMaterial, TlsError> {
    let text = std::str::from_utf8(bytes).map_err(|_| TlsError::invalid_store(path))?;
    let blocks = decode_pem_blocks(path, text)?;

    let mut cert_chain = Vec::new();
    let mut private_key = None;
    for (label, der) in blocks {
        match label.as_str() {
            "CERTIFICATE" | "X509 CERTIFICATE" => {
                cert_chain.push(CertificateDer::from(der));
            }
            "PRIVATE KEY" => {
                private_key = Some(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der)));
            }
            "RSA PRIVATE KEY" => {
                private_key = Some(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(der)));
            }
            "EC PRIVATE KEY" => {
                private_key = Some(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der)));
            }
            "ENCRYPTED PRIVATE KEY" => {
                return Err(TlsError::EncryptedPemKey {
                    path: path.to_path_buf(),
                });
            }
            _ => {}
        }
    }

    if cert_chain.is_empty() {
        return Err(TlsError::invalid_store(path));
    }
    let private_key = private_key.ok_or_else(|| TlsError::NoPemPrivateKey {
        path: path.to_path_buf(),
    })?;
    Ok(LoadedKeyMaterial {
        cert_chain,
        private_key,
    })
}

fn add_jks_roots(
    settings: &KeyStoreSettings,
    bytes: &[u8],
    roots: &mut RootCertStore,
) -> Result<(), TlsError> {
    let mut store = jks_keystore();
    store
        .load(
            Cursor::new(bytes),
            settings.password.expose_secret().as_bytes(),
        )
        .map_err(|_| TlsError::invalid_store(&settings.path))?;
    for alias in store.aliases() {
        if store.is_trusted_certificate_entry(&alias) {
            if let Ok(entry) = store.get_trusted_certificate_entry(&alias) {
                add_root(roots, entry.certificate.content);
            }
        } else if let Ok(chain) = store.get_private_key_entry_certificate_chain(&alias) {
            for cert in chain {
                add_root(roots, cert.content);
            }
        }
    }
    Ok(())
}

fn add_pkcs12_roots(
    settings: &KeyStoreSettings,
    bytes: &[u8],
    roots: &mut RootCertStore,
) -> Result<(), TlsError> {
    let store = P12KeyStore::from_pkcs12(
        bytes,
        settings.password.expose_secret(),
        Pkcs12ImportPolicy::Relaxed,
    )
    .map_err(|_| TlsError::invalid_store(&settings.path))?;
    for (_, entry) in store.entries() {
        match entry {
            P12Entry::PrivateKeyChain(chain) => {
                for cert in chain.certs() {
                    add_root(roots, cert.as_der().to_vec());
                }
            }
            P12Entry::Certificate(cert) => add_root(roots, cert.as_der().to_vec()),
            P12Entry::Secret(_) => {}
        }
    }
    Ok(())
}

fn add_pem_roots(path: &Path, bytes: &[u8], roots: &mut RootCertStore) -> Result<(), TlsError> {
    let text = std::str::from_utf8(bytes).map_err(|_| TlsError::invalid_store(path))?;
    for (label, der) in decode_pem_blocks(path, text)? {
        if label == "CERTIFICATE" || label == "X509 CERTIFICATE" {
            add_root(roots, der);
        }
    }
    Ok(())
}

fn add_root(roots: &mut RootCertStore, der: Vec<u8>) {
    if let Err(error) = roots.add(CertificateDer::from(der)) {
        tracing::warn!(%error, "ignoring invalid trusted certificate");
    }
}

fn add_system_roots(roots: &mut RootCertStore) {
    let result = rustls_native_certs::load_native_certs();
    for error in result.errors {
        tracing::debug!(%error, "failed to load a system root certificate");
    }
    for cert in result.certs {
        if let Err(error) = roots.add(cert) {
            tracing::debug!(%error, "ignoring invalid system root certificate");
        }
    }
}

fn jks_keystore() -> JksKeyStore {
    JksKeyStore::with_options(KeyStoreOptions {
        min_password_len: 0,
        ..KeyStoreOptions::default()
    })
}

/// Writes a private key and certificate chain to a JKS or PKCS#12 store.
pub(crate) fn save_key_store(
    settings: &KeyStoreSettings,
    private_key: &[u8],
    cert_der: &[u8],
) -> Result<Vec<u8>, TlsError> {
    match settings.kind {
        KeyStoreType::Jks => {
            let mut store = jks_keystore();
            store
                .set_private_key_entry(
                    "rmock-ca",
                    JksPrivateKeyEntry {
                        creation_time: SystemTime::now(),
                        private_key: private_key.to_vec(),
                        certificate_chain: vec![JksCertificate {
                            cert_type: "X509".to_owned(),
                            content: cert_der.to_vec(),
                        }],
                    },
                    settings.password.expose_secret().as_bytes(),
                )
                .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;
            let mut output = Vec::new();
            store
                .store(&mut output, settings.password.expose_secret().as_bytes())
                .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;
            Ok(output)
        }
        KeyStoreType::Pkcs12 => {
            let mut store = P12KeyStore::new();
            let key = P12PrivateKey::from_der(private_key)
                .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;
            let cert = P12Certificate::from_der(cert_der)
                .map_err(|error| TlsError::CertificateAuthority(error.to_string()))?;
            store.add_entry(
                "rmock-ca",
                P12Entry::PrivateKeyChain(P12PrivateKeyChain::new("rmock-ca", key, [cert])),
            );
            store
                .writer(settings.password.expose_secret())
                .write()
                .map_err(|error| TlsError::CertificateAuthority(error.to_string()))
        }
        KeyStoreType::Pem => {
            let key = encode_pem("PRIVATE KEY", private_key);
            let cert = encode_pem("CERTIFICATE", cert_der);
            Ok(format!("{key}{cert}").into_bytes())
        }
    }
}

/// Encodes DER bytes as a PEM block with 64-character lines and LF endings.
pub(crate) fn encode_pem(label: &str, der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let mut output = format!("-----BEGIN {label}-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        output.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        output.push('\n');
    }
    output.push_str(&format!("-----END {label}-----\n"));
    output
}

fn decode_pem_blocks(path: &Path, text: &str) -> Result<Vec<(String, Vec<u8>)>, TlsError> {
    let mut blocks = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let Some(label) = line
            .strip_prefix("-----BEGIN ")
            .and_then(|line| line.strip_suffix("-----"))
        else {
            continue;
        };
        let mut encoded = String::new();
        let mut terminated = false;
        for line in lines.by_ref() {
            let line = line.trim();
            if line == format!("-----END {label}-----") {
                terminated = true;
                break;
            }
            encoded.push_str(line);
        }
        if !terminated {
            return Err(TlsError::invalid_store(path));
        }
        let der = STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| TlsError::invalid_store(path))?;
        blocks.push((label.to_owned(), der));
    }
    Ok(blocks)
}

/// Re-export of the JKS trusted certificate entry name used by tests.
#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::KeyStoreSettings;
    use rm_core::KeyStoreType;

    #[test]
    fn settings_redact_passwords() {
        let settings = KeyStoreSettings::new("store.jks", "secret", KeyStoreType::Jks)
            .with_key_password("key");
        let debug = format!("{settings:?}");
        assert!(!debug.contains("secret"));
        assert!(!debug.contains("key)"));
    }
}
