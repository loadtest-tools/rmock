// SPDX-License-Identifier: Apache-2.0

use std::{
    collections::BTreeMap,
    fs, io,
    net::IpAddr,
    path::{Component, Path as FsPath, PathBuf},
    sync::{
        Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use jiff::Timestamp;
use rand::{Rng as _, RngCore, SeedableRng, rngs::StdRng};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    error::UpstreamError,
    http::{Request, Response},
};

/// Source of the current time.
pub trait Clock: Send + Sync {
    /// Returns the current UTC timestamp.
    fn now(&self) -> Timestamp;
}

/// Wall-clock implementation of [`Clock`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// Fixed clock for deterministic tests.
#[derive(Clone, Debug)]
pub struct FixedClock {
    now: Timestamp,
}

impl FixedClock {
    /// Creates a fixed clock.
    pub fn new(now: Timestamp) -> Self {
        Self { now }
    }

    /// Creates a fixed clock from a Unix timestamp in milliseconds.
    pub fn from_millis(millis: i64) -> Self {
        let now = Timestamp::from_millisecond(millis).unwrap_or(Timestamp::UNIX_EPOCH);
        Self { now }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.now
    }
}

/// Source of unique identifiers.
pub trait IdGenerator: Send + Sync {
    /// Returns the next UUID.
    fn next_uuid(&self) -> Uuid;
}

/// Random UUID generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct UuidGenerator;

impl IdGenerator for UuidGenerator {
    fn next_uuid(&self) -> Uuid {
        Uuid::new_v4()
    }
}

/// Monotonic, deterministic UUID generator for tests.
#[derive(Debug, Default)]
pub struct SequentialIdGenerator {
    next: AtomicU64,
}

impl SequentialIdGenerator {
    /// Creates a generator starting at one.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the next numeric counter value.
    pub fn next_counter(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }
}

impl IdGenerator for SequentialIdGenerator {
    fn next_uuid(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.next_counter()))
    }
}

/// Random number source.
pub trait Rng: Send + Sync {
    /// Returns an unsigned 64-bit random value.
    fn next_u64(&self) -> u64;

    /// Returns a random `f64` in `[0, 1)`.
    fn next_f64(&self) -> f64;

    /// Returns a random value in `[low, high)`.
    fn gen_range(&self, low: u64, high: u64) -> u64;
}

/// Thread-safe system random source.
#[derive(Debug)]
pub struct SystemRng {
    inner: Mutex<StdRng>,
}

impl SystemRng {
    /// Creates a random source seeded from the operating system.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StdRng::from_entropy()),
        }
    }
}

impl Default for SystemRng {
    fn default() -> Self {
        Self::new()
    }
}

impl Rng for SystemRng {
    fn next_u64(&self) -> u64 {
        with_rng(&self.inner, RngCore::next_u64)
    }

    fn next_f64(&self) -> f64 {
        with_rng(&self.inner, |rng| rng.gen_range(0.0..1.0))
    }

    fn gen_range(&self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        with_rng(&self.inner, |rng| rng.gen_range(low..high))
    }
}

/// Deterministic random source for tests.
#[derive(Debug)]
pub struct SeededRng {
    inner: Mutex<StdRng>,
}

impl SeededRng {
    /// Creates a deterministic random source.
    pub fn new(seed: u64) -> Self {
        Self {
            inner: Mutex::new(StdRng::seed_from_u64(seed)),
        }
    }
}

impl Rng for SeededRng {
    fn next_u64(&self) -> u64 {
        with_rng(&self.inner, RngCore::next_u64)
    }

    fn next_f64(&self) -> f64 {
        with_rng(&self.inner, |rng| rng.gen_range(0.0..1.0))
    }

    fn gen_range(&self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        with_rng(&self.inner, |rng| rng.gen_range(low..high))
    }
}

fn with_rng<T>(mutex: &Mutex<StdRng>, operation: impl FnOnce(&mut StdRng) -> T) -> T {
    let mut rng = mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    operation(&mut rng)
}

/// User-facing event sink.
pub trait Notifier: Send + Sync {
    /// Records an informational message.
    fn info(&self, message: &str);

    /// Records an error with an optional source.
    fn error(&self, message: &str, error: Option<&(dyn std::error::Error + 'static)>);
}

/// Notifier that discards all messages.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn info(&self, _message: &str) {}

    fn error(&self, _message: &str, _error: Option<&(dyn std::error::Error + 'static)>) {}
}

/// Captured notifier event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotifierEvent {
    /// Informational message.
    Info(String),
    /// Error message with an optional detail.
    Error {
        /// Error message.
        message: String,
        /// Source error rendered as text.
        detail: Option<String>,
    },
}

/// In-memory notifier for tests.
#[derive(Debug, Default)]
pub struct CapturingNotifier {
    events: Mutex<Vec<NotifierEvent>>,
}

impl CapturingNotifier {
    /// Creates an empty capturing notifier.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a snapshot of captured events.
    pub fn events(&self) -> Vec<NotifierEvent> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Clears captured events.
    pub fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

impl Notifier for CapturingNotifier {
    fn info(&self, message: &str) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(NotifierEvent::Info(message.to_owned()));
    }

    fn error(&self, message: &str, error: Option<&(dyn std::error::Error + 'static)>) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(NotifierEvent::Error {
                message: message.to_owned(),
                detail: error.map(ToString::to_string),
            });
    }
}

/// Errors produced by file and blob stores.
#[derive(Debug, Error)]
pub enum FileSourceError {
    /// An I/O operation failed.
    #[error("file operation failed for {path}: {source}")]
    Io {
        /// Path being accessed.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// A path attempted to escape the configured root.
    #[error("path is outside the configured root: {0}")]
    InvalidPath(PathBuf),
    /// The file was not found.
    #[error("file not found: {0}")]
    NotFound(PathBuf),
    /// File contents were not valid UTF-8.
    #[error("file is not valid UTF-8: {0}")]
    InvalidUtf8(PathBuf),
}

/// Read/write access to a directory tree.
pub trait FileSource: Send + Sync {
    /// Returns true when a path exists.
    fn exists(&self, path: &FsPath) -> bool;

    /// Reads a file.
    fn read(&self, path: &FsPath) -> Result<Vec<u8>, FileSourceError>;

    /// Reads a UTF-8 text file.
    fn read_text(&self, path: &FsPath) -> Result<String, FileSourceError>;

    /// Writes a file, creating parent directories.
    fn write(&self, path: &FsPath, data: &[u8]) -> Result<(), FileSourceError>;

    /// Writes a UTF-8 text file.
    fn write_text(&self, path: &FsPath, data: &str) -> Result<(), FileSourceError> {
        self.write(path, data.as_bytes())
    }

    /// Deletes a file.
    fn delete(&self, path: &FsPath) -> Result<(), FileSourceError>;

    /// Lists entries in a directory.
    fn list(&self, path: &FsPath) -> Result<Vec<String>, FileSourceError>;
}

/// File source rooted at a filesystem directory.
#[derive(Clone, Debug)]
pub struct FsFileSource {
    root: PathBuf,
}

impl FsFileSource {
    /// Creates a file source rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Returns the configured root.
    pub fn root(&self) -> &FsPath {
        &self.root
    }

    fn resolve(&self, path: &FsPath) -> Result<PathBuf, FileSourceError> {
        if path.is_absolute() {
            return Err(FileSourceError::InvalidPath(path.to_owned()));
        }

        let mut resolved = self.root.clone();
        for component in path.components() {
            match component {
                Component::Normal(part) => resolved.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FileSourceError::InvalidPath(path.to_owned()));
                }
            }
        }
        Ok(resolved)
    }
}

impl FileSource for FsFileSource {
    fn exists(&self, path: &FsPath) -> bool {
        self.resolve(path).is_ok_and(|resolved| resolved.exists())
    }

    fn read(&self, path: &FsPath) -> Result<Vec<u8>, FileSourceError> {
        let resolved = self.resolve(path)?;
        fs::read(&resolved).map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                FileSourceError::NotFound(resolved)
            } else {
                FileSourceError::Io {
                    path: resolved,
                    source,
                }
            }
        })
    }

    fn read_text(&self, path: &FsPath) -> Result<String, FileSourceError> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|_| FileSourceError::InvalidUtf8(path.to_owned()))
    }

    fn write(&self, path: &FsPath, data: &[u8]) -> Result<(), FileSourceError> {
        let resolved = self.resolve(path)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent).map_err(|source| FileSourceError::Io {
                path: parent.to_owned(),
                source,
            })?;
        }
        fs::write(&resolved, data).map_err(|source| FileSourceError::Io {
            path: resolved,
            source,
        })
    }

    fn delete(&self, path: &FsPath) -> Result<(), FileSourceError> {
        let resolved = self.resolve(path)?;
        fs::remove_file(&resolved).map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                FileSourceError::NotFound(resolved)
            } else {
                FileSourceError::Io {
                    path: resolved,
                    source,
                }
            }
        })
    }

    fn list(&self, path: &FsPath) -> Result<Vec<String>, FileSourceError> {
        let resolved = self.resolve(path)?;
        let entries = fs::read_dir(&resolved).map_err(|source| FileSourceError::Io {
            path: resolved,
            source,
        })?;

        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| FileSourceError::Io {
                path: self.root.clone(),
                source,
            })?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }
}

/// In-memory file source for tests.
#[derive(Debug, Default)]
pub struct InMemoryFileSource {
    files: RwLock<BTreeMap<PathBuf, Vec<u8>>>,
}

impl InMemoryFileSource {
    /// Creates an empty in-memory file source.
    pub fn new() -> Self {
        Self::default()
    }
}

impl FileSource for InMemoryFileSource {
    fn exists(&self, path: &FsPath) -> bool {
        self.files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(path)
    }

    fn read(&self, path: &FsPath) -> Result<Vec<u8>, FileSourceError> {
        self.files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(path)
            .cloned()
            .ok_or_else(|| FileSourceError::NotFound(path.to_owned()))
    }

    fn read_text(&self, path: &FsPath) -> Result<String, FileSourceError> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|_| FileSourceError::InvalidUtf8(path.to_owned()))
    }

    fn write(&self, path: &FsPath, data: &[u8]) -> Result<(), FileSourceError> {
        self.files
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.to_owned(), data.to_vec());
        Ok(())
    }

    fn delete(&self, path: &FsPath) -> Result<(), FileSourceError> {
        let removed = self
            .files
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(path);
        if removed.is_some() {
            Ok(())
        } else {
            Err(FileSourceError::NotFound(path.to_owned()))
        }
    }

    fn list(&self, path: &FsPath) -> Result<Vec<String>, FileSourceError> {
        let prefix = if path == FsPath::new(".") {
            PathBuf::new()
        } else {
            path.to_owned()
        };
        let mut names: Vec<String> = self
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .filter_map(|candidate| {
                let relative = candidate.strip_prefix(&prefix).ok()?;
                relative
                    .components()
                    .next()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
            })
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }
}

/// Binary blob storage addressed by string keys.
pub trait BlobStore: Send + Sync {
    /// Returns a blob or `None` when absent.
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, FileSourceError>;

    /// Stores a blob.
    fn put(&self, key: &str, data: &[u8]) -> Result<(), FileSourceError>;

    /// Deletes a blob.
    fn delete(&self, key: &str) -> Result<(), FileSourceError>;

    /// Lists blob keys.
    fn list(&self) -> Result<Vec<String>, FileSourceError>;
}

/// In-memory blob store.
#[derive(Debug, Default)]
pub struct InMemoryBlobStore {
    blobs: RwLock<BTreeMap<String, Vec<u8>>>,
}

impl InMemoryBlobStore {
    /// Creates an empty blob store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl BlobStore for InMemoryBlobStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, FileSourceError> {
        Ok(self
            .blobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned())
    }

    fn put(&self, key: &str, data: &[u8]) -> Result<(), FileSourceError> {
        self.blobs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_owned(), data.to_vec());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), FileSourceError> {
        self.blobs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
        Ok(())
    }

    fn list(&self) -> Result<Vec<String>, FileSourceError> {
        let mut keys: Vec<String> = self
            .blobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    }
}

/// Upstream HTTP client abstraction.
#[async_trait]
pub trait HttpClient: Send + Sync {
    /// Executes a request against an upstream service.
    async fn execute(&self, request: Request) -> Result<Response, HttpError>;
}

/// HTTP server lifecycle abstraction.
#[async_trait]
pub trait HttpServer: Send + Sync {
    /// Starts the server.
    async fn start(&self) -> Result<(), HttpServerError>;

    /// Stops the server.
    async fn shutdown(&self) -> Result<(), HttpServerError>;
}

/// Error returned by HTTP clients.
#[derive(Debug, Error)]
pub enum HttpError {
    /// Upstream request failed.
    #[error("upstream request failed: {0:?}")]
    Upstream(UpstreamError),
}

/// Error returned by HTTP servers.
#[derive(Debug, Error)]
pub enum HttpServerError {
    /// Server could not start.
    #[error("server failed to start: {0}")]
    Start(String),
    /// Server could not stop.
    #[error("server failed to stop: {0}")]
    Shutdown(String),
}

/// Marker trait for pluggable stores.
pub trait Store: Send + Sync {
    /// Returns a human-readable store name.
    fn name(&self) -> &str;
}

/// Returns the current Unix timestamp in milliseconds.
pub fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

/// Parses an IP address with a helpful error.
pub fn parse_ip(value: &str) -> Result<IpAddr, std::net::AddrParseError> {
    value.parse()
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use super::{
        BlobStore, CapturingNotifier, FileSource, FsFileSource, IdGenerator, InMemoryBlobStore,
        InMemoryFileSource, Notifier, NotifierEvent, Rng, SeededRng, SequentialIdGenerator,
    };

    #[test]
    fn sequential_ids_start_at_one() {
        let ids = SequentialIdGenerator::new();
        assert_eq!(ids.next_uuid(), uuid::Uuid::from_u128(1));
        assert_eq!(ids.next_uuid(), uuid::Uuid::from_u128(2));
    }

    #[test]
    fn seeded_rng_is_deterministic() {
        let first = SeededRng::new(42);
        let second = SeededRng::new(42);
        assert_eq!(first.next_u64(), second.next_u64());
        assert_eq!(first.gen_range(10, 20), second.gen_range(10, 20));
    }

    #[test]
    fn capturing_notifier_records_events() {
        let notifier = CapturingNotifier::new();
        notifier.info("hello");
        notifier.error("bad", None);
        assert_eq!(
            notifier.events(),
            vec![
                NotifierEvent::Info("hello".to_owned()),
                NotifierEvent::Error {
                    message: "bad".to_owned(),
                    detail: None
                }
            ]
        );
    }

    #[test]
    fn fs_file_source_rejects_parent_traversal() {
        let source = FsFileSource::new(".");
        assert!(source.read(Path::new("../secret")).is_err());
    }

    #[test]
    fn fs_file_source_roundtrips() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = FsFileSource::new(dir.path());
        source
            .write_text(Path::new("nested/file.txt"), "hello")
            .expect("write");
        assert!(source.exists(Path::new("nested/file.txt")));
        assert_eq!(
            source
                .read_text(Path::new("nested/file.txt"))
                .expect("read"),
            "hello"
        );
        assert_eq!(
            source.list(Path::new(".")).expect("list"),
            vec!["nested".to_owned()]
        );
    }

    #[test]
    fn in_memory_sources_roundtrip() {
        let files = InMemoryFileSource::new();
        files.write(Path::new("a.txt"), b"hello").expect("write");
        assert_eq!(files.read(Path::new("a.txt")).expect("read"), b"hello");

        let blobs = Arc::new(InMemoryBlobStore::new());
        blobs.put("key", b"value").expect("put");
        assert_eq!(blobs.get("key").expect("get"), Some(b"value".to_vec()));
    }
}
