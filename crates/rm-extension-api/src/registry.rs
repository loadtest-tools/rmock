// SPDX-License-Identifier: Apache-2.0

//! Deterministic extension registry and lifecycle.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use crate::{
    traits::{
        AdminApiExtension, AdminRequestFilter, AdminRequestFilterV2, Extension, ExtensionFactory,
        GlobalSettingsListener, MappingsLoaderExtension, PostServeAction,
        RecorderServeEventTransformer, RequestFilter, RequestFilterV2, RequestMatcherExtension,
        ResponseDefinitionTransformer, ResponseDefinitionTransformerV2, ResponseTransformer,
        ResponseTransformerV2, ServeEventListener, StubLifecycleListener, StubMappingTransformer,
        StubRequestFilter, StubRequestFilterV2, TemplateModelDataProvider, WebhookTransformer,
    },
    types::{ExtensionError, ExtensionName, ExtensionServices},
};

/// A deterministic registry of extension instances.
///
/// Registration order is preserved. Duplicate names are rejected, and
/// lifecycle start failures stop the server (after already-started extensions
/// have been stopped again).
pub struct ExtensionRegistry {
    factories: Vec<Arc<dyn ExtensionFactory>>,
    extensions: Vec<Arc<dyn Extension>>,
    index: BTreeMap<String, usize>,
    started: Mutex<Vec<String>>,
}

impl Default for ExtensionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ExtensionRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self {
            factories: Vec::new(),
            extensions: Vec::new(),
            index: BTreeMap::new(),
            started: Mutex::new(Vec::new()),
        }
    }

    /// Registers a factory. Factories are executed in registration order.
    pub fn register_factory(&mut self, factory: Arc<dyn ExtensionFactory>) {
        self.factories.push(factory);
    }

    /// Registers an extension instance.
    pub fn register(&mut self, extension: Arc<dyn Extension>) -> Result<(), ExtensionError> {
        let name = extension.name().as_str().to_owned();
        if name.trim().is_empty() {
            return Err(ExtensionError::Message(
                "extension name must not be empty".to_owned(),
            ));
        }
        if self.index.contains_key(&name) {
            return Err(ExtensionError::DuplicateName(name));
        }
        self.index.insert(name, self.extensions.len());
        self.extensions.push(extension);
        Ok(())
    }

    /// Creates extensions from all registered factories and registers them.
    pub fn create_factories(&mut self, services: &ExtensionServices) -> Result<(), ExtensionError> {
        let factories = self.factories.clone();
        for factory in factories {
            let created = factory.create(services)?;
            for extension in created {
                self.register(extension)?;
            }
        }
        Ok(())
    }

    /// Creates factory extensions and starts every registered extension.
    ///
    /// On failure, extensions started so far are stopped again.
    pub fn build_and_start(&mut self, services: &ExtensionServices) -> Result<(), ExtensionError> {
        self.create_factories(services)?;
        self.start_all(services)
    }

    /// Starts every registered extension in registration order.
    pub fn start_all(&self, services: &ExtensionServices) -> Result<(), ExtensionError> {
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for extension in &self.extensions {
            let name = extension.name().as_str().to_owned();
            if started.contains(&name) {
                continue;
            }
            match extension.start(services) {
                Ok(()) => started.push(name),
                Err(error) => {
                    drop(started);
                    self.stop_all();
                    return Err(match error {
                        ExtensionError::Start { message, .. } => ExtensionError::Start {
                            name: name.clone(),
                            message,
                        },
                        other => ExtensionError::Start {
                            name: name.clone(),
                            message: other.to_string(),
                        },
                    });
                }
            }
        }
        Ok(())
    }

    /// Starts a single registered extension by name.
    pub fn start_extension(
        &self,
        name: &str,
        services: &ExtensionServices,
    ) -> Result<(), ExtensionError> {
        let extension = self
            .get(name)
            .ok_or_else(|| ExtensionError::UnknownExtension(name.to_owned()))?;
        extension
            .start(services)
            .map_err(|error| ExtensionError::Start {
                name: name.to_owned(),
                message: error.to_string(),
            })?;
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !started.iter().any(|started| started == name) {
            started.push(name.to_owned());
        }
        Ok(())
    }

    /// Stops all started extensions in reverse registration order. Idempotent.
    pub fn stop_all(&self) {
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for name in started.iter().rev() {
            if let Some(index) = self.index.get(name)
                && let Some(extension) = self.extensions.get(*index)
            {
                extension.stop();
            }
        }
        started.clear();
    }

    /// Returns the number of registered extensions.
    pub fn len(&self) -> usize {
        self.extensions.len()
    }

    /// Returns true when no extensions are registered.
    pub fn is_empty(&self) -> bool {
        self.extensions.is_empty()
    }

    /// Returns all extension names in registration order.
    pub fn names(&self) -> Vec<String> {
        self.extensions
            .iter()
            .map(|extension| extension.name().as_str().to_owned())
            .collect()
    }

    /// Returns true when an extension with the supplied name exists.
    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    /// Returns an extension by name.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Extension>> {
        self.index
            .get(name)
            .and_then(|index| self.extensions.get(*index))
    }

    /// Returns all extensions in registration order.
    pub fn extensions(&self) -> &[Arc<dyn Extension>] {
        &self.extensions
    }

    /// Fails when any supplied name is not registered.
    pub fn ensure_known<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), ExtensionError> {
        for name in names {
            if !self.contains(name) {
                return Err(ExtensionError::UnknownExtension(name.to_owned()));
            }
        }
        Ok(())
    }

    fn facet<'a, T: ?Sized>(
        &'a self,
        accessor: impl Fn(&'a dyn Extension) -> Option<&'a T>,
    ) -> Vec<(&'a str, &'a T)> {
        self.extensions
            .iter()
            .filter_map(|extension| {
                accessor(extension.as_ref()).map(|facet| (extension.name().as_str(), facet))
            })
            .collect()
    }

    /// Returns response transformers in registration order.
    pub fn response_transformers(&self) -> Vec<(&str, &dyn ResponseTransformer)> {
        self.facet(Extension::as_response_transformer)
    }

    /// Returns v2 response transformers in registration order.
    pub fn response_transformers_v2(&self) -> Vec<(&str, &dyn ResponseTransformerV2)> {
        self.facet(Extension::as_response_transformer_v2)
    }

    /// Returns response definition transformers in registration order.
    pub fn response_definition_transformers(
        &self,
    ) -> Vec<(&str, &dyn ResponseDefinitionTransformer)> {
        self.facet(Extension::as_response_definition_transformer)
    }

    /// Returns v2 response definition transformers in registration order.
    pub fn response_definition_transformers_v2(
        &self,
    ) -> Vec<(&str, &dyn ResponseDefinitionTransformerV2)> {
        self.facet(Extension::as_response_definition_transformer_v2)
    }

    /// Returns stub mapping transformers in registration order.
    pub fn stub_mapping_transformers(&self) -> Vec<(&str, &dyn StubMappingTransformer)> {
        self.facet(Extension::as_stub_mapping_transformer)
    }

    /// Returns v1 request filters.
    pub fn request_filters(&self) -> Vec<(&str, &dyn RequestFilter)> {
        self.facet(Extension::as_request_filter)
    }

    /// Returns v2 request filters.
    pub fn request_filters_v2(&self) -> Vec<(&str, &dyn RequestFilterV2)> {
        self.facet(Extension::as_request_filter_v2)
    }

    /// Returns v1 stub request filters.
    pub fn stub_request_filters(&self) -> Vec<(&str, &dyn StubRequestFilter)> {
        self.facet(Extension::as_stub_request_filter)
    }

    /// Returns v2 stub request filters.
    pub fn stub_request_filters_v2(&self) -> Vec<(&str, &dyn StubRequestFilterV2)> {
        self.facet(Extension::as_stub_request_filter_v2)
    }

    /// Returns v1 admin request filters.
    pub fn admin_request_filters(&self) -> Vec<(&str, &dyn AdminRequestFilter)> {
        self.facet(Extension::as_admin_request_filter)
    }

    /// Returns v2 admin request filters.
    pub fn admin_request_filters_v2(&self) -> Vec<(&str, &dyn AdminRequestFilterV2)> {
        self.facet(Extension::as_admin_request_filter_v2)
    }

    /// Returns serve event listeners in registration order.
    pub fn serve_event_listeners(&self) -> Vec<(&str, &dyn ServeEventListener)> {
        self.facet(Extension::as_serve_event_listener)
    }

    /// Returns post-serve actions in registration order.
    pub fn post_serve_actions(&self) -> Vec<(&str, &dyn PostServeAction)> {
        self.facet(Extension::as_post_serve_action)
    }

    /// Returns stub lifecycle listeners in registration order.
    pub fn stub_lifecycle_listeners(&self) -> Vec<(&str, &dyn StubLifecycleListener)> {
        self.facet(Extension::as_stub_lifecycle_listener)
    }

    /// Returns template helper providers in registration order.
    pub fn template_helper_providers(
        &self,
    ) -> Vec<(&str, &dyn rm_template::TemplateHelperProvider)> {
        self.facet(Extension::as_template_helper_provider)
    }

    /// Returns template model data providers in registration order.
    pub fn template_model_data_providers(&self) -> Vec<(&str, &dyn TemplateModelDataProvider)> {
        self.facet(Extension::as_template_model_data_provider)
    }

    /// Returns custom request matchers in registration order.
    pub fn request_matchers(&self) -> Vec<(&str, &dyn RequestMatcherExtension)> {
        self.facet(Extension::as_request_matcher)
    }

    /// Returns admin API extensions in registration order.
    pub fn admin_api_extensions(&self) -> Vec<(&str, &dyn AdminApiExtension)> {
        self.facet(Extension::as_admin_api_extension)
    }

    /// Returns mappings loaders in registration order.
    pub fn mappings_loaders(&self) -> Vec<(&str, &dyn MappingsLoaderExtension)> {
        self.facet(Extension::as_mappings_loader)
    }

    /// Returns global settings listeners in registration order.
    pub fn global_settings_listeners(&self) -> Vec<(&str, &dyn GlobalSettingsListener)> {
        self.facet(Extension::as_global_settings_listener)
    }

    /// Returns recorder serve event transformers in registration order.
    pub fn recorder_transformers(&self) -> Vec<(&str, &dyn RecorderServeEventTransformer)> {
        self.facet(Extension::as_recorder_serve_event_transformer)
    }

    /// Returns message action transformers in registration order.
    pub fn message_transformers(&self) -> Vec<(&str, &dyn rm_messaging::MessageActionTransformer)> {
        self.facet(Extension::as_message_action_transformer)
    }

    /// Returns channel provider drivers in registration order.
    pub fn channel_provider_drivers(
        &self,
    ) -> Vec<(&str, &dyn rm_messaging::ChannelProviderDriver)> {
        self.facet(Extension::as_channel_provider_driver)
    }

    /// Returns webhook transformers in registration order.
    pub fn webhook_transformers(&self) -> Vec<(&str, &dyn WebhookTransformer)> {
        self.facet(Extension::as_webhook_transformer)
    }
}

impl std::fmt::Debug for ExtensionRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExtensionRegistry")
            .field("names", &self.names())
            .finish()
    }
}

/// Convenience helper for constructing an extension name.
pub fn extension_name(name: impl Into<String>) -> Result<ExtensionName, ExtensionError> {
    ExtensionName::new(name)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use rm_core::{
        RmockConfig,
        ports::{NoopNotifier, SystemClock, SystemRng, UuidGenerator},
    };

    use super::ExtensionRegistry;
    use crate::{Extension, ExtensionError, ExtensionName, ExtensionServices};

    struct TestExtension {
        name: ExtensionName,
        starts: Arc<AtomicUsize>,
        order: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl TestExtension {
        fn new(name: &str, order: Arc<std::sync::Mutex<Vec<String>>>) -> Self {
            Self {
                name: ExtensionName::new(name).expect("name"),
                starts: Arc::new(AtomicUsize::new(0)),
                order,
            }
        }
    }

    impl Extension for TestExtension {
        fn name(&self) -> &ExtensionName {
            &self.name
        }

        fn start(&self, _: &ExtensionServices) -> Result<(), ExtensionError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("start-{}", self.name));
            Ok(())
        }

        fn stop(&self) {
            self.order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("stop-{}", self.name));
        }
    }

    fn services() -> ExtensionServices {
        ExtensionServices {
            config: Arc::new(RmockConfig::default()),
            clock: Arc::new(SystemClock),
            rng: Arc::new(SystemRng::new()),
            ids: Arc::new(UuidGenerator),
            notifier: Arc::new(NoopNotifier),
            stub_service: Arc::new(rm_store::StubMappingService::in_memory()),
            template_engine: None,
            files_root: std::path::PathBuf::from("__files"),
            http: None,
            capabilities: crate::ExtensionCapabilities::default(),
        }
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut registry = ExtensionRegistry::new();
        registry
            .register(Arc::new(TestExtension::new("dup", Arc::clone(&order))))
            .expect("first");
        let error = registry
            .register(Arc::new(TestExtension::new("dup", order)))
            .expect_err("duplicate");
        assert!(matches!(error, ExtensionError::DuplicateName(name) if name == "dup"));
    }

    #[test]
    fn lifecycle_is_deterministic_and_idempotent() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut registry = ExtensionRegistry::new();
        registry
            .register(Arc::new(TestExtension::new("a", Arc::clone(&order))))
            .expect("a");
        registry
            .register(Arc::new(TestExtension::new("b", Arc::clone(&order))))
            .expect("b");

        registry.start_all(&services()).expect("start");
        registry.stop_all();
        registry.stop_all();

        assert_eq!(
            *order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec!["start-a", "start-b", "stop-b", "stop-a"]
        );
    }

    #[test]
    fn unknown_names_are_reported() {
        let registry = ExtensionRegistry::new();
        assert!(matches!(
            registry.ensure_known(["missing"]),
            Err(ExtensionError::UnknownExtension(name)) if name == "missing"
        ));
    }
}
