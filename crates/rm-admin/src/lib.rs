// SPDX-License-Identifier: Apache-2.0

//! Admin API routes and handlers.
//!
//! Stage 02 introduced the transport-facing skeleton, stage 04 added mapping
//! CRUD and stages 06/07 extend it to the full `/__admin` contract: requests,
//! scenarios, settings, files, system endpoints, authentication, HTTPS-only
//! mode, CORS and request filter hooks.

mod auth;
mod files;
mod filters;
mod openapi;

use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{
    AdminAuth, Entity, Error, ErrorDetail, Errors, GlobalSettings, InternalError, PathParams,
    Request, RequestMethod, Response, VERSION,
    url::{Path, PathTemplate},
};
use rm_engine::{
    Journal, NearMiss, RecordSpec, Recorder, RecordingError, Scenarios, ServeEvent,
    SnapshotRecordResult, StubEngine, count_matching, find_matching, find_unmatched,
    logged_request_json, near_misses_for_pattern, near_misses_for_request,
    near_misses_for_unmatched, remove_by_metadata, remove_matching, request_from_json,
};
use rm_extension_api::{
    AdminApiContext, AdminRouteHandler, ExtensionError, ExtensionRegistry, ExtensionServices,
    StubLifecycleListener,
};
use rm_matching::{RequestPattern, StringValuePattern};
use rm_messaging::{
    ChannelProvider, ChannelType, FixedChannelDefinition, GetMessageServeEventsResult,
    MessagePattern, MessageStubMapping, MessagingError, MessagingService,
};
use rm_store::{
    StoreError, StubImport, StubMapping, StubMappingError, StubMappingOrMappings,
    StubMappingService,
};
use serde_json::{Value, json};
use uuid::Uuid;

pub use auth::AdminSecurityError;
pub use files::{FileStore, FileStoreError, content_type_for};
pub use filters::{AdminRequestFilter, AdminRequestFilterAction};

use auth::AdminSecurity;

/// Returns the CA certificate PEM used by `/__admin/certs/rmock-ca.crt`.
pub type CaCertificateProvider = Arc<dyn Fn() -> Option<Arc<str>> + Send + Sync>;

/// Options controlling admin API behaviour.
#[derive(Clone)]
pub struct AdminOptions {
    /// Directory serving the admin files API.
    pub files_root: PathBuf,
    /// Admin API authentication.
    pub auth: AdminAuth,
    /// Require HTTPS for admin requests.
    pub require_https: bool,
    /// Callback invoked by `POST /__admin/shutdown`.
    pub shutdown: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Filters applied before authentication and routing.
    pub request_filters: Vec<Arc<dyn AdminRequestFilter>>,
    /// Provider for the browser proxy CA certificate PEM.
    pub ca_certificate: Option<CaCertificateProvider>,
}

impl Default for AdminOptions {
    fn default() -> Self {
        Self {
            files_root: PathBuf::from("__files"),
            auth: AdminAuth::None,
            require_https: false,
            shutdown: None,
            request_filters: Vec::new(),
            ca_certificate: None,
        }
    }
}

impl std::fmt::Debug for AdminOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdminOptions")
            .field("files_root", &self.files_root)
            .field("auth", &self.auth)
            .field("require_https", &self.require_https)
            .field("shutdown", &self.shutdown.is_some())
            .field("request_filters", &self.request_filters.len())
            .field("ca_certificate", &self.ca_certificate.is_some())
            .finish()
    }
}

impl AdminOptions {
    /// Creates default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the `__files` directory.
    #[must_use]
    pub fn files_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.files_root = path.into();
        self
    }

    /// Sets admin authentication.
    #[must_use]
    pub fn auth(mut self, auth: AdminAuth) -> Self {
        self.auth = auth;
        self
    }

    /// Requires HTTPS for admin requests.
    #[must_use]
    pub fn require_https(mut self, require: bool) -> Self {
        self.require_https = require;
        self
    }

    /// Sets the shutdown callback.
    #[must_use]
    pub fn shutdown(mut self, shutdown: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    /// Adds a request filter applied before auth and routing.
    #[must_use]
    pub fn request_filter(mut self, filter: Arc<dyn AdminRequestFilter>) -> Self {
        self.request_filters.push(filter);
        self
    }

    /// Sets the browser proxy CA certificate provider.
    #[must_use]
    pub fn ca_certificate(mut self, provider: CaCertificateProvider) -> Self {
        self.ca_certificate = Some(provider);
        self
    }
}

/// Shared context available to admin tasks.
pub struct AdminContext {
    version: String,
    started_at: Instant,
    engine: Arc<StubEngine>,
    files: FileStore,
    security: AdminSecurity,
    shutdown: Option<Arc<dyn Fn() + Send + Sync>>,
    filters: Vec<Arc<dyn AdminRequestFilter>>,
    ca_certificate: Option<CaCertificateProvider>,
    extensions: Option<Arc<ExtensionRegistry>>,
    extension_services: Option<Arc<ExtensionServices>>,
    openapi: Value,
}

impl AdminContext {
    /// Creates an admin context with default security and files options.
    pub fn new(version: impl Into<String>, started_at: Instant, engine: Arc<StubEngine>) -> Self {
        Self::with_options(version, started_at, engine, AdminOptions::default())
    }

    /// Creates an admin context with explicit options.
    pub fn with_options(
        version: impl Into<String>,
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
    ) -> Self {
        Self::with_options_and_extensions(version, started_at, engine, options, None, None)
    }

    /// Creates an admin context with explicit options and extension hooks.
    pub fn with_options_and_extensions(
        version: impl Into<String>,
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
        extensions: Option<Arc<ExtensionRegistry>>,
        extension_services: Option<Arc<ExtensionServices>>,
    ) -> Self {
        let files = FileStore::new(options.files_root);
        let security = AdminSecurity::new(options.auth, options.require_https);
        let filters = with_extension_admin_filters(extensions.as_ref(), options.request_filters);
        Self {
            version: version.into(),
            started_at,
            engine,
            files,
            security,
            shutdown: options.shutdown,
            filters,
            ca_certificate: options.ca_certificate,
            extensions,
            extension_services,
            openapi: Value::Null,
        }
    }

    /// Returns the OpenAPI document for the admin route table.
    pub fn openapi(&self) -> &Value {
        &self.openapi
    }

    /// Returns the server version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the server uptime.
    pub fn uptime(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Returns the stub mapping service.
    pub fn service(&self) -> &StubMappingService {
        self.engine.service()
    }

    /// Returns the request journal.
    pub fn journal(&self) -> &Journal {
        self.engine.journal()
    }

    /// Returns the scenario manager.
    pub fn scenarios(&self) -> &Scenarios {
        self.engine.scenarios()
    }

    /// Returns the recorder, when configured.
    pub fn recorder(&self) -> Option<&Arc<Recorder>> {
        self.engine.recorder()
    }

    /// Returns the messaging service, when configured.
    pub fn messaging(&self) -> Option<&Arc<MessagingService>> {
        self.engine.messaging()
    }

    /// Returns the files store.
    pub fn files(&self) -> &FileStore {
        &self.files
    }

    /// Returns the shared global settings store.
    pub fn settings(&self) -> &rm_core::GlobalSettingsStore {
        self.engine.settings()
    }

    /// Returns true when the admin API requires HTTPS.
    pub fn require_https(&self) -> bool {
        self.security.requires_https()
    }

    fn shutdown(&self) {
        if let Some(shutdown) = &self.shutdown {
            shutdown();
        }
    }

    fn ca_certificate_pem(&self) -> Option<Arc<str>> {
        self.ca_certificate.as_ref().and_then(|provider| provider())
    }

    fn lifecycle_listeners(&self) -> Vec<&dyn StubLifecycleListener> {
        self.extensions
            .as_ref()
            .map(|registry| {
                registry
                    .stub_lifecycle_listeners()
                    .into_iter()
                    .map(|(_, listener)| listener)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn before_create(&self, mut mapping: StubMapping) -> Result<StubMapping, Error> {
        for listener in self.lifecycle_listeners() {
            mapping = listener.before_create(mapping).map_err(lifecycle_error)?;
        }
        Ok(mapping)
    }

    fn after_create(&self, mapping: &StubMapping) {
        for listener in self.lifecycle_listeners() {
            listener.after_create(mapping);
        }
    }

    fn before_edit(
        &self,
        old: &StubMapping,
        mut mapping: StubMapping,
    ) -> Result<StubMapping, Error> {
        for listener in self.lifecycle_listeners() {
            mapping = listener
                .before_edit(old, mapping)
                .map_err(lifecycle_error)?;
        }
        Ok(mapping)
    }

    fn after_edit(&self, old: &StubMapping, new: &StubMapping) {
        for listener in self.lifecycle_listeners() {
            listener.after_edit(old, new);
        }
    }

    fn before_remove(&self, mapping: &StubMapping) -> Result<(), Error> {
        for listener in self.lifecycle_listeners() {
            listener.before_remove(mapping).map_err(lifecycle_error)?;
        }
        Ok(())
    }

    fn after_remove(&self, mapping: &StubMapping) {
        for listener in self.lifecycle_listeners() {
            listener.after_remove(mapping);
        }
    }

    fn before_reset(&self) -> Result<(), Error> {
        for listener in self.lifecycle_listeners() {
            listener.before_reset().map_err(lifecycle_error)?;
        }
        Ok(())
    }

    fn after_reset(&self) {
        for listener in self.lifecycle_listeners() {
            listener.after_reset();
        }
    }

    fn before_settings_updated(&self, old: &GlobalSettings, new: &GlobalSettings) {
        if let Some(registry) = &self.extensions {
            for (_, listener) in registry.global_settings_listeners() {
                listener.before_settings_updated(old, new);
            }
        }
    }

    fn after_settings_updated(&self, old: &GlobalSettings, new: &GlobalSettings) {
        if let Some(registry) = &self.extensions {
            for (_, listener) in registry.global_settings_listeners() {
                listener.after_settings_updated(old, new);
            }
        }
    }

    fn extension_api_context(&self) -> Result<AdminApiContext, Error> {
        let services = self.extension_services.clone().ok_or_else(|| {
            Error::Internal(InternalError::new(
                "extension admin routes require extension services",
            ))
        })?;
        Ok(AdminApiContext {
            version: self.version.clone(),
            services,
        })
    }

    fn engine_reset(&self) -> Result<(), Error> {
        self.engine.reset_all().map_err(store_error)
    }

    fn invalidate_template_cache(&self) {
        self.engine.invalidate_template_cache();
    }
}

impl std::fmt::Debug for AdminContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdminContext")
            .field("version", &self.version)
            .field("uptime", &self.uptime())
            .finish()
    }
}

/// An executable admin API task.
#[async_trait]
pub trait AdminTask: Send + Sync {
    /// Executes the task.
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error>;
}

enum RoutePath {
    Exact(String),
    Template { raw: String, template: PathTemplate },
}

impl RoutePath {
    fn matches(&self, path: &str) -> Option<PathParams> {
        match self {
            Self::Exact(expected) => (path == expected).then(PathParams::new),
            Self::Template { template, .. } => {
                let parsed = Path::parse(path).ok()?;
                let captures = template.captures(&parsed)?;
                let mut params = PathParams::new();
                for (name, value) in captures {
                    params.append(name, value);
                }
                Some(params)
            }
        }
    }

    fn template(&self) -> &str {
        match self {
            Self::Exact(path) => path,
            Self::Template { raw, .. } => raw,
        }
    }
}

/// Error produced while assembling admin extension routes.
#[derive(Debug, thiserror::Error)]
pub enum AdminRouteError {
    /// An extension route used an invalid HTTP method.
    #[error("invalid admin extension route method '{method}': {message}")]
    InvalidMethod {
        /// Method supplied by the extension.
        method: String,
        /// Failure detail.
        message: String,
    },
    /// An extension route used an invalid path template.
    #[error("invalid admin extension route path '{path}': {message}")]
    InvalidPath {
        /// Path supplied by the extension.
        path: String,
        /// Failure detail.
        message: String,
    },
    /// An extension route conflicted with another route.
    #[error("admin route conflict for {method} {path}")]
    Conflict {
        /// HTTP method.
        method: String,
        /// Path template.
        path: String,
    },
}

struct AdminRoute {
    method: RequestMethod,
    path: RoutePath,
    task: Arc<dyn AdminTask>,
}

struct ExtensionAdminTask {
    handler: Arc<dyn AdminRouteHandler>,
}

#[async_trait]
impl AdminTask for ExtensionAdminTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let api_context = context.extension_api_context()?;
        self.handler
            .handle(request, &api_context)
            .map_err(|error| Error::Internal(InternalError::new(error.to_string())))
    }
}

/// The admin router.
#[derive(Clone)]
pub struct AdminRouter {
    context: Arc<AdminContext>,
    routes: Arc<Vec<AdminRoute>>,
}

impl AdminRouter {
    /// Creates an admin router with default security settings.
    pub fn new(version: impl Into<String>, started_at: Instant, engine: Arc<StubEngine>) -> Self {
        Self::with_options(version, started_at, engine, AdminOptions::default())
    }

    /// Creates an admin router.
    pub fn with_options(
        version: impl Into<String>,
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
    ) -> Self {
        Self::try_with_options(version, started_at, engine, options)
            .unwrap_or_else(|error| panic!("invalid admin route configuration: {error}"))
    }

    /// Creates an admin router, failing when extension routes conflict.
    pub fn try_with_options(
        version: impl Into<String>,
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
    ) -> Result<Self, AdminRouteError> {
        Self::try_with_options_and_extensions(version, started_at, engine, options, None, None)
    }

    /// Creates an admin router with extension routes and hooks.
    pub fn try_with_options_and_extensions(
        version: impl Into<String>,
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
        extensions: Option<Arc<ExtensionRegistry>>,
        extension_services: Option<Arc<ExtensionServices>>,
    ) -> Result<Self, AdminRouteError> {
        let version = version.into();
        let routes = build_routes_with_extensions(extensions.as_ref())?;
        let endpoints: Vec<(String, String)> = routes
            .iter()
            .map(|route| {
                (
                    route.method.as_str().to_owned(),
                    route.path.template().to_owned(),
                )
            })
            .collect();
        let spec = openapi::build_spec(&version, &endpoints);
        let mut context = AdminContext::with_options_and_extensions(
            version,
            started_at,
            engine,
            options,
            extensions,
            extension_services,
        );
        context.openapi = spec;
        Ok(Self {
            context: Arc::new(context),
            routes: Arc::new(routes),
        })
    }

    /// Creates a router using the crate version.
    pub fn with_crate_version(started_at: Instant, engine: Arc<StubEngine>) -> Self {
        Self::new(VERSION, started_at, engine)
    }

    /// Creates a router using the crate version and explicit options.
    pub fn with_crate_version_and_options(
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
    ) -> Self {
        Self::with_options(VERSION, started_at, engine, options)
    }

    /// Creates a router using the crate version, failing on route conflicts.
    pub fn try_with_crate_version_and_options(
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
    ) -> Result<Self, AdminRouteError> {
        Self::try_with_options(VERSION, started_at, engine, options)
    }

    /// Creates a router using the crate version with extension routes/hooks.
    pub fn try_with_crate_version_and_options_and_extensions(
        started_at: Instant,
        engine: Arc<StubEngine>,
        options: AdminOptions,
        extensions: Option<Arc<ExtensionRegistry>>,
        extension_services: Option<Arc<ExtensionServices>>,
    ) -> Result<Self, AdminRouteError> {
        Self::try_with_options_and_extensions(
            VERSION,
            started_at,
            engine,
            options,
            extensions,
            extension_services,
        )
    }

    /// Returns the shared admin context.
    pub fn context(&self) -> &AdminContext {
        &self.context
    }

    /// Returns true when the path belongs to the admin context.
    pub fn is_admin_request_path(path: &str) -> bool {
        path == "/__admin" || path.starts_with("/__admin/")
    }

    /// Returns the admin-relative path, or `None` when the path is not admin.
    pub fn admin_relative_path(path: &str) -> Option<&str> {
        if path == "/__admin" {
            return Some("");
        }

        path.strip_prefix("/__admin")
            .filter(|rest| rest.starts_with('/'))
    }

    /// Returns the OpenAPI description of the admin route table.
    pub fn openapi(&self) -> Value {
        self.context.openapi().clone()
    }

    /// Handles an admin request.
    pub async fn handle(&self, mut request: Request) -> Response {
        let path = request.path_and_query.path().as_str().to_owned();
        let Some(admin_path) = Self::admin_relative_path(&path) else {
            return Response::not_found();
        };
        let admin_path = admin_path.to_owned();

        if request.method == RequestMethod::options() {
            return admin_preflight(&request);
        }

        for filter in &self.context.filters {
            match filter.filter(&request) {
                AdminRequestFilterAction::Continue(updated) => request = updated,
                AdminRequestFilterAction::Stop(response) => {
                    return with_admin_cors(response, &request);
                }
            }
        }

        if let Err(error) = self.context.security.check(&request) {
            let response = security_error_response(error, &self.context.security);
            return with_admin_cors(response, &request);
        }

        let response = self.dispatch(&mut request, admin_path.as_str()).await;
        with_admin_cors(response, &request)
    }

    async fn dispatch(&self, request: &mut Request, admin_path: &str) -> Response {
        for route in self.routes.iter() {
            if route.method != request.method {
                continue;
            }
            let Some(params) = route.path.matches(admin_path) else {
                continue;
            };
            request.path_params = params;
            return match route.task.execute(&self.context, request).await {
                Ok(response) => response,
                Err(error) => error_response(error),
            };
        }

        Response::not_found()
    }
}

fn build_routes() -> Vec<AdminRoute> {
    let routes = vec![
        exact(RequestMethod::get(), "", Arc::new(RootRedirectTask)),
        exact(RequestMethod::get(), "/", Arc::new(ListMappingsTask)),
        exact(RequestMethod::get(), "/health", Arc::new(HealthTask)),
        exact(RequestMethod::get(), "/version", Arc::new(VersionTask)),
        exact(RequestMethod::get(), "/docs", Arc::new(DocsTask)),
        exact(RequestMethod::get(), "/docs/swagger", Arc::new(SwaggerTask)),
        exact(RequestMethod::post(), "/reset", Arc::new(ResetAllTask)),
        exact(RequestMethod::post(), "/shutdown", Arc::new(ShutdownTask)),
        exact(
            RequestMethod::get(),
            "/certs/rmock-ca.crt",
            Arc::new(CaCertTask),
        ),
        exact(
            RequestMethod::get(),
            "/mappings",
            Arc::new(ListMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings",
            Arc::new(CreateMappingTask),
        ),
        exact(
            RequestMethod::delete(),
            "/mappings",
            Arc::new(ClearMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/edit",
            Arc::new(OldEditMappingTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/save",
            Arc::new(SaveMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/reset",
            Arc::new(ResetMappingsTask),
        ),
        exact(
            RequestMethod::get(),
            "/mappings/unmatched",
            Arc::new(UnmatchedMappingsTask),
        ),
        exact(
            RequestMethod::delete(),
            "/mappings/unmatched",
            Arc::new(RemoveUnmatchedMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/remove",
            Arc::new(RemoveMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/find-by-metadata",
            Arc::new(FindByMetadataTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/remove-by-metadata",
            Arc::new(RemoveByMetadataTask),
        ),
        exact(
            RequestMethod::post(),
            "/mappings/import",
            Arc::new(ImportMappingsTask),
        ),
        exact(RequestMethod::get(), "/files", Arc::new(ListFilesTask)),
        template(RequestMethod::get(), "/files/**", Arc::new(GetFileTask)),
        template(RequestMethod::put(), "/files/**", Arc::new(PutFileTask)),
        template(
            RequestMethod::delete(),
            "/files/**",
            Arc::new(DeleteFileTask),
        ),
        exact(
            RequestMethod::get(),
            "/scenarios",
            Arc::new(GetScenariosTask),
        ),
        exact(
            RequestMethod::post(),
            "/scenarios/reset",
            Arc::new(ResetScenariosTask),
        ),
        exact(RequestMethod::get(), "/requests", Arc::new(GetRequestsTask)),
        exact(
            RequestMethod::delete(),
            "/requests",
            Arc::new(ResetRequestsTask),
        ),
        exact(
            RequestMethod::post(),
            "/requests/count",
            Arc::new(CountRequestsTask),
        ),
        exact(
            RequestMethod::post(),
            "/requests/find",
            Arc::new(FindRequestsTask),
        ),
        exact(
            RequestMethod::get(),
            "/requests/unmatched",
            Arc::new(FindUnmatchedRequestsTask),
        ),
        exact(
            RequestMethod::get(),
            "/requests/unmatched/near-misses",
            Arc::new(FindNearMissesForUnmatchedTask),
        ),
        exact(
            RequestMethod::post(),
            "/requests/remove",
            Arc::new(RemoveRequestsTask),
        ),
        exact(
            RequestMethod::post(),
            "/requests/remove-by-metadata",
            Arc::new(RemoveRequestsByMetadataTask),
        ),
        exact(
            RequestMethod::post(),
            "/near-misses/request",
            Arc::new(FindNearMissesForRequestTask),
        ),
        exact(
            RequestMethod::post(),
            "/near-misses/request-pattern",
            Arc::new(FindNearMissesForPatternTask),
        ),
        exact(RequestMethod::get(), "/settings", Arc::new(GetSettingsTask)),
        exact(
            RequestMethod::put(),
            "/settings",
            Arc::new(UpdateSettingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/settings",
            Arc::new(UpdateSettingsTask),
        ),
        exact(
            RequestMethod::patch(),
            "/settings/extended",
            Arc::new(PatchExtendedSettingsTask),
        ),
        template(
            RequestMethod::get(),
            "/mappings/{id}",
            Arc::new(GetMappingTask),
        ),
        template(
            RequestMethod::put(),
            "/mappings/{id}",
            Arc::new(UpdateMappingTask),
        ),
        template(
            RequestMethod::delete(),
            "/mappings/{id}",
            Arc::new(DeleteMappingTask),
        ),
        template(
            RequestMethod::get(),
            "/requests/{id}",
            Arc::new(GetRequestTask),
        ),
        template(
            RequestMethod::delete(),
            "/requests/{id}",
            Arc::new(RemoveRequestTask),
        ),
        template(
            RequestMethod::put(),
            "/scenarios/{name}/state",
            Arc::new(SetScenarioStateTask),
        ),
        exact(
            RequestMethod::post(),
            "/recordings/start",
            Arc::new(StartRecordingTask),
        ),
        exact(
            RequestMethod::post(),
            "/recordings/stop",
            Arc::new(StopRecordingTask),
        ),
        exact(
            RequestMethod::post(),
            "/recordings/snapshot",
            Arc::new(SnapshotRecordingTask),
        ),
        exact(
            RequestMethod::get(),
            "/recordings/status",
            Arc::new(RecordingStatusTask),
        ),
        exact(
            RequestMethod::get(),
            "/recorder",
            Arc::new(RecorderIndexTask),
        ),
        exact(
            RequestMethod::get(),
            "/channels",
            Arc::new(ListChannelsTask),
        ),
        exact(
            RequestMethod::post(),
            "/channels",
            Arc::new(CreateFixedChannelTask),
        ),
        exact(
            RequestMethod::post(),
            "/channels/send",
            Arc::new(SendChannelMessageTask),
        ),
        template(
            RequestMethod::get(),
            "/channels/{id}",
            Arc::new(GetChannelTask),
        ),
        template(
            RequestMethod::delete(),
            "/channels/{id}",
            Arc::new(RemoveChannelTask),
        ),
        exact(
            RequestMethod::get(),
            "/channel-providers",
            Arc::new(ListChannelProvidersTask),
        ),
        exact(
            RequestMethod::post(),
            "/channel-providers",
            Arc::new(RegisterChannelProviderTask),
        ),
        template(
            RequestMethod::get(),
            "/channel-providers/{name}",
            Arc::new(GetChannelProviderTask),
        ),
        template(
            RequestMethod::put(),
            "/channel-providers/{name}",
            Arc::new(UpdateChannelProviderTask),
        ),
        template(
            RequestMethod::delete(),
            "/channel-providers/{name}",
            Arc::new(RemoveChannelProviderTask),
        ),
        exact(
            RequestMethod::get(),
            "/messages",
            Arc::new(GetMessageEventsTask),
        ),
        exact(
            RequestMethod::delete(),
            "/messages",
            Arc::new(ResetMessageJournalTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/count",
            Arc::new(CountMessageEventsTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/find",
            Arc::new(FindMessageEventsTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/remove",
            Arc::new(RemoveMessageEventsTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/remove-by-metadata",
            Arc::new(RemoveMessageEventsByMetadataTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/wait",
            Arc::new(WaitForMessageEventTask),
        ),
        exact(
            RequestMethod::post(),
            "/messages/wait-for-count",
            Arc::new(WaitForMessageEventsTask),
        ),
        template(
            RequestMethod::get(),
            "/messages/{id}",
            Arc::new(GetMessageEventTask),
        ),
        template(
            RequestMethod::delete(),
            "/messages/{id}",
            Arc::new(RemoveMessageEventTask),
        ),
        exact(
            RequestMethod::get(),
            "/message-mappings",
            Arc::new(ListMessageMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/message-mappings",
            Arc::new(CreateMessageMappingTask),
        ),
        exact(
            RequestMethod::delete(),
            "/message-mappings",
            Arc::new(ClearMessageMappingsTask),
        ),
        exact(
            RequestMethod::post(),
            "/message-mappings/find-by-metadata",
            Arc::new(FindMessageMappingsByMetadataTask),
        ),
        exact(
            RequestMethod::post(),
            "/message-mappings/remove-by-metadata",
            Arc::new(RemoveMessageMappingsByMetadataTask),
        ),
        template(
            RequestMethod::get(),
            "/message-mappings/{id}",
            Arc::new(GetMessageMappingTask),
        ),
        template(
            RequestMethod::put(),
            "/message-mappings/{id}",
            Arc::new(UpdateMessageMappingTask),
        ),
        template(
            RequestMethod::delete(),
            "/message-mappings/{id}",
            Arc::new(DeleteMessageMappingTask),
        ),
    ];

    routes
}

fn build_routes_with_extensions(
    extensions: Option<&Arc<ExtensionRegistry>>,
) -> Result<Vec<AdminRoute>, AdminRouteError> {
    let mut routes = build_routes();
    let Some(registry) = extensions else {
        return Ok(routes);
    };

    let mut seen: BTreeSet<(String, String)> = routes
        .iter()
        .map(|route| {
            (
                route.method.as_str().to_owned(),
                route.path.template().to_owned(),
            )
        })
        .collect();

    for (_, extension) in registry.admin_api_extensions() {
        for route in extension.routes() {
            let method = RequestMethod::parse(route.method.clone()).map_err(|error| {
                AdminRouteError::InvalidMethod {
                    method: route.method.clone(),
                    message: error.to_string(),
                }
            })?;
            let path = if route.path_template.starts_with('/') {
                route.path_template.clone()
            } else {
                format!("/{}", route.path_template)
            };
            let template =
                PathTemplate::parse(&path).map_err(|error| AdminRouteError::InvalidPath {
                    path: path.clone(),
                    message: error.to_string(),
                })?;
            let key = (method.as_str().to_owned(), path.clone());
            if !seen.insert(key) {
                return Err(AdminRouteError::Conflict {
                    method: method.as_str().to_owned(),
                    path,
                });
            }
            routes.push(AdminRoute {
                method,
                path: RoutePath::Template {
                    raw: path,
                    template,
                },
                task: Arc::new(ExtensionAdminTask {
                    handler: route.handler,
                }),
            });
        }
    }

    Ok(routes)
}

struct ExtensionAdminFilterV1 {
    extension: Arc<dyn rm_extension_api::Extension>,
}

impl AdminRequestFilter for ExtensionAdminFilterV1 {
    fn filter(&self, request: &Request) -> AdminRequestFilterAction {
        let result = if let Some(filter) = self.extension.as_admin_request_filter() {
            filter.filter(request)
        } else if let Some(filter) = self.extension.as_request_filter() {
            filter.filter(request)
        } else {
            return AdminRequestFilterAction::Continue(request.clone());
        };
        match result {
            Ok(rm_extension_api::RequestFilterAction::Continue(request)) => {
                AdminRequestFilterAction::Continue(request)
            }
            Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                AdminRequestFilterAction::Stop(response)
            }
            Err(error) => {
                tracing::warn!(
                    extension = %self.extension.name(),
                    %error,
                    "admin request filter failed"
                );
                AdminRequestFilterAction::Continue(request.clone())
            }
        }
    }
}

struct ExtensionAdminFilterV2 {
    extension: Arc<dyn rm_extension_api::Extension>,
}

impl AdminRequestFilter for ExtensionAdminFilterV2 {
    fn filter(&self, request: &Request) -> AdminRequestFilterAction {
        let parameters = rm_core::Parameters::new();
        let result = if let Some(filter) = self.extension.as_admin_request_filter_v2() {
            filter.filter(request, &parameters)
        } else if let Some(filter) = self.extension.as_request_filter_v2() {
            filter.filter(request, &parameters)
        } else {
            return AdminRequestFilterAction::Continue(request.clone());
        };
        match result {
            Ok(rm_extension_api::RequestFilterAction::Continue(request)) => {
                AdminRequestFilterAction::Continue(request)
            }
            Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                AdminRequestFilterAction::Stop(response)
            }
            Err(error) => {
                tracing::warn!(
                    extension = %self.extension.name(),
                    %error,
                    "admin request filter failed"
                );
                AdminRequestFilterAction::Continue(request.clone())
            }
        }
    }
}

fn with_extension_admin_filters(
    extensions: Option<&Arc<ExtensionRegistry>>,
    mut filters: Vec<Arc<dyn AdminRequestFilter>>,
) -> Vec<Arc<dyn AdminRequestFilter>> {
    let Some(registry) = extensions else {
        return filters;
    };
    let mut seen = BTreeSet::new();
    for (name, filter) in registry.request_filters() {
        if !filter.apply_to_admin() || !seen.insert(name.to_owned()) {
            continue;
        }
        if let Some(extension) = registry.get(name) {
            filters.push(Arc::new(ExtensionAdminFilterV1 {
                extension: Arc::clone(extension),
            }));
        }
    }
    for (name, _) in registry.admin_request_filters() {
        if !seen.insert(name.to_owned()) {
            continue;
        }
        if let Some(extension) = registry.get(name) {
            filters.push(Arc::new(ExtensionAdminFilterV1 {
                extension: Arc::clone(extension),
            }));
        }
    }
    for (name, filter) in registry.request_filters_v2() {
        if !filter.apply_to_admin() || !seen.insert(name.to_owned()) {
            continue;
        }
        if let Some(extension) = registry.get(name) {
            filters.push(Arc::new(ExtensionAdminFilterV2 {
                extension: Arc::clone(extension),
            }));
        }
    }
    for (name, _) in registry.admin_request_filters_v2() {
        if !seen.insert(name.to_owned()) {
            continue;
        }
        if let Some(extension) = registry.get(name) {
            filters.push(Arc::new(ExtensionAdminFilterV2 {
                extension: Arc::clone(extension),
            }));
        }
    }
    filters
}

fn lifecycle_error(error: ExtensionError) -> Error {
    Error::InvalidInput(Errors::new(vec![
        ErrorDetail::new(10, "Stub lifecycle listener rejected the mapping")
            .with_detail(error.to_string()),
    ]))
}

fn messaging_service(context: &AdminContext) -> Result<&Arc<MessagingService>, Error> {
    context
        .messaging()
        .ok_or_else(|| Error::Internal(InternalError::new("messaging is not configured")))
}

fn messaging_error(error: MessagingError) -> Error {
    error.into_admin_error()
}

fn parse_message_stub(request: &Request) -> Result<MessageStubMapping, Error> {
    let value = json_body(request)?;
    MessageStubMapping::from_json(&value).map_err(messaging_error)
}

fn parse_message_pattern(request: &Request) -> Result<MessagePattern, Error> {
    let value = json_body(request)?;
    MessagePattern::from_json(&value).map_err(messaging_error)
}

fn message_mappings_response(mappings: Vec<MessageStubMapping>, total: usize) -> Response {
    json_response(
        200,
        json!({
            "messageMappings": mappings.iter().map(MessageStubMapping::to_json).collect::<Vec<_>>(),
            "meta": { "total": total }
        }),
    )
}

fn channels_response(channels: &[Arc<dyn rm_messaging::MessageChannel>]) -> Response {
    let logged: Vec<Value> = channels
        .iter()
        .map(|channel| rm_messaging::LoggedMessageChannel::from_channel(channel.as_ref()).as_json())
        .collect();
    json_response(
        200,
        json!({
            "channels": logged,
            "meta": { "total": channels.len() }
        }),
    )
}

fn providers_response(providers: &[ChannelProvider]) -> Response {
    json_response(
        200,
        json!({
            "channelProviders": providers.iter().map(ChannelProvider::as_json).collect::<Vec<_>>(),
            "meta": { "total": providers.len() }
        }),
    )
}

struct ListChannelsTask;

#[async_trait]
impl AdminTask for ListChannelsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        Ok(channels_response(&messaging.list_channels()))
    }
}

struct GetChannelTask;

#[async_trait]
impl AdminTask for GetChannelTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        match messaging.get_channel(id) {
            Some(channel) => Ok(json_response(
                200,
                rm_messaging::LoggedMessageChannel::from_channel(channel.as_ref()).as_json(),
            )),
            None => Ok(Response::new(404)),
        }
    }
}

struct RemoveChannelTask;

#[async_trait]
impl AdminTask for RemoveChannelTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        messaging.remove_channel(id).await;
        Ok(empty_json_response())
    }
}

struct CreateFixedChannelTask;

#[async_trait]
impl AdminTask for CreateFixedChannelTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let definition = FixedChannelDefinition::from_json(&value).map_err(messaging_error)?;
        let messaging = messaging_service(context)?;
        let channel = messaging
            .create_fixed_channel(&definition)
            .await
            .map_err(messaging_error)?;
        Ok(json_response(
            201,
            rm_messaging::LoggedMessageChannel::from_channel(channel.as_ref()).as_json(),
        ))
    }
}

struct SendChannelMessageTask;

#[async_trait]
impl AdminTask for SendChannelMessageTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let object = value.as_object().ok_or_else(|| {
            Error::InvalidInput(Errors::single(10, "Invalid channel message request"))
        })?;
        let message_value = object.get("message").ok_or_else(|| {
            MessagingError::validation("message", "message is required").into_admin_error()
        })?;
        let definition =
            rm_messaging::MessageDefinition::from_json(message_value).map_err(messaging_error)?;
        let message = messaging_service(context)?.resolve_definition(&definition);
        let channel_type =
            ChannelType::from_json(object.get("type")).unwrap_or(ChannelType::WebSocket);
        let messaging = messaging_service(context)?;

        if channel_type == ChannelType::Fixed {
            let provider = object
                .get("providerName")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    MessagingError::validation("providerName", "providerName is required")
                        .into_admin_error()
                })?;
            let channel = object
                .get("channelName")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    MessagingError::validation("channelName", "channelName is required")
                        .into_admin_error()
                })?;
            messaging
                .send_fixed_message(provider, channel, message)
                .await
                .map_err(messaging_error)?;
            return Ok(Response::new(200));
        }

        let pattern = match object.get("initiatingRequest") {
            Some(value) if !value.is_null() => RequestPattern::from_json(value)
                .map_err(|error| MessagingError::validation("initiatingRequest", error.to_string()))
                .map_err(messaging_error)?,
            _ => RequestPattern::default(),
        };
        let channels = messaging
            .send_channel_message(channel_type, &pattern, message)
            .await;
        Ok(json_response(
            200,
            json!({
                "channels": channels.iter().map(rm_messaging::LoggedMessageChannel::as_json).collect::<Vec<_>>(),
                "channelsMessaged": channels.len()
            }),
        ))
    }
}

struct ListChannelProvidersTask;

#[async_trait]
impl AdminTask for ListChannelProvidersTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        Ok(providers_response(&messaging.providers().list()))
    }
}

struct GetChannelProviderTask;

#[async_trait]
impl AdminTask for GetChannelProviderTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let name = provider_name_from_request(request)?;
        let messaging = messaging_service(context)?;
        match messaging.providers().get(&name) {
            Some(provider) => Ok(json_response(200, provider.as_json())),
            None => Ok(Response::new(404)),
        }
    }
}

struct RegisterChannelProviderTask;

#[async_trait]
impl AdminTask for RegisterChannelProviderTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let provider = ChannelProvider::from_json(&value).map_err(messaging_error)?;
        let messaging = messaging_service(context)?;
        messaging
            .register_provider(provider.clone())
            .map_err(messaging_error)?;
        Ok(json_response(201, provider.as_json()))
    }
}

struct UpdateChannelProviderTask;

#[async_trait]
impl AdminTask for UpdateChannelProviderTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let name = provider_name_from_request(request)?;
        let value = json_body(request)?;
        let update = ChannelProvider::from_json(&value).map_err(messaging_error)?;
        let messaging = messaging_service(context)?;
        let renamed = messaging
            .update_provider(&name, update)
            .map_err(messaging_error)?;
        Ok(json_response(200, renamed.as_json()))
    }
}

struct RemoveChannelProviderTask;

#[async_trait]
impl AdminTask for RemoveChannelProviderTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let name = provider_name_from_request(request)?;
        let messaging = messaging_service(context)?;
        messaging.remove_provider(&name);
        Ok(empty_json_response())
    }
}

fn provider_name_from_request(request: &Request) -> Result<String, Error> {
    request
        .path_params
        .get_first("name")
        .map(ToOwned::to_owned)
        .ok_or_else(|| invalid_parameter("name", "name is missing from the path"))
}

struct ListMessageMappingsTask;

#[async_trait]
impl AdminTask for ListMessageMappingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        let (limit, offset) = pagination_offset(request)?;
        let all = messaging.stubs().all();
        let total = all.len();
        let mappings: Vec<_> = all
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .collect();
        Ok(message_mappings_response(mappings, total))
    }
}

struct CreateMessageMappingTask;

#[async_trait]
impl AdminTask for CreateMessageMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let mapping = parse_message_stub(request)?;
        let messaging = messaging_service(context)?;
        let created = messaging
            .add_message_stub(mapping)
            .map_err(messaging_error)?;
        Ok(json_response(201, created.to_json()))
    }
}

struct ClearMessageMappingsTask;

#[async_trait]
impl AdminTask for ClearMessageMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        messaging.stubs().clear();
        Ok(empty_json_response())
    }
}

struct GetMessageMappingTask;

#[async_trait]
impl AdminTask for GetMessageMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        match messaging.stubs().get(id) {
            Some(mapping) => Ok(json_response(200, mapping.to_json())),
            None => Ok(Response::new(404)),
        }
    }
}

struct UpdateMessageMappingTask;

#[async_trait]
impl AdminTask for UpdateMessageMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let mut mapping = parse_message_stub(request)?;
        mapping.id = id;
        let messaging = messaging_service(context)?;
        match messaging
            .edit_message_stub(mapping)
            .map_err(messaging_error)?
        {
            Some(updated) => Ok(json_response(200, updated.to_json())),
            None => Ok(Response::new(404)),
        }
    }
}

struct DeleteMessageMappingTask;

#[async_trait]
impl AdminTask for DeleteMessageMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        messaging.stubs().remove(id);
        Ok(empty_json_response())
    }
}

struct FindMessageMappingsByMetadataTask;

#[async_trait]
impl AdminTask for FindMessageMappingsByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        let messaging = messaging_service(context)?;
        let mappings = messaging.stubs().find_by_metadata(&pattern);
        let total = mappings.len();
        Ok(message_mappings_response(mappings, total))
    }
}

struct RemoveMessageMappingsByMetadataTask;

#[async_trait]
impl AdminTask for RemoveMessageMappingsByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        let messaging = messaging_service(context)?;
        messaging.stubs().remove_by_metadata(&pattern);
        Ok(empty_json_response())
    }
}

struct GetMessageEventsTask;

#[async_trait]
impl AdminTask for GetMessageEventsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        let journal = messaging.journal();
        if journal.is_disabled() {
            return Ok(json_response(
                200,
                GetMessageServeEventsResult {
                    events: Vec::new(),
                    message_journal_disabled: true,
                }
                .as_json(),
            ));
        }
        let (limit, since) = limit_and_since(request)?;
        let mut events = journal.all();
        if let Some(since) = since {
            events.retain(|event| event.timestamp >= since);
        }
        if let Some(limit) = limit {
            events.truncate(limit);
        }
        Ok(json_response(
            200,
            GetMessageServeEventsResult {
                events,
                message_journal_disabled: false,
            }
            .as_json(),
        ))
    }
}

struct ResetMessageJournalTask;

#[async_trait]
impl AdminTask for ResetMessageJournalTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let messaging = messaging_service(context)?;
        messaging.reset_journal();
        Ok(empty_json_response())
    }
}

struct CountMessageEventsTask;

#[async_trait]
impl AdminTask for CountMessageEventsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_message_pattern(request)?;
        let messaging = messaging_service(context)?;
        let journal = messaging.journal();
        if journal.is_disabled() {
            return Err(Error::Internal(InternalError::new(
                "message journal is disabled",
            )));
        }
        Ok(json_response(
            200,
            rm_messaging::MessageVerificationResult {
                count: journal.count(&pattern),
                message_journal_disabled: false,
            }
            .as_json(),
        ))
    }
}

struct FindMessageEventsTask;

#[async_trait]
impl AdminTask for FindMessageEventsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_message_pattern(request)?;
        let messaging = messaging_service(context)?;
        let events = messaging.journal().find(&pattern);
        Ok(json_response(
            200,
            rm_messaging::FindMessageServeEventsResult { events }.as_json(),
        ))
    }
}

struct RemoveMessageEventsTask;

#[async_trait]
impl AdminTask for RemoveMessageEventsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_message_pattern(request)?;
        let messaging = messaging_service(context)?;
        let events = messaging.journal().remove_matching(&pattern);
        Ok(json_response(
            200,
            rm_messaging::FindMessageServeEventsResult { events }.as_json(),
        ))
    }
}

struct RemoveMessageEventsByMetadataTask;

#[async_trait]
impl AdminTask for RemoveMessageEventsByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        let messaging = messaging_service(context)?;
        let events = messaging.journal().remove_for_stub_metadata(&pattern);
        Ok(json_response(
            200,
            rm_messaging::FindMessageServeEventsResult { events }.as_json(),
        ))
    }
}

struct WaitForMessageEventTask;

#[async_trait]
impl AdminTask for WaitForMessageEventTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let object = value.as_object().cloned().unwrap_or_default();
        let pattern = object
            .get("pattern")
            .filter(|value| !value.is_null())
            .map(MessagePattern::from_json)
            .transpose()
            .map_err(messaging_error)?
            .unwrap_or_default();
        let timeout = object
            .get("timeoutMillis")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let messaging = messaging_service(context)?;
        if messaging.journal().is_disabled() {
            return Err(Error::Internal(InternalError::new(
                "message journal is disabled",
            )));
        }
        let event = messaging
            .journal()
            .wait_for_event(&pattern, Duration::from_millis(timeout))
            .await;
        Ok(json_response(
            200,
            event.map_or(Value::Null, |event| event.as_json()),
        ))
    }
}

struct WaitForMessageEventsTask;

#[async_trait]
impl AdminTask for WaitForMessageEventsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let object = value.as_object().cloned().unwrap_or_default();
        let pattern = object
            .get("pattern")
            .filter(|value| !value.is_null())
            .map(MessagePattern::from_json)
            .transpose()
            .map_err(messaging_error)?
            .unwrap_or_default();
        let timeout = object
            .get("timeoutMillis")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let count = object
            .get("count")
            .and_then(Value::as_u64)
            .map_or(1, |count| count as usize);
        let messaging = messaging_service(context)?;
        if messaging.journal().is_disabled() {
            return Err(Error::Internal(InternalError::new(
                "message journal is disabled",
            )));
        }
        let events = messaging
            .journal()
            .wait_for_events(&pattern, count, Duration::from_millis(timeout))
            .await;
        Ok(json_response(
            200,
            GetMessageServeEventsResult {
                events,
                message_journal_disabled: false,
            }
            .as_json(),
        ))
    }
}

struct GetMessageEventTask;

#[async_trait]
impl AdminTask for GetMessageEventTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        let event = messaging.journal().get(id);
        Ok(json_response(
            200,
            event.map_or(Value::Null, |event| event.as_json()),
        ))
    }
}

struct RemoveMessageEventTask;

#[async_trait]
impl AdminTask for RemoveMessageEventTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let messaging = messaging_service(context)?;
        messaging.journal().remove(id);
        Ok(empty_json_response())
    }
}

struct RootRedirectTask;

#[async_trait]
impl AdminTask for RootRedirectTask {
    async fn execute(&self, _: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(Response::new(302).with_header("Location", "/__admin/"))
    }
}

struct ListMappingsTask;

#[async_trait]
impl AdminTask for ListMappingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        list_mappings_response(context, request)
    }
}

struct CreateMappingTask;

#[async_trait]
impl AdminTask for CreateMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let mapping = context.before_create(parse_mapping(request)?)?;
        let created = context.service().add(mapping).map_err(store_error)?;
        context.after_create(&created);
        Ok(json_response(201, created.to_json()))
    }
}

struct GetMappingTask;

#[async_trait]
impl AdminTask for GetMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let Some(mapping) = context.service().get(id_from_request(request)?) else {
            return Ok(Response::not_found());
        };
        Ok(json_response(200, mapping.to_json()))
    }
}

struct UpdateMappingTask;

#[async_trait]
impl AdminTask for UpdateMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let Some(old) = context.service().get(id) else {
            return Ok(Response::not_found());
        };
        let mut mapping = parse_mapping(request)?;
        mapping.id = id;
        let mapping = context.before_edit(&old, mapping)?;
        let updated = context.service().replace(mapping).map_err(store_error)?;
        context.after_edit(&old, &updated);
        Ok(json_response(200, updated.to_json()))
    }
}

struct DeleteMappingTask;

#[async_trait]
impl AdminTask for DeleteMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let Some(existing) = context.service().get(id) else {
            return Ok(Response::not_found());
        };
        context.before_remove(&existing)?;
        context.service().remove(id).map_err(store_error)?;
        context.after_remove(&existing);
        context.invalidate_template_cache();
        Ok(empty_json_response())
    }
}

struct ClearMappingsTask;

#[async_trait]
impl AdminTask for ClearMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.before_reset()?;
        context.service().reset_mappings().map_err(store_error)?;
        context.scenarios().reset_all();
        context.invalidate_template_cache();
        context.after_reset();
        Ok(empty_json_response())
    }
}

struct OldEditMappingTask;

#[async_trait]
impl AdminTask for OldEditMappingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let mapping = parse_mapping(request)?;
        context.service().replace(mapping).map_err(store_error)?;
        Ok(Response::new(204))
    }
}

struct SaveMappingsTask;

#[async_trait]
impl AdminTask for SaveMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.service().save().map_err(store_error)?;
        Ok(Response::new(200))
    }
}

struct ResetMappingsTask;

#[async_trait]
impl AdminTask for ResetMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.before_reset()?;
        context.service().reset().map_err(store_error)?;
        context.journal().clear();
        context.scenarios().reset_all();
        context.invalidate_template_cache();
        context.after_reset();
        Ok(Response::new(200))
    }
}

struct RemoveMappingsTask;

#[async_trait]
impl AdminTask for RemoveMappingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let mappings = StubMappingOrMappings::from_json(&value)
            .map_err(mapping_error)?
            .into_mappings();
        context
            .service()
            .remove_many(&mappings)
            .map_err(store_error)?;
        context.invalidate_template_cache();
        Ok(Response::new(200))
    }
}

struct FindByMetadataTask;

#[async_trait]
impl AdminTask for FindByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        let mappings = context.service().find_by_metadata(&pattern);
        Ok(list_json(200, &mappings))
    }
}

struct RemoveByMetadataTask;

#[async_trait]
impl AdminTask for RemoveByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        context
            .service()
            .remove_by_metadata(&pattern)
            .map_err(store_error)?;
        Ok(empty_json_response())
    }
}

struct ImportMappingsTask;

#[async_trait]
impl AdminTask for ImportMappingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let import = StubImport::from_json(&value).map_err(mapping_error)?;
        context.service().import(import).map_err(store_error)?;
        Ok(Response::new(200))
    }
}

struct UnmatchedMappingsTask;

#[async_trait]
impl AdminTask for UnmatchedMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let mappings = unmatched_mappings(context);
        Ok(list_json(200, &mappings))
    }
}

struct RemoveUnmatchedMappingsTask;

#[async_trait]
impl AdminTask for RemoveUnmatchedMappingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let mappings = unmatched_mappings(context);
        context
            .service()
            .remove_many(&mappings)
            .map_err(store_error)?;
        context.invalidate_template_cache();
        Ok(empty_json_response())
    }
}

struct ListFilesTask;

#[async_trait]
impl AdminTask for ListFilesTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let files = context.files().list().map_err(file_error)?;
        Ok(json_response(200, json!(files)))
    }
}

struct GetFileTask;

#[async_trait]
impl AdminTask for GetFileTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let path = file_path(request)?;
        match context.files().read(&path) {
            Ok(bytes) => {
                let content_type = content_type_for(&path, &bytes);
                Ok(Response::new(200)
                    .with_header("Content-Type", content_type)
                    .with_body(Entity::binary(bytes)))
            }
            Err(FileStoreError::NotFound) => Ok(Response::not_found()),
            Err(error) => Err(file_error(error)),
        }
    }
}

struct PutFileTask;

#[async_trait]
impl AdminTask for PutFileTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let path = file_path(request)?;
        let bytes = request_body_bytes(request);
        context.files().write(&path, &bytes).map_err(file_error)?;
        Ok(json_response(200, json!(STANDARD.encode(bytes))))
    }
}

struct DeleteFileTask;

#[async_trait]
impl AdminTask for DeleteFileTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let path = file_path(request)?;
        context.files().delete(&path).map_err(file_error)?;
        Ok(Response::new(200))
    }
}

struct GetRequestsTask;

#[async_trait]
impl AdminTask for GetRequestsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let mut events = context.journal().all();
        if request.query_params.get_all("unmatched").contains(&"true") {
            events.retain(|event| !event.was_matched);
        }
        if let Some(stub_id) = request.query_params.get_first("matchingStub") {
            let stub_id = Uuid::parse_str(stub_id).map_err(|_| {
                invalid_parameter(
                    "matchingStub",
                    format!("Query parameter matchingStub value '{stub_id}' is not a valid UUID"),
                )
            })?;
            events.retain(|event| {
                event
                    .stub_mapping
                    .as_ref()
                    .is_some_and(|mapping| mapping.id == stub_id)
            });
        }

        let total = events.len();
        let (limit, since) = limit_and_since(request)?;
        if let Some(since) = since {
            events.retain(|event| event.request.logged_date > since);
        }
        if let Some(limit) = limit {
            events.truncate(limit);
        }

        Ok(json_response(
            200,
            json!({
                "requests": events.iter().map(ServeEvent::to_json).collect::<Vec<_>>(),
                "meta": { "total": total },
                "requestJournalDisabled": context.journal().is_disabled()
            }),
        ))
    }
}

struct CountRequestsTask;

#[async_trait]
impl AdminTask for CountRequestsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_request_pattern(request)?;
        Ok(json_response(
            200,
            count_matching(context.journal(), &pattern).to_json(),
        ))
    }
}

struct FindRequestsTask;

#[async_trait]
impl AdminTask for FindRequestsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_request_pattern(request)?;
        let requests = find_matching(context.journal(), &pattern);
        Ok(requests_response(context, &requests))
    }
}

struct FindUnmatchedRequestsTask;

#[async_trait]
impl AdminTask for FindUnmatchedRequestsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let requests = find_unmatched(context.journal());
        Ok(requests_response(context, &requests))
    }
}

struct RemoveRequestsTask;

#[async_trait]
impl AdminTask for RemoveRequestsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_request_pattern(request)?;
        let removed = remove_matching(context.journal(), &pattern);
        Ok(json_response(
            200,
            json!({
                "serveEvents": removed.iter().map(ServeEvent::to_json).collect::<Vec<_>>()
            }),
        ))
    }
}

struct RemoveRequestsByMetadataTask;

#[async_trait]
impl AdminTask for RemoveRequestsByMetadataTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_metadata_pattern(request)?;
        let removed = remove_by_metadata(context.journal(), &pattern);
        Ok(json_response(
            200,
            json!({
                "serveEvents": removed.iter().map(ServeEvent::to_json).collect::<Vec<_>>()
            }),
        ))
    }
}

struct GetRequestTask;

#[async_trait]
impl AdminTask for GetRequestTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        match context.journal().get(id) {
            Some(event) => Ok(json_response(200, event.to_json())),
            None => Ok(Response::not_found()),
        }
    }
}

struct RemoveRequestTask;

#[async_trait]
impl AdminTask for RemoveRequestTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let id = id_from_request(request)?;
        let _ = context.journal().remove(id);
        Ok(empty_json_response())
    }
}

struct ResetRequestsTask;

#[async_trait]
impl AdminTask for ResetRequestsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.journal().clear();
        Ok(empty_json_response())
    }
}

struct FindNearMissesForUnmatchedTask;

#[async_trait]
impl AdminTask for FindNearMissesForUnmatchedTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let stubs = context.service().all();
        let near_misses = near_misses_for_unmatched(&stubs, context.journal(), context.scenarios());
        Ok(near_misses_response(&near_misses))
    }
}

struct FindNearMissesForRequestTask;

#[async_trait]
impl AdminTask for FindNearMissesForRequestTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let logged = request_from_json(&value).map_err(|error| {
            Error::InvalidInput(Errors::new(vec![
                ErrorDetail::new(10, "Invalid logged request").with_detail(error),
            ]))
        })?;
        let stubs = context.service().all();
        let near_misses = near_misses_for_request(&stubs, &logged, context.scenarios());
        Ok(near_misses_response(&near_misses))
    }
}

struct FindNearMissesForPatternTask;

#[async_trait]
impl AdminTask for FindNearMissesForPatternTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let pattern = parse_request_pattern(request)?;
        let near_misses = near_misses_for_pattern(context.journal(), &pattern);
        Ok(near_misses_response(&near_misses))
    }
}

struct GetScenariosTask;

#[async_trait]
impl AdminTask for GetScenariosTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let stubs = context.service().all();
        let names: BTreeSet<String> = stubs
            .iter()
            .filter_map(|mapping| mapping.scenario_name.clone())
            .collect();
        let scenarios = names
            .iter()
            .map(|name| {
                let mappings: Vec<StubMapping> = stubs
                    .iter()
                    .filter(|mapping| mapping.scenario_name.as_deref() == Some(name.as_str()))
                    .cloned()
                    .collect();
                let possible_states: Vec<String> = Scenarios::possible_states(&stubs, name)
                    .into_iter()
                    .collect();
                json!({
                    "id": name,
                    "name": name,
                    "state": context.scenarios().state(name),
                    "possibleStates": possible_states,
                    "mappings": mappings.iter().map(StubMapping::to_json).collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();

        Ok(json_response(200, json!({ "scenarios": scenarios })))
    }
}

struct ResetScenariosTask;

#[async_trait]
impl AdminTask for ResetScenariosTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.scenarios().reset_all();
        Ok(empty_json_response())
    }
}

struct SetScenarioStateTask;

#[async_trait]
impl AdminTask for SetScenarioStateTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let name = request.path_params.get_first("name").ok_or_else(|| {
            Error::InvalidParameter(Errors::single(10, "Scenario name is missing"))
        })?;
        let stubs = context.service().all();
        if !stubs
            .iter()
            .any(|mapping| mapping.scenario_name.as_deref() == Some(name))
        {
            return Err(Error::NotFound(Errors::new(vec![ErrorDetail::new(
                404,
                format!("Scenario {name} not found"),
            )])));
        }

        let body = request_body_bytes(request);
        if body.is_empty() {
            context.scenarios().reset(name);
            return Ok(empty_json_response());
        }

        let value: Value = serde_json::from_slice(&body).map_err(|error| {
            Error::InvalidInput(Errors::new(vec![
                ErrorDetail::new(10, "Invalid scenario state").with_detail(error.to_string()),
            ]))
        })?;
        let state = value.get("state").and_then(Value::as_str).ok_or_else(|| {
            Error::InvalidParameter(Errors::single(10, "Scenario state is missing"))
        })?;
        if !Scenarios::possible_states(&stubs, name).contains(state) {
            return Err(Error::InvalidParameter(Errors::new(vec![
                ErrorDetail::new(
                    11,
                    format!("Scenario {name} does not support state {state}"),
                ),
            ])));
        }
        context.scenarios().set_state(name, state);
        Ok(empty_json_response())
    }
}

struct HealthTask;

#[async_trait]
impl AdminTask for HealthTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(json_response(
            200,
            json!({
                "status": "healthy",
                "message": "Rmock is ok",
                "version": context.version(),
                "timestamp": jiff::Timestamp::now().to_string(),
                "uptimeInSeconds": context.uptime().as_secs()
            }),
        )
        .with_status_message("Rmock is ok"))
    }
}

struct VersionTask;

#[async_trait]
impl AdminTask for VersionTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        if request
            .header("accept")
            .is_some_and(|accept| accept.contains("text/plain"))
        {
            return Ok(Response::new(200)
                .with_header("Content-Type", "text/plain")
                .with_body(Entity::text(context.version())));
        }

        Ok(json_response(200, json!({ "version": context.version() })))
    }
}

struct DocsTask;

#[async_trait]
impl AdminTask for DocsTask {
    async fn execute(&self, _: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(Response::new(200)
            .with_header("Content-Type", "text/html")
            .with_body(Entity::text(openapi::DOC_INDEX_HTML)))
    }
}

struct SwaggerTask;

#[async_trait]
impl AdminTask for SwaggerTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(json_response(200, context.openapi().clone()))
    }
}

struct ResetAllTask;

#[async_trait]
impl AdminTask for ResetAllTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.engine_reset()?;
        Ok(Response::new(200))
    }
}

struct ShutdownTask;

#[async_trait]
impl AdminTask for ShutdownTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        context.shutdown();
        Ok(Response::new(200))
    }
}

struct CaCertTask;

#[async_trait]
impl AdminTask for CaCertTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let Some(pem) = context.ca_certificate_pem() else {
            return Err(Error::Internal(InternalError::new(
                "The Rmock CA certificate is unavailable because browser proxying is disabled or the CA could not be loaded",
            )));
        };
        Ok(Response::new(200)
            .with_header("Content-Type", "application/x-pem-file")
            .with_body(Entity::text(pem.as_ref())))
    }
}

struct GetSettingsTask;

#[async_trait]
impl AdminTask for GetSettingsTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(json_response(
            200,
            json!({ "settings": context.settings().get().to_json() }),
        ))
    }
}

struct UpdateSettingsTask;

#[async_trait]
impl AdminTask for UpdateSettingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let settings = GlobalSettings::from_admin_json(&value).map_err(settings_error)?;
        settings.validate().map_err(|message| {
            Error::InvalidInput(Errors::single_with_detail(
                10,
                "Invalid global settings",
                message,
            ))
        })?;
        let old = context.settings().get();
        context.before_settings_updated(&old, &settings);
        context.settings().replace(settings.clone());
        context.after_settings_updated(&old, &settings);
        Ok(Response::new(200))
    }
}

struct PatchExtendedSettingsTask;

#[async_trait]
impl AdminTask for PatchExtendedSettingsTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let extended = value
            .get("extended")
            .ok_or_else(|| {
                Error::InvalidInput(Errors::single_with_detail(
                    10,
                    "Invalid extended settings",
                    "extended is required",
                ))
            })
            .and_then(|extended| {
                rm_core::Metadata::from_value(extended.clone()).map_err(|error| {
                    Error::InvalidInput(Errors::single_with_detail(
                        10,
                        "Invalid extended settings",
                        error.to_string(),
                    ))
                })
            })?;
        let old = context.settings().get();
        let mut new_settings = old.clone();
        for (key, value) in extended {
            new_settings.extended.insert(key, value);
        }
        context.before_settings_updated(&old, &new_settings);
        context.settings().replace(new_settings.clone());
        context.after_settings_updated(&old, &new_settings);
        Ok(empty_json_response())
    }
}

fn exact(method: RequestMethod, path: &'static str, task: Arc<dyn AdminTask>) -> AdminRoute {
    AdminRoute {
        method,
        path: RoutePath::Exact(path.to_owned()),
        task,
    }
}

fn template(method: RequestMethod, path: &'static str, task: Arc<dyn AdminTask>) -> AdminRoute {
    AdminRoute {
        method,
        path: RoutePath::Template {
            raw: path.to_owned(),
            template: PathTemplate::parse(path).expect("admin route template must be valid"),
        },
        task,
    }
}

fn file_path(request: &Request) -> Result<String, Error> {
    request
        .path_params
        .get_first("0")
        .map(ToOwned::to_owned)
        .ok_or_else(|| invalid_parameter("path", "File path is missing"))
}

fn unmatched_mappings(context: &AdminContext) -> Vec<StubMapping> {
    let matched: BTreeSet<Uuid> = context
        .journal()
        .all()
        .into_iter()
        .filter_map(|event| event.stub_mapping.map(|mapping| mapping.id))
        .collect();
    context
        .service()
        .all()
        .into_iter()
        .filter(|mapping| !matched.contains(&mapping.id))
        .collect()
}

fn list_mappings_response(context: &AdminContext, request: &Request) -> Result<Response, Error> {
    let mappings = context.service().all();
    let total = mappings.len();
    let (limit, offset) = pagination_offset(request)?;
    let start = offset.min(total);
    let end = limit
        .map(|limit| start.saturating_add(limit).min(total))
        .unwrap_or(total);
    let page = &mappings[start..end];
    Ok(json_response(
        200,
        json!({
            "mappings": page.iter().map(StubMapping::to_json).collect::<Vec<_>>(),
            "meta": { "total": total }
        }),
    ))
}

fn list_json(status: u16, mappings: &[StubMapping]) -> Response {
    json_response(
        status,
        json!({
            "mappings": mappings.iter().map(StubMapping::to_json).collect::<Vec<_>>(),
            "meta": { "total": mappings.len() }
        }),
    )
}

fn pagination_offset(request: &Request) -> Result<(Option<usize>, usize), Error> {
    let limit = match request.query_params.get_first("limit") {
        Some(value) => Some(parse_non_negative("limit", value)?),
        None => None,
    };
    let offset = match request.query_params.get_first("offset") {
        Some(value) => parse_non_negative("offset", value)?,
        None => 0,
    };
    Ok((limit, offset))
}

fn limit_and_since(request: &Request) -> Result<(Option<usize>, Option<jiff::Timestamp>), Error> {
    let limit = match request.query_params.get_first("limit") {
        Some(value) => Some(parse_non_negative("limit", value)?),
        None => None,
    };
    let since = match request.query_params.get_first("since") {
        Some(value) => Some(value.parse::<jiff::Timestamp>().map_err(|_| {
            invalid_parameter("since", format!("{value} is not a valid ISO8601 date"))
        })?),
        None => None,
    };
    Ok((limit, since))
}

fn parse_non_negative(name: &str, value: &str) -> Result<usize, Error> {
    value
        .parse::<usize>()
        .map_err(|_| invalid_parameter(name, format!("{name} has invalid value '{value}'")))
}

fn parse_mapping(request: &Request) -> Result<StubMapping, Error> {
    let value = json_body(request)?;
    StubMapping::from_json(&value).map_err(mapping_error)
}

fn parse_metadata_pattern(request: &Request) -> Result<StringValuePattern, Error> {
    let value = json_body(request)?;
    StringValuePattern::from_json(&value).map_err(|error| {
        Error::InvalidInput(Errors::new(vec![
            ErrorDetail::new(10, "Invalid metadata pattern").with_detail(error.to_string()),
        ]))
    })
}

fn id_from_request(request: &Request) -> Result<Uuid, Error> {
    let value = request
        .path_params
        .get_first("id")
        .ok_or_else(|| invalid_parameter("id", "ID is missing from the path"))?;
    Uuid::parse_str(value).map_err(|_| {
        Error::InvalidParameter(Errors::single(10, format!("{value} is not a valid UUID")))
    })
}

fn parse_request_pattern(request: &Request) -> Result<RequestPattern, Error> {
    let value = json_body(request)?;
    RequestPattern::from_json(&value).map_err(|error| {
        Error::InvalidInput(Errors::new(vec![
            ErrorDetail::new(10, "Invalid request pattern").with_detail(error.to_string()),
        ]))
    })
}

fn requests_response(context: &AdminContext, requests: &[Request]) -> Response {
    json_response(
        200,
        json!({
            "requests": requests.iter().map(logged_request_json).collect::<Vec<_>>(),
            "requestJournalDisabled": context.journal().is_disabled()
        }),
    )
}

struct StartRecordingTask;

#[async_trait]
impl AdminTask for StartRecordingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let value = json_body(request)?;
        let spec = RecordSpec::from_json(&value).map_err(record_spec_error)?;
        recording_recorder(context)?
            .start(spec)
            .map_err(recording_error)?;
        Ok(empty_json_response())
    }
}

struct StopRecordingTask;

#[async_trait]
impl AdminTask for StopRecordingTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        match recording_recorder(context)?.stop() {
            Ok(snapshot) => Ok(snapshot_response(snapshot)),
            Err(error) => Err(recording_error(error)),
        }
    }
}

struct SnapshotRecordingTask;

#[async_trait]
impl AdminTask for SnapshotRecordingTask {
    async fn execute(&self, context: &AdminContext, request: &Request) -> Result<Response, Error> {
        let body = request_body_bytes(request);
        let spec = if body.is_empty() {
            RecordSpec::default()
        } else {
            let value: Value = serde_json::from_slice(&body).map_err(|error| {
                Error::InvalidInput(Errors::new(vec![
                    ErrorDetail::new(10, "Error parsing JSON").with_detail(error.to_string()),
                ]))
            })?;
            RecordSpec::from_json(&value).map_err(record_spec_error)?
        };
        Ok(snapshot_response(
            recording_recorder(context)?
                .snapshot(spec)
                .map_err(recording_error)?,
        ))
    }
}

struct RecordingStatusTask;

#[async_trait]
impl AdminTask for RecordingStatusTask {
    async fn execute(&self, context: &AdminContext, _: &Request) -> Result<Response, Error> {
        let status = recording_recorder(context)?.status();
        Ok(json_response(200, json!({ "status": status.as_str() })))
    }
}

struct RecorderIndexTask;

#[async_trait]
impl AdminTask for RecorderIndexTask {
    async fn execute(&self, _: &AdminContext, _: &Request) -> Result<Response, Error> {
        Ok(Response::new(200)
            .with_header("Content-Type", "text/html")
            .with_body(Entity::text(
                "<!doctype html><html><head><title>Rmock Recorder</title></head>\
                 <body><h1>Rmock Recorder</h1><p>Use the /__admin/recordings API to control recording.</p></body></html>",
            )))
    }
}

fn recording_recorder(context: &AdminContext) -> Result<&Arc<Recorder>, Error> {
    context.recorder().ok_or_else(|| {
        Error::NotImplemented(Errors::single(
            10,
            "Recording is not configured for this server",
        ))
    })
}

fn recording_error(error: RecordingError) -> Error {
    match error {
        RecordingError::NotRecording => {
            Error::InvalidParameter(Errors::single(30, "Not currently recording."))
        }
        RecordingError::Store(message) => Error::Internal(InternalError::new(message)),
    }
}

fn record_spec_error(message: String) -> Error {
    Error::InvalidInput(Errors::new(vec![
        ErrorDetail::new(10, "Invalid record spec").with_detail(message),
    ]))
}

fn snapshot_response(snapshot: SnapshotRecordResult) -> Response {
    json_response(200, snapshot.to_json())
}

fn near_misses_response(near_misses: &[NearMiss]) -> Response {
    json_response(
        200,
        json!({
            "nearMisses": near_misses.iter().map(NearMiss::to_json).collect::<Vec<_>>()
        }),
    )
}

fn request_body_bytes(request: &Request) -> Vec<u8> {
    request
        .body
        .as_bytes()
        .or_else(|| request.body.as_text().map(str::as_bytes))
        .unwrap_or_default()
        .to_vec()
}

fn json_body(request: &Request) -> Result<Value, Error> {
    let bytes = request_body_bytes(request);
    if bytes.is_empty() {
        return Err(Error::InvalidInput(Errors::single_with_detail(
            10,
            "Invalid JSON",
            "request body is empty",
        )));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        Error::InvalidInput(Errors::new(vec![
            ErrorDetail::new(10, "Error parsing JSON").with_detail(error.to_string()),
        ]))
    })
}

fn json_response(status: u16, value: Value) -> Response {
    Response::new(status)
        .with_header("Content-Type", "application/json")
        .with_body(Entity::json(value))
}

fn empty_json_response() -> Response {
    json_response(200, json!({}))
}

fn invalid_parameter(name: &str, detail: impl Into<String>) -> Error {
    Error::InvalidParameter(Errors::new(vec![
        ErrorDetail::new(15, "Invalid parameter")
            .with_source(format!("/{name}"))
            .with_detail(detail.into()),
    ]))
}

fn not_found(id: Uuid) -> Error {
    Error::NotFound(Errors::new(vec![
        ErrorDetail::new(10, "Stub mapping not found")
            .with_detail(format!("No stub mapping with ID {id}")),
    ]))
}

fn mapping_error(error: StubMappingError) -> Error {
    Error::InvalidInput(Errors::new(vec![
        ErrorDetail::new(10, "Invalid stub mapping").with_detail(error.to_string()),
    ]))
}

fn settings_error(message: String) -> Error {
    Error::InvalidInput(Errors::new(vec![
        ErrorDetail::new(10, "Invalid global settings").with_detail(message),
    ]))
}

fn file_error(error: FileStoreError) -> Error {
    match error {
        FileStoreError::Forbidden(path) => Error::NotPermitted(Errors::new(vec![
            ErrorDetail::new(50, "File access is not permitted")
                .with_detail(format!("Access to file {path} is not permitted")),
        ])),
        FileStoreError::NotFound => Error::NotFound(Errors::single(10, "File not found")),
        FileStoreError::Io(message) => Error::Internal(InternalError::new(message)),
    }
}

fn store_error(error: StoreError) -> Error {
    match error {
        StoreError::DuplicateId(id) => Error::InvalidParameter(Errors::new(vec![
            ErrorDetail::new(109, "Duplicate stub mapping ID")
                .with_detail(format!("A stub mapping with ID {id} already exists")),
        ])),
        StoreError::NotFound(id) => not_found(id),
        StoreError::Io { path, source } => Error::Internal(InternalError::new(format!(
            "mapping file operation failed for {}: {source}",
            path.display()
        ))),
        StoreError::Json { path, source } => Error::Internal(InternalError::new(format!(
            "invalid mapping file {}: {source}",
            path.display()
        ))),
        StoreError::Mapping { path, message } => Error::Internal(InternalError::new(format!(
            "invalid mapping file {}: {message}",
            path.display()
        ))),
        StoreError::Invalid(message) => Error::InvalidParameter(Errors::new(vec![
            ErrorDetail::new(10, "Invalid mapping operation").with_detail(message),
        ])),
    }
}

fn error_response(error: Error) -> Response {
    let status = error.status_code();
    let errors = error
        .errors()
        .cloned()
        .unwrap_or_else(|| Errors::single(10, error.public_message()));
    json_response(
        status,
        serde_json::to_value(errors).unwrap_or_else(|_| json!({ "errors": [] })),
    )
}

fn security_error_response(error: AdminSecurityError, security: &AdminSecurity) -> Response {
    match error {
        AdminSecurityError::HttpsRequired => error_response(Error::NotPermitted(Errors::single(
            40,
            "HTTPS is required for accessing the admin API",
        ))),
        AdminSecurityError::Unauthorized => {
            let mut response = Response::new(401);
            if security.uses_basic_auth() {
                response =
                    response.with_header("WWW-Authenticate", "Basic realm=\"Rmock Admin API\"");
            }
            response
        }
    }
}

fn admin_preflight(request: &Request) -> Response {
    let mut response = Response::new(200);
    add_admin_cors(&mut response, request);
    response
}

fn with_admin_cors(mut response: Response, request: &Request) -> Response {
    add_admin_cors(&mut response, request);
    response
}

fn add_admin_cors(response: &mut Response, request: &Request) {
    let origin = request.header("origin");
    if let Some(origin) = origin {
        response
            .headers
            .insert("Access-Control-Allow-Origin", origin);
        response.headers.insert("Vary", "Origin");
    } else if request.method == RequestMethod::options() {
        response.headers.insert("Access-Control-Allow-Origin", "*");
    }
    if request.method == RequestMethod::options() {
        response.headers.insert(
            "Access-Control-Allow-Methods",
            "OPTIONS,GET,POST,PUT,PATCH,DELETE",
        );
        if let Some(headers) = request.header("access-control-request-headers") {
            response
                .headers
                .insert("Access-Control-Allow-Headers", headers);
        } else {
            response.headers.insert("Access-Control-Allow-Headers", "*");
        }
    }
}
