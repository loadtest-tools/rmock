// SPDX-License-Identifier: Apache-2.0

//! Helpers shared by Rmock integration tests.
//!
//! The crate provides an embedded test server with automatic shutdown, HTTP
//! assertions, fixture loading and a synchronous wrapper for ordinary
//! `#[test]` functions.
//!
//! ```no_run
//! use serde_json::json;
//! use rm_test::{block_on, dsl::*, TestServer};
//!
//! let server = TestServer::start_blocking().expect("server");
//! let _stub = block_on(
//!     server
//!         .stub_for(get(url_path_equal_to("/hello"))
//!             .will_return(ok_json(json!({ "message": "Hello" }))))
//!         .register(),
//! )
//! .expect("stub");
//! let response = block_on(server.get("/hello")).expect("request");
//! let _ = response
//!     .assert_status(200)
//!     .assert_json(&json!({ "message": "Hello" }));
//! ```

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use rm_client::{
    AdminClient, ClientError, CountMatchingStrategy, Page, RecordSpec, VerificationError,
    model::NearMiss,
};
use rm_core::{AdminAuth, RmockConfig};
use rm_server::{RmockServer, RmockServerBuilder, ServerError};
use rm_store::StubMapping;
use serde::de::DeserializeOwned;
use serde_json::Value;
use thiserror::Error;

pub use rm_client::{RequestPattern, dsl};

/// Errors produced by the test helpers.
#[derive(Debug, Error)]
pub enum TestServerError {
    /// The embedded server failed to start or stop.
    #[error(transparent)]
    Server(#[from] ServerError),
    /// An admin client call failed.
    #[error(transparent)]
    Client(#[from] ClientError),
    /// The test runtime could not be created.
    #[error("failed to start test runtime: {0}")]
    Runtime(#[source] std::io::Error),
    /// An HTTP request to the test server failed.
    #[error("test HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// Fixture loading failed.
    #[error(transparent)]
    Fixture(#[from] FixtureError),
    /// A filesystem operation failed.
    #[error("test filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    /// The supplied HTTP method token is invalid.
    #[error("invalid HTTP method: {0}")]
    InvalidMethod(String),
    /// A verification expectation was not met.
    #[error(transparent)]
    Verification(#[from] VerificationError),
}

/// Runs a future on a fresh current-thread runtime.
///
/// Use this from ordinary `#[test]` functions. The helper deliberately creates
/// a private runtime so it can be combined with [`TestServer::start_blocking`]
/// or any other Tokio-based component.
pub fn try_block_on<F: std::future::Future>(future: F) -> Result<F::Output, TestServerError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(TestServerError::Runtime)?;
    Ok(runtime.block_on(future))
}

/// Runs a future on a fresh current-thread runtime, panicking on runtime
/// creation failure.
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    match try_block_on(future) {
        Ok(output) => output,
        Err(error) => panic!("{error}"),
    }
}

struct OwnedRuntime(Option<tokio::runtime::Runtime>);

impl OwnedRuntime {
    fn new(runtime: tokio::runtime::Runtime) -> Self {
        Self(Some(runtime))
    }

    fn handle(&self) -> Option<tokio::runtime::Handle> {
        self.0
            .as_ref()
            .map(tokio::runtime::Runtime::handle)
            .cloned()
    }
}

impl Drop for OwnedRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

struct TestServerInner {
    server: Mutex<Option<RmockServer>>,
    base_url: String,
    https_url: Option<String>,
    client: AdminClient,
    http: reqwest::Client,
    root: PathBuf,
    _temp_root: Option<Arc<tempfile::TempDir>>,
}

/// A running test server with automatic shutdown and HTTP helpers.
#[derive(Clone)]
pub struct TestServer {
    inner: Arc<TestServerInner>,
    runtime: Option<Arc<OwnedRuntime>>,
}

impl std::fmt::Debug for TestServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TestServer")
            .field("base_url", &self.inner.base_url)
            .finish_non_exhaustive()
    }
}

impl TestServer {
    /// Starts a server on a dynamic loopback port with a temporary root
    /// directory.
    pub async fn start() -> Result<Self, TestServerError> {
        TestServerBuilder::new().start().await
    }

    /// Starts a server with a custom configuration.
    pub async fn start_with(config: RmockConfig) -> Result<Self, TestServerError> {
        TestServerBuilder::new().config(config).start().await
    }

    /// Starts a server on a private multi-thread runtime and returns a
    /// synchronous handle.
    pub fn start_blocking() -> Result<Self, TestServerError> {
        TestServerBuilder::new().start_blocking()
    }

    /// Creates a builder for a test server.
    pub fn builder() -> TestServerBuilder {
        TestServerBuilder::new()
    }

    /// Returns the base URL without a trailing slash.
    pub fn uri(&self) -> &str {
        &self.inner.base_url
    }

    /// Returns the base URL without a trailing slash.
    pub fn base_url(&self) -> &str {
        &self.inner.base_url
    }

    /// Returns the HTTPS base URL when enabled.
    pub fn https_uri(&self) -> Option<&str> {
        self.inner.https_url.as_deref()
    }

    /// Returns the HTTP port.
    pub fn port(&self) -> u16 {
        self.inner
            .base_url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .unwrap_or_default()
    }

    /// Returns the server root directory.
    pub fn root_dir(&self) -> &Path {
        &self.inner.root
    }

    /// Returns the `__files` directory.
    pub fn files_dir(&self) -> PathBuf {
        self.inner.root.join("__files")
    }

    /// Writes a file into the temporary `__files` directory.
    pub fn write_file(
        &self,
        name: impl AsRef<Path>,
        content: impl AsRef<[u8]>,
    ) -> Result<PathBuf, TestServerError> {
        let path = self.files_dir().join(name.as_ref());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, content)?;
        Ok(path)
    }

    /// Returns an admin client for the server.
    pub fn client(&self) -> AdminClient {
        self.inner.client.clone()
    }

    /// Returns a configured admin client builder for the server.
    pub fn client_builder(&self) -> rm_client::AdminClientBuilder {
        let guard = self
            .inner
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_ref() {
            Some(server) => server.client_builder(),
            None => rm_client::AdminClient::builder(self.uri()),
        }
    }

    /// Returns a reference to the running server, if it has not been stopped.
    pub fn with_server<T>(&self, operation: impl FnOnce(&RmockServer) -> T) -> Option<T> {
        let guard = self
            .inner
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(operation)
    }

    /// Runs a future on the server runtime when available.
    pub fn block_on<F: std::future::Future>(
        &self,
        future: F,
    ) -> Result<F::Output, TestServerError> {
        match self.runtime.as_ref().and_then(|runtime| runtime.handle()) {
            Some(handle) => Ok(handle.block_on(future)),
            None => try_block_on(future),
        }
    }

    /// Creates a stub and returns a guard that removes it on drop.
    pub fn stub_for<M>(&self, mapping: M) -> rm_server::StubGuard
    where
        M: rm_server::IntoStubMapping,
    {
        let guard = self
            .inner
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_ref() {
            Some(server) => server.stub_for(mapping),
            None => rm_server::StubGuard::detached(self.client(), mapping),
        }
    }

    /// Verifies a request count expectation.
    pub async fn verify(
        &self,
        strategy: CountMatchingStrategy,
        pattern: &RequestPattern,
    ) -> Result<(), VerificationError> {
        self.client().verify(strategy, pattern).await
    }

    /// Verifies a request count expectation, panicking with near misses on
    /// failure.
    pub async fn assert_verified(&self, strategy: CountMatchingStrategy, pattern: &RequestPattern) {
        if let Err(error) = self.verify(strategy, pattern).await {
            panic!("{error}");
        }
    }

    /// Counts requests matching a pattern.
    pub async fn count_requests(
        &self,
        pattern: &RequestPattern,
    ) -> Result<rm_client::Count, TestServerError> {
        Ok(self.client().count_requests(pattern).await?)
    }

    /// Finds requests matching a pattern.
    pub async fn find_requests(
        &self,
        pattern: &RequestPattern,
    ) -> Result<Vec<rm_client::LoggedRequest>, TestServerError> {
        Ok(self.client().find_requests(pattern).await?)
    }

    /// Returns near misses for a pattern.
    pub async fn near_misses(
        &self,
        pattern: &RequestPattern,
    ) -> Result<Vec<NearMiss>, TestServerError> {
        Ok(self.client().near_misses_for_pattern(pattern).await?)
    }

    /// Lists scenarios.
    pub async fn scenarios(&self) -> Result<Vec<rm_client::Scenario>, TestServerError> {
        Ok(self.client().get_scenarios().await?)
    }

    /// Starts recording.
    pub async fn start_recording(&self, spec: &RecordSpec) -> Result<(), TestServerError> {
        Ok(self.client().start_recording(spec).await?)
    }

    /// Stops recording.
    pub async fn stop_recording(&self) -> Result<rm_client::SnapshotRecordResult, TestServerError> {
        Ok(self.client().stop_recording().await?)
    }

    /// Loads JSON mappings from a directory into the running server.
    pub async fn load_mappings(
        &self,
        directory: impl Into<PathBuf>,
    ) -> Result<Vec<StubMapping>, TestServerError> {
        let fixtures = FixtureSet::from_dir(directory)?;
        fixtures.load_into(self).await
    }

    /// Loads JSON mappings whose relative path matches a `*` pattern.
    pub async fn load_mappings_matching(
        &self,
        directory: impl Into<PathBuf>,
        pattern: &str,
    ) -> Result<Vec<StubMapping>, TestServerError> {
        let fixtures = FixtureSet::from_dir(directory)?;
        fixtures.matching(pattern).load_into(self).await
    }

    /// Removes the server from the handle and shuts it down.
    pub async fn stop(self) -> Result<(), TestServerError> {
        let server = self
            .inner
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(server) = server {
            server.stop().await?;
        }
        Ok(())
    }

    /// Sends an HTTP request to the test server.
    pub fn request(&self, method: impl Into<String>, path: impl Into<String>) -> TestRequest {
        TestRequest {
            server: self.clone(),
            method: method.into(),
            path: normalize_path(path.into()),
            headers: Vec::new(),
            body: None,
        }
    }

    /// Sends a GET request.
    pub async fn get(&self, path: impl Into<String>) -> Result<TestResponse, TestServerError> {
        self.request("GET", path).send().await
    }

    /// Sends a POST request with a JSON body.
    pub async fn post_json(
        &self,
        path: impl Into<String>,
        body: &Value,
    ) -> Result<TestResponse, TestServerError> {
        self.request("POST", path).json(body).send().await
    }
}

impl Drop for TestServerInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.server.lock()
            && let Some(server) = guard.take()
        {
            server.trigger_shutdown();
        }
    }
}

fn normalize_path(path: String) -> String {
    if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    }
}

/// Builder for a [`TestServer`].
pub struct TestServerBuilder {
    builder: RmockServerBuilder,
    root: Option<PathBuf>,
}

impl std::fmt::Debug for TestServerBuilder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TestServerBuilder")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl Default for TestServerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl TestServerBuilder {
    /// Creates a builder that binds to a dynamic loopback port.
    pub fn new() -> Self {
        Self {
            builder: RmockServerBuilder::new().bind_localhost().port(0),
            root: None,
        }
    }

    /// Sets the HTTP port.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.builder = self.builder.port(port);
        self
    }

    /// Enables HTTPS on a port.
    #[must_use]
    pub fn https_port(mut self, port: u16) -> Self {
        self.builder = self.builder.https_port(port);
        self
    }

    /// Sets the bind address.
    #[must_use]
    pub fn bind_address(mut self, address: std::net::IpAddr) -> Self {
        self.builder = self.builder.bind_address(address);
        self
    }

    /// Sets the root directory. When omitted a temporary directory is used.
    #[must_use]
    pub fn root_dir(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.builder = self.builder.root_dir(path.clone());
        self.root = Some(path);
        self
    }

    /// Sets an explicit `__files` directory.
    #[must_use]
    pub fn files_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.builder = self.builder.files_root(path);
        self
    }

    /// Enables global response templating.
    #[must_use]
    pub fn global_response_templating(mut self, enabled: bool) -> Self {
        self.builder = self.builder.global_response_templating(enabled);
        self
    }

    /// Enables or disables the request journal.
    #[must_use]
    pub fn request_journal_enabled(mut self, enabled: bool) -> Self {
        self.builder = self.builder.request_journal_enabled(enabled);
        self
    }

    /// Sets admin authentication.
    #[must_use]
    pub fn admin_auth(mut self, auth: AdminAuth) -> Self {
        self.builder = self.builder.admin_auth(auth);
        self
    }

    /// Sets the full configuration. Callers should set `port = 0` to keep
    /// tests isolated.
    #[must_use]
    pub fn config(mut self, config: RmockConfig) -> Self {
        self.builder = self.builder.config(config);
        self
    }

    /// Mutates the configuration before startup.
    #[must_use]
    pub fn configure(mut self, configure: impl FnOnce(&mut RmockConfig)) -> Self {
        self.builder = self.builder.configure(configure);
        self
    }

    /// Registers a native extension.
    #[must_use]
    pub fn extension(mut self, extension: Arc<dyn rm_extension_api::Extension>) -> Self {
        self.builder = self.builder.extension(extension);
        self
    }

    /// Starts the server on the current Tokio runtime.
    pub async fn start(self) -> Result<TestServer, TestServerError> {
        self.start_core().await
    }

    /// Starts the server on a private runtime.
    pub fn start_blocking(self) -> Result<TestServer, TestServerError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(TestServerError::Runtime)?;
        let owned = Arc::new(OwnedRuntime::new(runtime));
        let handle = owned.handle().ok_or_else(|| {
            TestServerError::Runtime(std::io::Error::other("runtime unavailable"))
        })?;
        let mut server = handle.block_on(self.start_core())?;
        server.runtime = Some(owned);
        Ok(server)
    }

    async fn start_core(self) -> Result<TestServer, TestServerError> {
        let (root, temp_root) = match self.root {
            Some(root) => (root, None),
            None => {
                let temp = Arc::new(tempfile::TempDir::new()?);
                (temp.path().to_path_buf(), Some(temp))
            }
        };
        fs::create_dir_all(root.join("__files"))?;
        fs::create_dir_all(root.join("mappings"))?;
        let builder = self.builder.root_dir(root.clone());
        let server = builder.start().await?;
        let base_url = server
            .uri()
            .or_else(|| server.https_uri())
            .ok_or(ServerError::NoListener)?;
        let https_url = server.https_uri();
        let client = server.client();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let inner = TestServerInner {
            server: Mutex::new(Some(server)),
            base_url,
            https_url,
            client,
            http,
            root,
            _temp_root: temp_root,
        };
        Ok(TestServer {
            inner: Arc::new(inner),
            runtime: None,
        })
    }
}

/// A pending HTTP request against a [`TestServer`].
pub struct TestRequest {
    server: TestServer,
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

impl TestRequest {
    /// Adds a request header.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets a JSON body.
    #[must_use]
    pub fn json(mut self, body: &Value) -> Self {
        self.body = serde_json::to_vec(body).ok();
        self.headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        self
    }

    /// Sets a raw body.
    #[must_use]
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Sends the request.
    pub async fn send(self) -> Result<TestResponse, TestServerError> {
        let url = format!("{}{}", self.server.uri(), self.path);
        let method = reqwest::Method::from_bytes(self.method.as_bytes())
            .map_err(|_| TestServerError::InvalidMethod(self.method.clone()))?;
        let mut request = self.server.inner.http.request(method, url);
        for (name, value) in self.headers {
            request = request.header(name, value);
        }
        if let Some(body) = self.body {
            request = request.body(body);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in response.headers() {
            headers
                .entry(name.as_str().to_owned())
                .or_insert_with(Vec::new)
                .push(value.to_str().unwrap_or_default().to_owned());
        }
        let body = response.bytes().await?.to_vec();
        Ok(TestResponse {
            status,
            headers,
            body,
        })
    }
}

/// A captured HTTP response with assertion helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestResponse {
    /// Status code.
    pub status: u16,
    /// Response headers, keyed case-sensitively as sent by the server.
    pub headers: BTreeMap<String, Vec<String>>,
    /// Raw response body.
    pub body: Vec<u8>,
}

impl TestResponse {
    /// Returns the body as UTF-8 text.
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }

    /// Returns the body as lossy UTF-8 text.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Parses the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// Parses the body as a JSON value.
    pub fn json_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// Returns the first value for a header, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .and_then(|(_, values)| values.first())
            .map(String::as_str)
    }

    /// Asserts the status code.
    #[must_use]
    pub fn assert_status(self, expected: u16) -> Self {
        assert_eq!(
            self.status,
            expected,
            "unexpected status; body: {}",
            self.text_lossy()
        );
        self
    }

    /// Asserts a header value.
    #[must_use]
    pub fn assert_header(self, name: &str, expected: &str) -> Self {
        match self.header(name) {
            Some(actual) => assert_eq!(
                actual,
                expected,
                "unexpected value for header {name}; body: {}",
                self.text_lossy()
            ),
            None => panic!(
                "missing header {name}; headers: {:?}; body: {}",
                self.headers,
                self.text_lossy()
            ),
        }
        self
    }

    /// Asserts that the body is equal to the supplied JSON value.
    #[must_use]
    pub fn assert_json(self, expected: &Value) -> Self {
        let actual = self.json_value().unwrap_or_else(|error| {
            panic!(
                "response body is not JSON: {error}; body: {}",
                self.text_lossy()
            )
        });
        assert_json_eq(&actual, expected, &Normalizer::default());
        self
    }

    /// Asserts that the body contains a substring.
    #[must_use]
    pub fn assert_body_contains(self, expected: &str) -> Self {
        assert!(
            self.text_lossy().contains(expected),
            "body does not contain {expected:?}; body: {}",
            self.text_lossy()
        );
        self
    }

    /// Asserts exact body equality.
    #[must_use]
    pub fn assert_body(self, expected: &str) -> Self {
        assert_eq!(self.text_lossy(), expected);
        self
    }
}

/// Normalisation options for response comparisons.
#[derive(Clone, Debug)]
pub struct Normalizer {
    /// JSON keys removed at every nesting level.
    pub remove_keys: BTreeSet<String>,
}

impl Default for Normalizer {
    fn default() -> Self {
        let remove_keys = [
            "Date",
            "date",
            "Matched-Stub-Id",
            "timing",
            "loggedDate",
            "insertionIndex",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
        Self { remove_keys }
    }
}

impl Normalizer {
    /// Creates a normaliser with no removed keys.
    pub fn none() -> Self {
        Self {
            remove_keys: BTreeSet::new(),
        }
    }

    /// Adds a key to remove.
    #[must_use]
    pub fn remove_key(mut self, key: impl Into<String>) -> Self {
        self.remove_keys.insert(key.into());
        self
    }

    /// Normalises a JSON value by removing volatile keys recursively.
    pub fn normalize(&self, value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut output = serde_json::Map::new();
                for (key, value) in map {
                    if !self.remove_keys.contains(key) {
                        output.insert(key.clone(), self.normalize(value));
                    }
                }
                Value::Object(output)
            }
            Value::Array(values) => {
                Value::Array(values.iter().map(|value| self.normalize(value)).collect())
            }
            other => other.clone(),
        }
    }
}

/// A loaded fixture file.
#[derive(Clone, Debug, PartialEq)]
pub struct FixtureFile {
    /// Path relative to the fixtures root.
    pub relative_path: PathBuf,
    /// Parsed JSON content.
    pub value: Value,
}

/// A directory of JSON fixtures.
#[derive(Clone, Debug)]
pub struct FixtureSet {
    /// Fixtures root.
    pub root: PathBuf,
    /// Loaded files, sorted by path.
    pub files: Vec<FixtureFile>,
}

impl FixtureSet {
    /// Recursively loads all `.json` files under `root`.
    pub fn from_dir(root: impl Into<PathBuf>) -> Result<Self, FixtureError> {
        let root = root.into();
        let mut files = Vec::new();
        collect_json_files(&root, &root, &mut files)?;
        files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
        Ok(Self { root, files })
    }

    /// Returns true when no fixtures were found.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Returns the number of fixtures.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Returns a fixture set filtered by a `*` path pattern.
    pub fn matching(&self, pattern: &str) -> Self {
        let pattern = pattern.replace('\\', "/");
        Self {
            root: self.root.clone(),
            files: self
                .files
                .iter()
                .filter(|file| {
                    wildcard_match(
                        &pattern,
                        &file.relative_path.to_string_lossy().replace('\\', "/"),
                    )
                })
                .cloned()
                .collect(),
        }
    }

    /// Parses every fixture as stub mappings.
    pub fn mappings(&self) -> Result<Vec<StubMapping>, FixtureError> {
        let mut mappings = Vec::new();
        for file in &self.files {
            mappings.extend(mappings_from_value(&file.value, &file.relative_path)?);
        }
        Ok(mappings)
    }

    /// Creates every fixture mapping on a test server.
    pub async fn load_into(
        &self,
        server: &TestServer,
    ) -> Result<Vec<StubMapping>, TestServerError> {
        let mappings = self.mappings()?;
        Ok(server.client().create_stubs(&mappings).await?)
    }
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    fn matches(pattern: &[u8], value: &[u8]) -> bool {
        match pattern.split_first() {
            None => value.is_empty(),
            Some((b'*', rest)) => {
                if rest.is_empty() {
                    return true;
                }
                (0..=value.len()).any(|index| matches(rest, &value[index..]))
            }
            Some((byte, rest)) => value.split_first().is_some_and(|(candidate, value_rest)| {
                candidate == byte && matches(rest, value_rest)
            }),
        }
    }
    matches(pattern.as_bytes(), value.as_bytes())
}

fn mappings_from_value(value: &Value, path: &Path) -> Result<Vec<StubMapping>, FixtureError> {
    let mapping_error = |error: rm_store::StubMappingError| FixtureError::Mapping {
        path: path.to_owned(),
        message: error.to_string(),
    };
    let mappings = match value {
        Value::Array(values) => values
            .iter()
            .map(StubMapping::from_json)
            .collect::<Result<Vec<_>, _>>(),
        Value::Object(object) if object.contains_key("mappings") => object
            .get("mappings")
            .and_then(Value::as_array)
            .ok_or_else(|| FixtureError::Mapping {
                path: path.to_owned(),
                message: "mappings must be an array".to_owned(),
            })?
            .iter()
            .map(StubMapping::from_json)
            .collect::<Result<Vec<_>, _>>(),
        Value::Object(_) => StubMapping::from_json(value).map(|mapping| vec![mapping]),
        _ => Err(rm_store::StubMappingError::new(
            "expected a stub mapping, an array or a mappings object",
        )),
    };
    mappings.map_err(mapping_error)
}

fn collect_json_files(
    root: &Path,
    directory: &Path,
    output: &mut Vec<FixtureFile>,
) -> Result<(), FixtureError> {
    let entries = fs::read_dir(directory).map_err(|source| FixtureError::Io {
        path: directory.to_owned(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| FixtureError::Io {
            path: directory.to_owned(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(root, &path, output)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let content = fs::read_to_string(&path).map_err(|source| FixtureError::Io {
                path: path.clone(),
                source,
            })?;
            let value = serde_json::from_str(&content).map_err(|source| FixtureError::Json {
                path: path.clone(),
                source,
            })?;
            output.push(FixtureFile {
                relative_path: path.strip_prefix(root).unwrap_or(&path).to_owned(),
                value,
            });
        }
    }

    Ok(())
}

/// Returns the workspace root from the crate location.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."))
        .to_owned()
}

/// Returns the default fixtures directory.
pub fn fixtures_dir() -> PathBuf {
    workspace_root().join("fixtures")
}

/// Asserts that two JSON values are equal after normalisation.
pub fn assert_json_eq(actual: &Value, expected: &Value, normalizer: &Normalizer) {
    let actual = normalizer.normalize(actual);
    let expected = normalizer.normalize(expected);
    if actual != expected {
        let mut message = String::from("normalised JSON values differ");
        let _ = write!(
            message,
            "\n--- expected\n{}\n--- actual\n{}",
            serde_json::to_string_pretty(&expected).unwrap_or_else(|_| expected.to_string()),
            serde_json::to_string_pretty(&actual).unwrap_or_else(|_| actual.to_string())
        );
        panic!("{message}");
    }
}

/// Error loading fixtures.
#[derive(Debug, Error)]
pub enum FixtureError {
    /// An I/O operation failed.
    #[error("fixture I/O failed for {path}: {source}")]
    Io {
        /// Path being read.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A fixture was not valid JSON.
    #[error("invalid fixture JSON at {path}: {source}")]
    Json {
        /// Fixture path.
        path: PathBuf,
        /// Parser error.
        #[source]
        source: serde_json::Error,
    },
    /// A fixture was not a valid stub mapping document.
    #[error("invalid stub mapping fixture at {path}: {message}")]
    Mapping {
        /// Fixture path.
        path: PathBuf,
        /// Validation message.
        message: String,
    },
}

/// An owning guard around a [`TestServer`].
///
/// The server is stopped when the guard is dropped; the guard also offers an
/// explicit asynchronous [`TestServerGuard::stop`].
#[derive(Clone, Debug)]
pub struct TestServerGuard {
    server: TestServer,
}

impl TestServerGuard {
    /// Starts a guarded server on a dynamic loopback port.
    pub async fn start() -> Result<Self, TestServerError> {
        Ok(Self {
            server: TestServer::start().await?,
        })
    }

    /// Starts a guarded server on a private runtime.
    pub fn start_blocking() -> Result<Self, TestServerError> {
        Ok(Self {
            server: TestServer::start_blocking()?,
        })
    }

    /// Returns the wrapped server.
    pub fn server(&self) -> &TestServer {
        &self.server
    }

    /// Consumes the guard and returns the server without stopping it.
    pub fn into_server(self) -> TestServer {
        self.server
    }

    /// Stops the server explicitly.
    pub async fn stop(self) -> Result<(), TestServerError> {
        self.server.stop().await
    }
}

impl std::ops::Deref for TestServerGuard {
    type Target = TestServer;

    fn deref(&self) -> &Self::Target {
        &self.server
    }
}

/// A server that is started once and shared by all tests in a module.
#[derive(Clone, Debug)]
pub struct ModuleFixture {
    server: TestServer,
}
impl ModuleFixture {
    /// Starts the shared server.
    pub fn start() -> Result<Self, TestServerError> {
        Ok(Self {
            server: TestServer::start_blocking()?,
        })
    }

    /// Returns the shared server.
    pub fn server(&self) -> &TestServer {
        &self.server
    }
}

/// Convenience alias for a page used with the admin client.
pub type ListPage = Page;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{FixtureSet, Normalizer, TestServer, TestServerError};
    use crate::dsl::{get, ok_json, url_path_equal_to};

    #[test]
    fn normalizer_removes_volatile_keys() {
        let normalizer = Normalizer::default();
        let value = json!({
            "id": "stable",
            "Date": "volatile",
            "nested": { "timing": 1, "value": 2 }
        });
        assert_eq!(
            normalizer.normalize(&value),
            json!({ "id": "stable", "nested": { "value": 2 } })
        );
    }

    #[test]
    fn test_server_reports_dynamic_port() {
        let server = TestServer::start_blocking().expect("server");
        assert_ne!(server.port(), 0);
        assert!(server.uri().starts_with("http://127.0.0.1:"));
    }

    #[test]
    fn fixture_set_filters_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("nested")).expect("dir");
        std::fs::write(dir.path().join("case.json"), r#"{"name":"case"}"#).expect("write");
        std::fs::write(
            dir.path().join("nested").join("other.json"),
            r#"{"name":"other"}"#,
        )
        .expect("write");
        let set = FixtureSet::from_dir(dir.path()).expect("load");
        assert_eq!(set.len(), 2);
        assert_eq!(set.matching("nested/*.json").len(), 1);
    }

    #[tokio::test]
    async fn embedded_stub_roundtrip() {
        let server = TestServer::start().await.expect("server");
        let guard = server
            .stub_for(get(url_path_equal_to("/hello")).will_return(ok_json(json!({"ok": true}))))
            .await
            .expect("stub");
        assert!(guard.id().is_some());
        let response = server.get("/hello").await.expect("request");
        let _ = response
            .assert_status(200)
            .assert_json(&json!({ "ok": true }));
        guard.remove().await.expect("remove");
    }

    #[test]
    fn sync_wrapper_runs_async_client() {
        let server = TestServer::start_blocking().expect("server");
        let created = crate::block_on(async {
            let stub =
                get(url_path_equal_to("/sync")).will_return(ok_json(json!({ "sync": true })));
            server
                .client()
                .create_stub(&stub.to_mapping().expect("mapping"))
                .await
        });
        assert!(created.is_ok());
    }

    #[test]
    fn error_type_is_debug() {
        fn assert_debug<T: std::fmt::Debug>() {}
        assert_debug::<TestServerError>();
    }
}
