// SPDX-License-Identifier: Apache-2.0

//! Example native extension for Rmock.
//!
//! The extension contributes:
//! - a response transformer named `demo-upper` that uppercases text bodies;
//! - a serve event listener named `demo-listener` that counts completed
//!   requests.
//!
//! Native extensions are linked into the server binary or embedded test
//! process. They are not loaded from JARs or a classpath.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use rm_core::{Entity, Parameters, Response};
use rm_extension_api::{
    Extension, ExtensionName, ExtensionServices, ResponseTransformerV2, ServeEvent,
    ServeEventListener, ServeEventPhase,
};

/// A small demonstration extension.
pub struct DemoExtension {
    name: ExtensionName,
    completed: AtomicUsize,
}

impl DemoExtension {
    /// Creates the extension.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            name: ExtensionName::new("demo").expect("static name"),
            completed: AtomicUsize::new(0),
        })
    }

    /// Returns the number of completed serve events observed so far.
    pub fn completed_requests(&self) -> usize {
        self.completed.load(Ordering::SeqCst)
    }
}

impl Extension for DemoExtension {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn start(&self, _services: &ExtensionServices) -> Result<(), rm_extension_api::ExtensionError> {
        Ok(())
    }

    fn as_response_transformer_v2(&self) -> Option<&dyn ResponseTransformerV2> {
        Some(self)
    }

    fn as_serve_event_listener(&self) -> Option<&dyn ServeEventListener> {
        Some(self)
    }
}

impl ResponseTransformerV2 for DemoExtension {
    fn transform(
        &self,
        mut response: Response,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<Response, rm_extension_api::ExtensionError> {
        if let Entity::Text { .. } = &response.body
            && let Some(text) = response.body.as_text()
        {
            response.body = Entity::text(text.to_uppercase());
        }
        Ok(response)
    }
}

impl ServeEventListener for DemoExtension {
    fn apply_globally(&self) -> bool {
        false
    }

    fn after_complete(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), rm_extension_api::ExtensionError> {
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn on_event(
        &self,
        phase: ServeEventPhase,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), rm_extension_api::ExtensionError> {
        if phase == ServeEventPhase::AfterComplete {
            self.after_complete(event, parameters)?;
        }
        Ok(())
    }
}
