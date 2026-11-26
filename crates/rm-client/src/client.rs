// SPDX-License-Identifier: Apache-2.0

//! Typed asynchronous client for the Rmock admin API.

use std::{fmt, sync::Arc, time::Duration};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{
    Method, StatusCode, Url,
    header::{ACCEPT, CONTENT_TYPE},
};
use rm_core::{Errors, GlobalSettings};
use rm_matching::{RequestPattern, StringValuePattern};
use rm_store::StubMapping;
use serde::de::DeserializeOwned;
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    model::{
        Count, Health, ListStubs, LoggedRequest, NearMiss, Page, RecordSpec, RecordingStatus,
        Scenario, SnapshotRecordResult, Version,
    },
    verify::{CountMatchingStrategy, VerificationError},
};

/// Errors produced by the admin client.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The server returned a non-success status with a Rmock error body.
    #[error("admin API returned HTTP {status}: {}", errors_summary(.errors))]
    Api {
        /// HTTP status code.
        status: u16,
        /// Java-compatible `errors` payload.
        errors: Errors,
    },
    /// The request could not be completed at the transport level.
    #[error("admin API transport error: {0}")]
    Transport(#[from] reqwest::Error),
    /// The response body was not valid JSON for the requested model.
    #[error("failed to deserialize response from {path}: {source}")]
    Deserialize {
        /// Admin path that returned the unexpected payload.
        path: String,
        /// JSON parser error.
        #[source]
        source: serde_json::Error,
    },
    /// The client or request configuration was invalid.
    #[error("invalid admin client configuration: {0}")]
    Config(String),
}

fn errors_summary(errors: &Errors) -> String {
    if errors.errors.is_empty() {
        return "no error details".to_owned();
    }
    errors
        .errors
        .iter()
        .map(|detail| {
            detail
                .detail
                .as_deref()
                .or(detail.title.as_deref())
                .unwrap_or("request failed")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

impl ClientError {
    /// Returns the API status when this is an API error.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Returns the Java-compatible error details for API errors.
    pub fn errors(&self) -> Option<&Errors> {
        match self {
            Self::Api { errors, .. } => Some(errors),
            _ => None,
        }
    }

    fn deserialize(path: &str, source: serde_json::Error) -> Self {
        Self::Deserialize {
            path: path.to_owned(),
            source,
        }
    }
}

/// Admin authentication.
enum Auth {
    Basic { username: String, password: String },
    Token(String),
    Header { name: String, value: String },
}

impl fmt::Debug for Auth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Basic { username, .. } => formatter
                .debug_struct("Basic")
                .field("username", username)
                .finish_non_exhaustive(),
            Self::Token(_) => formatter.write_str("Token(***)"),
            Self::Header { name, .. } => formatter
                .debug_struct("Header")
                .field("name", name)
                .finish_non_exhaustive(),
        }
    }
}

struct ClientInner {
    http: reqwest::Client,
    base: String,
    auth: Option<Auth>,
    header_name: Option<String>,
    header_value: Option<String>,
    retries: u32,
}

/// A typed asynchronous client for `/__admin`.
#[derive(Clone)]
pub struct AdminClient {
    inner: Arc<ClientInner>,
}

impl fmt::Debug for AdminClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminClient")
            .field("base_url", &self.inner.base)
            .field("auth", &self.inner.auth)
            .field("retries", &self.inner.retries)
            .finish()
    }
}

impl AdminClient {
    /// Creates a client for a base URL using default settings.
    ///
    /// The base URL is appended verbatim before `/__admin`; trailing slashes
    /// are trimmed.
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("rm-client/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(ClientInner {
                http,
                base: normalize_base(base_url.into()),
                auth: None,
                header_name: None,
                header_value: None,
                retries: 0,
            }),
        }
    }

    /// Creates a client builder.
    pub fn builder(base_url: impl Into<String>) -> AdminClientBuilder {
        AdminClientBuilder::new(base_url)
    }

    /// Returns the configured base URL without a trailing slash.
    pub fn base_url(&self) -> &str {
        &self.inner.base
    }

    fn url(&self, path: &str, query: &[(String, String)]) -> Result<Url, ClientError> {
        let raw = format!("{}{}", self.inner.base, path);
        let mut url = Url::parse(&raw)
            .map_err(|error| ClientError::Config(format!("invalid admin URL {raw}: {error}")))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    fn request_builder(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        let mut request = self.inner.http.request(method, url);
        request = request.header(ACCEPT, "application/json");
        if let Some(name) = &self.inner.header_name
            && let Some(value) = &self.inner.header_value
        {
            request = request.header(name, value);
        }
        match &self.inner.auth {
            Some(Auth::Basic { username, password }) => {
                request.basic_auth(username, Some(password))
            }
            Some(Auth::Token(token)) => request.bearer_auth(token),
            Some(Auth::Header { name, value }) => request.header(name, value),
            None => request,
        }
    }

    async fn execute(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        query: &[(String, String)],
    ) -> Result<Option<Value>, ClientError> {
        let url = self.url(path, query)?;
        let retryable = method == Method::GET;
        let mut attempt = 0u32;
        loop {
            let mut request = self.request_builder(method.clone(), url.clone());
            if let Some(body) = body {
                request = request.json(body);
            }

            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    if retryable && attempt < self.inner.retries {
                        attempt += 1;
                        retry_delay(attempt).await;
                        continue;
                    }
                    return Err(ClientError::Transport(error));
                }
            };

            let status = response.status();
            if retryable
                && attempt < self.inner.retries
                && (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            {
                attempt += 1;
                retry_delay(attempt).await;
                continue;
            }

            return decode_response(response, path).await;
        }
    }

    async fn execute_bytes(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
    ) -> Result<Vec<u8>, ClientError> {
        let url = self.url(path, &[])?;
        let retryable = method == Method::GET;
        let mut attempt = 0u32;
        loop {
            let mut request = self.request_builder(method.clone(), url.clone());
            if let Some(content_type) = content_type {
                request = request.header(CONTENT_TYPE, content_type);
            }
            if let Some(body) = body.clone() {
                request = request.body(body);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    if retryable && attempt < self.inner.retries {
                        attempt += 1;
                        retry_delay(attempt).await;
                        continue;
                    }
                    return Err(ClientError::Transport(error));
                }
            };
            let status = response.status();
            if retryable
                && attempt < self.inner.retries
                && (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            {
                attempt += 1;
                retry_delay(attempt).await;
                continue;
            }
            let bytes = response.bytes().await?;
            if !status.is_success() {
                return Err(api_error(status, &bytes));
            }
            return Ok(bytes.to_vec());
        }
    }

    async fn execute_json(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        query: &[(String, String)],
    ) -> Result<Value, ClientError> {
        Ok(self
            .execute(method, path, body, query)
            .await?
            .unwrap_or(Value::Null))
    }

    async fn parse<T: DeserializeOwned>(&self, path: &str, value: Value) -> Result<T, ClientError> {
        serde_json::from_value(value).map_err(|error| ClientError::deserialize(path, error))
    }

    /// Sends a low-level GET request to an admin path.
    ///
    /// `path` must start with `/` and is interpreted relative to the base URL,
    /// for example `/__admin/health` or an extension route.
    pub async fn get_json(&self, path: &str) -> Result<Value, ClientError> {
        self.execute_json(Method::GET, path, None, &[]).await
    }

    /// Sends a low-level POST request to an admin path.
    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        self.execute_json(Method::POST, path, Some(body), &[]).await
    }

    /// Sends a low-level PUT request to an admin path.
    pub async fn put_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        self.execute_json(Method::PUT, path, Some(body), &[]).await
    }

    /// Sends a low-level DELETE request to an admin path.
    pub async fn delete_json(&self, path: &str) -> Result<Value, ClientError> {
        self.execute_json(Method::DELETE, path, None, &[]).await
    }

    async fn post_empty(&self, path: &str) -> Result<(), ClientError> {
        self.execute(Method::POST, path, None, &[]).await?;
        Ok(())
    }

    async fn delete_empty(&self, path: &str) -> Result<(), ClientError> {
        self.execute(Method::DELETE, path, None, &[]).await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Stub mappings
    // ------------------------------------------------------------------

    /// Resets all stubs, requests and scenarios.
    pub async fn reset(&self) -> Result<(), ClientError> {
        self.post_empty("/__admin/reset").await
    }

    /// Creates a stub mapping and returns the server representation.
    pub async fn create_stub(&self, stub: &StubMapping) -> Result<StubMapping, ClientError> {
        let path = "/__admin/mappings";
        let value = self
            .execute_json(Method::POST, path, Some(&stub.to_json()), &[])
            .await?;
        self.parse(path, value).await
    }

    /// Creates several stub mappings in order.
    pub async fn create_stubs(
        &self,
        stubs: &[StubMapping],
    ) -> Result<Vec<StubMapping>, ClientError> {
        let mut created = Vec::with_capacity(stubs.len());
        for stub in stubs {
            created.push(self.create_stub(stub).await?);
        }
        Ok(created)
    }

    /// Fetches a stub mapping by ID.
    pub async fn get_stub(&self, id: Uuid) -> Result<StubMapping, ClientError> {
        let path = format!("/__admin/mappings/{id}");
        let value = self.get_json(&path).await?;
        self.parse(&path, value).await
    }

    /// Lists one page of stub mappings.
    pub async fn list_stubs(&self, page: Page) -> Result<ListStubs, ClientError> {
        let path = "/__admin/mappings";
        let value = self
            .execute_json(Method::GET, path, None, &page.query_pairs())
            .await?;
        let mappings = value
            .get("mappings")
            .cloned()
            .map(|value| {
                serde_json::from_value::<Vec<StubMapping>>(value)
                    .map_err(|error| ClientError::deserialize(path, error))
            })
            .transpose()?
            .unwrap_or_default();
        let total = value
            .get("meta")
            .and_then(|meta| meta.get("total"))
            .and_then(Value::as_u64)
            .map(|total| usize::try_from(total).unwrap_or(usize::MAX))
            .unwrap_or(mappings.len());
        Ok(ListStubs { mappings, total })
    }

    /// Returns every stub mapping, following pagination.
    pub async fn all_stubs(&self) -> Result<Vec<StubMapping>, ClientError> {
        let mut page = Page::first(100);
        let mut all = Vec::new();
        loop {
            let listed = self.list_stubs(page).await?;
            let total = listed.total;
            all.extend(listed.mappings);
            match page.next(total) {
                Some(next) => page = next,
                None => break,
            }
        }
        Ok(all)
    }

    /// Replaces a stub mapping.
    pub async fn update_stub(&self, stub: &StubMapping) -> Result<StubMapping, ClientError> {
        let path = format!("/__admin/mappings/{}", stub.id);
        let value = self
            .execute_json(Method::PUT, &path, Some(&stub.to_json()), &[])
            .await?;
        self.parse(&path, value).await
    }

    /// Removes a stub mapping by ID.
    pub async fn remove_stub(&self, id: Uuid) -> Result<(), ClientError> {
        self.delete_empty(&format!("/__admin/mappings/{id}")).await
    }

    /// Removes the supplied stub mappings.
    pub async fn remove_stubs(&self, stubs: &[StubMapping]) -> Result<(), ClientError> {
        let body = Value::Array(stubs.iter().map(StubMapping::to_json).collect());
        self.execute(Method::POST, "/__admin/mappings/remove", Some(&body), &[])
            .await?;
        Ok(())
    }

    /// Deletes all stub mappings.
    pub async fn clear_stubs(&self) -> Result<(), ClientError> {
        self.delete_empty("/__admin/mappings").await
    }

    /// Persists current stub mappings to the mappings directory.
    pub async fn save_mappings(&self) -> Result<(), ClientError> {
        self.post_empty("/__admin/mappings/save").await
    }

    /// Alias for [`Self::save_mappings`].
    pub async fn save_stubs(&self) -> Result<(), ClientError> {
        self.save_mappings().await
    }

    /// Reloads the default mappings from disk.
    pub async fn reset_mappings(&self) -> Result<(), ClientError> {
        self.post_empty("/__admin/mappings/reset").await
    }

    /// Alias for [`Self::reset_mappings`].
    pub async fn reset_stubs(&self) -> Result<(), ClientError> {
        self.reset_mappings().await
    }

    /// Returns stubs that have not matched any request.
    pub async fn unmatched_stubs(&self) -> Result<Vec<StubMapping>, ClientError> {
        let path = "/__admin/mappings/unmatched";
        let value = self.get_json(path).await?;
        let mappings = value
            .get("mappings")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse::<Vec<StubMapping>>(path, mappings).await
    }

    /// Finds mappings whose metadata matches the pattern.
    pub async fn find_by_metadata(
        &self,
        pattern: &StringValuePattern,
    ) -> Result<Vec<StubMapping>, ClientError> {
        let path = "/__admin/mappings/find-by-metadata";
        let value = self
            .execute_json(Method::POST, path, Some(&pattern.as_json()), &[])
            .await?;
        let mappings = value
            .get("mappings")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, mappings).await
    }

    /// Removes mappings whose metadata matches the pattern.
    pub async fn remove_by_metadata(
        &self,
        pattern: &StringValuePattern,
    ) -> Result<(), ClientError> {
        self.execute(
            Method::POST,
            "/__admin/mappings/remove-by-metadata",
            Some(&pattern.as_json()),
            &[],
        )
        .await?;
        Ok(())
    }

    /// Imports a Java-compatible mappings document.
    pub async fn import_mappings(&self, document: &Value) -> Result<(), ClientError> {
        self.execute(
            Method::POST,
            "/__admin/mappings/import",
            Some(document),
            &[],
        )
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Requests and verification
    // ------------------------------------------------------------------

    /// Counts journal requests matching a pattern.
    pub async fn count_requests(&self, pattern: &RequestPattern) -> Result<Count, ClientError> {
        let path = "/__admin/requests/count";
        let value = self
            .execute_json(Method::POST, path, Some(&pattern.to_json()), &[])
            .await?;
        self.parse(path, value).await
    }

    /// Returns journal requests matching a pattern.
    pub async fn find_requests(
        &self,
        pattern: &RequestPattern,
    ) -> Result<Vec<LoggedRequest>, ClientError> {
        let path = "/__admin/requests/find";
        let value = self
            .execute_json(Method::POST, path, Some(&pattern.to_json()), &[])
            .await?;
        let requests = value
            .get("requests")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, requests).await
    }

    /// Returns every request in the journal.
    pub async fn all_requests(&self) -> Result<Vec<LoggedRequest>, ClientError> {
        let path = "/__admin/requests";
        let value = self.get_json(path).await?;
        let requests = value
            .get("requests")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, requests).await
    }

    /// Returns unmatched journal requests.
    pub async fn unmatched_requests(&self) -> Result<Vec<LoggedRequest>, ClientError> {
        let path = "/__admin/requests/unmatched";
        let value = self.get_json(path).await?;
        let requests = value
            .get("requests")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, requests).await
    }

    /// Removes journal requests matching a pattern.
    pub async fn remove_requests(&self, pattern: &RequestPattern) -> Result<(), ClientError> {
        self.execute(
            Method::POST,
            "/__admin/requests/remove",
            Some(&pattern.to_json()),
            &[],
        )
        .await?;
        Ok(())
    }

    /// Removes one journal request.
    pub async fn remove_request(&self, id: Uuid) -> Result<(), ClientError> {
        self.delete_empty(&format!("/__admin/requests/{id}")).await
    }

    /// Clears the request journal.
    pub async fn reset_requests(&self) -> Result<(), ClientError> {
        self.delete_empty("/__admin/requests").await
    }

    /// Returns near misses for a logged request.
    pub async fn near_misses(&self, request: &LoggedRequest) -> Result<Vec<NearMiss>, ClientError> {
        let payload = request
            .value()
            .get("request")
            .cloned()
            .unwrap_or_else(|| request.value().clone());
        self.near_misses_for_body(payload).await
    }

    async fn near_misses_for_body(&self, body: Value) -> Result<Vec<NearMiss>, ClientError> {
        let path = "/__admin/near-misses/request";
        let value = self
            .execute_json(Method::POST, path, Some(&body), &[])
            .await?;
        let near_misses = value
            .get("nearMisses")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, near_misses).await
    }

    /// Returns journal requests that nearly matched a pattern.
    pub async fn near_misses_for_pattern(
        &self,
        pattern: &RequestPattern,
    ) -> Result<Vec<NearMiss>, ClientError> {
        let path = "/__admin/near-misses/request-pattern";
        let value = self
            .execute_json(Method::POST, path, Some(&pattern.to_json()), &[])
            .await?;
        let near_misses = value
            .get("nearMisses")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, near_misses).await
    }

    /// Returns near misses for all unmatched requests.
    pub async fn near_misses_for_unmatched(&self) -> Result<Vec<NearMiss>, ClientError> {
        let path = "/__admin/requests/unmatched/near-misses";
        let value = self.get_json(path).await?;
        let near_misses = value
            .get("nearMisses")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, near_misses).await
    }

    /// Verifies that the journal contains a matching request count.
    pub async fn verify(
        &self,
        strategy: CountMatchingStrategy,
        pattern: &RequestPattern,
    ) -> Result<(), VerificationError> {
        let count = self.count_requests(pattern).await.map_err(|error| {
            VerificationError::new(strategy, 0, Vec::new(), Some(error.to_string()))
        })?;
        if count.request_journal_disabled {
            return Err(VerificationError::journal_disabled(strategy));
        }
        if strategy.satisfies(count.count) {
            return Ok(());
        }
        let near_misses = self
            .near_misses_for_pattern(pattern)
            .await
            .unwrap_or_default();
        Err(VerificationError::new(
            strategy,
            count.count,
            near_misses,
            None,
        ))
    }

    // ------------------------------------------------------------------
    // Scenarios
    // ------------------------------------------------------------------

    /// Returns all scenarios.
    pub async fn get_scenarios(&self) -> Result<Vec<Scenario>, ClientError> {
        let path = "/__admin/scenarios";
        let value = self.get_json(path).await?;
        let scenarios = value
            .get("scenarios")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        self.parse(path, scenarios).await
    }

    /// Sets a scenario state.
    pub async fn set_scenario_state(&self, name: &str, state: &str) -> Result<(), ClientError> {
        let path = format!(
            "/__admin/scenarios/{}/state",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        );
        self.execute(
            Method::PUT,
            &path,
            Some(&serde_json::json!({ "state": state })),
            &[],
        )
        .await?;
        Ok(())
    }

    /// Resets all scenario states.
    pub async fn reset_scenarios(&self) -> Result<(), ClientError> {
        self.post_empty("/__admin/scenarios/reset").await
    }

    // ------------------------------------------------------------------
    // Recording
    // ------------------------------------------------------------------

    /// Starts recording.
    pub async fn start_recording(&self, spec: &RecordSpec) -> Result<(), ClientError> {
        let body = serde_json::to_value(spec)
            .map_err(|error| ClientError::Config(format!("invalid record spec: {error}")))?;
        self.execute(Method::POST, "/__admin/recordings/start", Some(&body), &[])
            .await?;
        Ok(())
    }

    /// Stops recording and returns the generated snapshot.
    pub async fn stop_recording(&self) -> Result<SnapshotRecordResult, ClientError> {
        let path = "/__admin/recordings/stop";
        let value = self.execute_json(Method::POST, path, None, &[]).await?;
        SnapshotRecordResult::from_json(&value)
            .map_err(|error| ClientError::deserialize(path, error))
    }

    /// Snapshots the journal without stopping an active recording.
    pub async fn snapshot(&self, spec: &RecordSpec) -> Result<SnapshotRecordResult, ClientError> {
        let path = "/__admin/recordings/snapshot";
        let body = serde_json::to_value(spec)
            .map_err(|error| ClientError::Config(format!("invalid record spec: {error}")))?;
        let value = self
            .execute_json(Method::POST, path, Some(&body), &[])
            .await?;
        SnapshotRecordResult::from_json(&value)
            .map_err(|error| ClientError::deserialize(path, error))
    }

    /// Returns the recording status.
    pub async fn recording_status(&self) -> Result<String, ClientError> {
        let path = "/__admin/recordings/status";
        let value: RecordingStatus = self.parse(path, self.get_json(path).await?).await?;
        Ok(value.status)
    }

    // ------------------------------------------------------------------
    // Settings and system
    // ------------------------------------------------------------------

    /// Returns global settings.
    pub async fn get_settings(&self) -> Result<GlobalSettings, ClientError> {
        let path = "/__admin/settings";
        let value = self.get_json(path).await?;
        let settings = value.get("settings").cloned().unwrap_or(value);
        GlobalSettings::from_json(&settings).map_err(ClientError::Config)
    }

    /// Replaces global settings.
    pub async fn update_settings(&self, settings: &GlobalSettings) -> Result<(), ClientError> {
        self.execute(
            Method::PUT,
            "/__admin/settings",
            Some(&settings.to_json()),
            &[],
        )
        .await?;
        Ok(())
    }

    /// Requests server shutdown.
    pub async fn shutdown(&self) -> Result<(), ClientError> {
        self.post_empty("/__admin/shutdown").await
    }

    /// Returns the health payload.
    pub async fn health(&self) -> Result<Health, ClientError> {
        let path = "/__admin/health";
        self.parse(path, self.get_json(path).await?).await
    }

    /// Returns the server version.
    pub async fn version(&self) -> Result<Version, ClientError> {
        let path = "/__admin/version";
        self.parse(path, self.get_json(path).await?).await
    }

    // ------------------------------------------------------------------
    // Files
    // ------------------------------------------------------------------

    /// Lists files stored in `__files`.
    pub async fn list_files(&self) -> Result<Vec<String>, ClientError> {
        let path = "/__admin/files";
        self.parse(path, self.get_json(path).await?).await
    }

    /// Reads a file from `__files`.
    pub async fn get_file(&self, name: &str) -> Result<Vec<u8>, ClientError> {
        let path = format!(
            "/__admin/files/{}",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        );
        self.execute_bytes(Method::GET, &path, None, None).await
    }

    /// Writes a file into `__files`.
    pub async fn put_file(&self, name: &str, content: &[u8]) -> Result<(), ClientError> {
        let path = format!(
            "/__admin/files/{}",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        );
        self.execute_bytes(
            Method::PUT,
            &path,
            Some(content.to_vec()),
            Some("application/octet-stream"),
        )
        .await?;
        Ok(())
    }

    /// Deletes a file from `__files`.
    pub async fn delete_file(&self, name: &str) -> Result<(), ClientError> {
        let path = format!(
            "/__admin/files/{}",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        );
        self.delete_empty(&path).await
    }

    // ------------------------------------------------------------------
    // Messaging admin endpoints
    // ------------------------------------------------------------------

    /// Lists open channels.
    pub async fn channels(&self) -> Result<Value, ClientError> {
        self.get_json("/__admin/channels").await
    }

    /// Creates a fixed channel.
    pub async fn create_channel(&self, definition: &Value) -> Result<Value, ClientError> {
        self.post_json("/__admin/channels", definition).await
    }

    /// Sends a message to channels.
    pub async fn send_channel_message(&self, message: &Value) -> Result<Value, ClientError> {
        self.post_json("/__admin/channels/send", message).await
    }

    /// Removes a channel.
    pub async fn remove_channel(&self, id: Uuid) -> Result<(), ClientError> {
        self.delete_empty(&format!("/__admin/channels/{id}")).await
    }

    /// Lists registered channel providers.
    pub async fn channel_providers(&self) -> Result<Value, ClientError> {
        self.get_json("/__admin/channel-providers").await
    }

    /// Registers a channel provider.
    pub async fn register_channel_provider(&self, provider: &Value) -> Result<Value, ClientError> {
        self.post_json("/__admin/channel-providers", provider).await
    }

    /// Returns recorded message events.
    pub async fn messages(&self) -> Result<Value, ClientError> {
        self.get_json("/__admin/messages").await
    }

    /// Counts message events matching a pattern.
    pub async fn count_messages(&self, pattern: &Value) -> Result<Count, ClientError> {
        let path = "/__admin/messages/count";
        self.parse(path, self.post_json(path, pattern).await?).await
    }

    /// Finds message events matching a pattern.
    pub async fn find_messages(&self, pattern: &Value) -> Result<Value, ClientError> {
        self.post_json("/__admin/messages/find", pattern).await
    }

    /// Clears the message journal.
    pub async fn reset_messages(&self) -> Result<(), ClientError> {
        self.delete_empty("/__admin/messages").await
    }

    /// Lists message mappings.
    pub async fn message_mappings(&self) -> Result<Value, ClientError> {
        self.get_json("/__admin/message-mappings").await
    }

    /// Creates a message mapping.
    pub async fn create_message_mapping(&self, mapping: &Value) -> Result<Value, ClientError> {
        self.post_json("/__admin/message-mappings", mapping).await
    }

    /// Removes a message mapping.
    pub async fn remove_message_mapping(&self, id: Uuid) -> Result<(), ClientError> {
        self.delete_empty(&format!("/__admin/message-mappings/{id}"))
            .await
    }
}

fn normalize_base(base: String) -> String {
    base.trim_end_matches('/').to_owned()
}

fn retry_delay(attempt: u32) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_millis(u64::from(attempt) * 25))
}

async fn decode_response(
    response: reqwest::Response,
    path: &str,
) -> Result<Option<Value>, ClientError> {
    let status = response.status();
    let bytes = response.bytes().await?;
    if !status.is_success() {
        return Err(api_error(status, &bytes));
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    serde_json::from_slice::<Value>(&bytes)
        .map(Some)
        .map_err(|error| ClientError::deserialize(path, error))
}

fn api_error(status: StatusCode, body: &[u8]) -> ClientError {
    let errors = serde_json::from_slice::<Errors>(body).unwrap_or_else(|_| {
        let title = if body.is_empty() {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned()
        } else {
            String::from_utf8_lossy(body).into_owned()
        };
        Errors::single(i32::from(status.as_u16()), title)
    });
    ClientError::Api {
        status: status.as_u16(),
        errors,
    }
}

/// Builder for [`AdminClient`].
pub struct AdminClientBuilder {
    base_url: String,
    auth: Option<Auth>,
    header_name: Option<String>,
    header_value: Option<String>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    retries: u32,
    ca_certificates: Vec<Vec<u8>>,
    danger_accept_invalid_certs: bool,
    user_agent: Option<String>,
}

impl fmt::Debug for AdminClientBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminClientBuilder")
            .field("base_url", &self.base_url)
            .field("auth", &self.auth)
            .field("retries", &self.retries)
            .field("timeout", &self.timeout)
            .field(
                "danger_accept_invalid_certs",
                &self.danger_accept_invalid_certs,
            )
            .finish_non_exhaustive()
    }
}

impl AdminClientBuilder {
    /// Creates a builder for a base URL.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: normalize_base(base_url.into()),
            auth: None,
            header_name: None,
            header_value: None,
            timeout: Some(Duration::from_secs(30)),
            connect_timeout: Some(Duration::from_secs(10)),
            retries: 0,
            ca_certificates: Vec::new(),
            danger_accept_invalid_certs: false,
            user_agent: None,
        }
    }

    /// Configures HTTP Basic authentication.
    #[must_use]
    pub fn basic_auth(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.auth = Some(Auth::Basic {
            username: username.into(),
            password: password.into(),
        });
        self
    }

    /// Configures bearer token authentication.
    #[must_use]
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.auth = Some(Auth::Token(token.into()));
        self
    }

    /// Configures custom header authentication.
    #[must_use]
    pub fn header_auth(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.auth = Some(Auth::Header {
            name: name.into(),
            value: value.into(),
        });
        self
    }

    /// Adds a static header to every request.
    #[must_use]
    pub fn default_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.header_name = Some(name.into());
        self.header_value = Some(value.into());
        self
    }

    /// Sets the total request timeout.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Disables the total request timeout.
    #[must_use]
    pub fn no_timeout(mut self) -> Self {
        self.timeout = None;
        self
    }

    /// Sets the connection timeout.
    #[must_use]
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Sets the number of retries for idempotent GET requests.
    #[must_use]
    pub fn retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }

    /// Adds a PEM-encoded CA certificate to trust.
    #[must_use]
    pub fn add_root_certificate_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.ca_certificates.push(pem.into());
        self
    }

    /// Trusts a custom CA bundle instead of the system roots.
    #[must_use]
    pub fn custom_ca_pem(self, pem: impl Into<Vec<u8>>) -> Self {
        self.add_root_certificate_pem(pem)
    }

    /// Disables TLS certificate validation.
    ///
    /// The deliberately explicit name marks this as unsafe outside tests.
    #[must_use]
    pub fn danger_accept_invalid_certs(mut self) -> Self {
        self.danger_accept_invalid_certs = true;
        self
    }

    /// Sets the `User-Agent` header.
    #[must_use]
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Builds the client.
    pub fn build(self) -> Result<AdminClient, ClientError> {
        let mut builder = reqwest::Client::builder()
            .user_agent(
                self.user_agent
                    .unwrap_or_else(|| concat!("rm-client/", env!("CARGO_PKG_VERSION")).to_owned()),
            )
            .redirect(reqwest::redirect::Policy::none());
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
        }
        if let Some(timeout) = self.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        if self.danger_accept_invalid_certs {
            builder = builder.danger_accept_invalid_certs(true);
        }
        for pem in self.ca_certificates {
            let certificate = reqwest::Certificate::from_pem(&pem).map_err(|error| {
                ClientError::Config(format!("invalid CA certificate PEM: {error}"))
            })?;
            builder = builder.add_root_certificate(certificate);
        }
        let http = builder.build().map_err(|error| {
            ClientError::Config(format!("failed to build HTTP client: {error}"))
        })?;
        Ok(AdminClient {
            inner: Arc::new(ClientInner {
                http,
                base: self.base_url,
                auth: self.auth,
                header_name: self.header_name,
                header_value: self.header_value,
                retries: self.retries,
            }),
        })
    }
}
