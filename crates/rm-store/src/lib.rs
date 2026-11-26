// SPDX-License-Identifier: Apache-2.0

//! Stub mapping model, storage, file mappings and high-level service.

pub mod error;
pub mod file;
pub mod service;
pub mod store;
pub mod stub_mapping;

pub use error::{StoreError, StoreResult};
pub use file::{FileMappingsSaver, JsonFileMappingsSource, MappingsSaver, MappingsSource};
pub use service::StubMappingService;
pub use store::{InMemoryStubMappingStore, StubMappingStore, StubMatch, StubSelection};
pub use stub_mapping::{
    DEFAULT_PRIORITY, DuplicatePolicy, StubImport, StubImportOptions, StubMapping,
    StubMappingError, StubMappingOrMappings,
};

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-store";
