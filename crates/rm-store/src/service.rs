// SPDX-License-Identifier: Apache-2.0

use std::{path::PathBuf, sync::Arc};

use rm_core::Request;
use rm_matching::StringValuePattern;
use uuid::Uuid;

use crate::{
    error::{StoreError, StoreResult},
    file::{FileMappingsSaver, JsonFileMappingsSource, MappingsSaver, MappingsSource},
    store::{InMemoryStubMappingStore, StubMappingStore, StubSelection},
    stub_mapping::{DuplicatePolicy, StubImport, StubMapping},
};

/// High-level stub mapping operations used by the admin API and server.
#[derive(Clone)]
pub struct StubMappingService {
    store: Arc<dyn StubMappingStore>,
    source: Option<Arc<dyn MappingsSource>>,
    saver: Option<Arc<dyn MappingsSaver>>,
}

impl StubMappingService {
    /// Creates an in-memory service.
    pub fn in_memory() -> Self {
        Self::with_store(Arc::new(InMemoryStubMappingStore::new()))
    }

    /// Creates a service with a custom store.
    pub fn with_store(store: Arc<dyn StubMappingStore>) -> Self {
        Self {
            store,
            source: None,
            saver: None,
        }
    }

    /// Creates a service with source and saver.
    pub fn with_source_saver(
        store: Arc<dyn StubMappingStore>,
        source: Option<Arc<dyn MappingsSource>>,
        saver: Option<Arc<dyn MappingsSaver>>,
    ) -> Self {
        Self {
            store,
            source,
            saver,
        }
    }

    /// Creates a service backed by an in-memory store and a mappings directory.
    pub fn with_file_root(mappings_directory: impl Into<PathBuf>) -> Self {
        Self::with_file_root_and_filename_template(mappings_directory, None)
    }

    /// Creates a file-backed service with an optional mapping filename template.
    pub fn with_file_root_and_filename_template(
        mappings_directory: impl Into<PathBuf>,
        filename_template: Option<String>,
    ) -> Self {
        let directory = mappings_directory.into();
        Self::with_source_saver(
            Arc::new(InMemoryStubMappingStore::new()),
            Some(Arc::new(JsonFileMappingsSource::new(directory.clone()))),
            Some(Arc::new(
                FileMappingsSaver::new(directory).with_filename_template(filename_template),
            )),
        )
    }

    /// Returns the underlying store.
    pub fn store(&self) -> &Arc<dyn StubMappingStore> {
        &self.store
    }

    /// Loads default mappings from the configured source.
    pub fn load_defaults(&self) -> StoreResult<usize> {
        let Some(source) = &self.source else {
            return Ok(0);
        };
        let mappings = source.load()?;
        let count = mappings.len();
        for mapping in mappings {
            self.store.add(mapping)?;
        }
        Ok(count)
    }

    /// Adds a mapping.
    pub fn add(&self, mapping: StubMapping) -> StoreResult<StubMapping> {
        let added = self.store.add(mapping)?;
        if added.should_be_persisted()
            && let Some(saver) = &self.saver
            && let Err(error) = saver.save(std::slice::from_ref(&added))
        {
            let _ = self.store.remove(added.id);
            return Err(error);
        }
        Ok(added)
    }

    /// Gets a mapping.
    pub fn get(&self, id: Uuid) -> Option<StubMapping> {
        self.store.get(id)
    }

    /// Removes a mapping.
    pub fn remove(&self, id: Uuid) -> StoreResult<StubMapping> {
        let existing = self.store.get(id).ok_or(StoreError::NotFound(id))?;
        let removed = self.store.remove(id)?;
        if existing.should_be_persisted()
            && let Some(saver) = &self.saver
        {
            saver.remove(id)?;
        }
        Ok(removed)
    }

    /// Removes mappings by ID, ignoring missing entries.
    pub fn remove_many(&self, mappings: &[StubMapping]) -> StoreResult<usize> {
        let mut removed = 0;
        for mapping in mappings {
            if self.store.get(mapping.id).is_some() {
                self.remove(mapping.id)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Replaces a mapping.
    pub fn replace(&self, mapping: StubMapping) -> StoreResult<StubMapping> {
        let existing = self
            .store
            .get(mapping.id)
            .ok_or(StoreError::NotFound(mapping.id))?;
        let replaced = self.store.replace(mapping)?;

        if replaced.should_be_persisted() {
            if let Some(saver) = &self.saver
                && let Err(error) = saver.save(std::slice::from_ref(&replaced))
            {
                self.store.replace(existing)?;
                return Err(error);
            }
        } else if existing.should_be_persisted()
            && let Some(saver) = &self.saver
        {
            saver.remove(replaced.id)?;
        }

        Ok(replaced)
    }

    /// Lists all mappings.
    pub fn all(&self) -> Vec<StubMapping> {
        self.store.all()
    }

    /// Selects the best matching stub.
    pub fn select_best(&self, request: &Request) -> StubSelection {
        self.store.select_best(request)
    }

    /// Finds mappings by a metadata pattern.
    pub fn find_by_metadata(&self, pattern: &StringValuePattern) -> Vec<StubMapping> {
        self.store.find_by_metadata(pattern)
    }

    /// Removes mappings by a metadata pattern.
    pub fn remove_by_metadata(
        &self,
        pattern: &StringValuePattern,
    ) -> StoreResult<Vec<StubMapping>> {
        let matching = self.store.find_by_metadata(pattern);
        let mut removed = Vec::with_capacity(matching.len());
        for mapping in matching {
            removed.push(self.remove(mapping.id)?);
        }
        Ok(removed)
    }

    /// Marks all mappings persistent and saves them.
    pub fn save(&self) -> StoreResult<Vec<PathBuf>> {
        let Some(saver) = &self.saver else {
            return Ok(Vec::new());
        };

        let mut mappings = self.store.all();
        for mapping in &mut mappings {
            if !mapping.should_be_persisted() {
                mapping.persistent = Some(true);
                self.store.replace(mapping.clone())?;
            }
        }
        saver.save(&mappings)
    }

    /// Clears runtime mappings and reloads defaults.
    pub fn reset(&self) -> StoreResult<usize> {
        self.store.clear()?;
        self.load_defaults()
    }

    /// Removes all mappings, including persisted mapping files, without
    /// reloading defaults. This mirrors Java's `resetMappings()`.
    pub fn reset_mappings(&self) -> StoreResult<()> {
        for mapping in self.store.all() {
            if mapping.should_be_persisted()
                && let Some(saver) = &self.saver
            {
                saver.remove(mapping.id)?;
            }
        }
        self.store.clear()
    }

    /// Imports mappings according to the supplied options.
    pub fn import(&self, import: StubImport) -> StoreResult<usize> {
        if import.import_options.delete_all_not_in_import {
            let imported_ids: std::collections::BTreeSet<Uuid> =
                import.mappings.iter().map(|mapping| mapping.id).collect();
            for existing in self.store.all() {
                if !imported_ids.contains(&existing.id) {
                    self.remove(existing.id)?;
                }
            }
        }

        let mut count = 0;
        for mapping in import.mappings {
            match self.store.get(mapping.id) {
                Some(_) if import.import_options.duplicate_policy == DuplicatePolicy::Ignore => {}
                Some(_) => {
                    self.replace(mapping)?;
                    count += 1;
                }
                None => {
                    self.add(mapping)?;
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Clears all mappings.
    pub fn clear(&self) -> StoreResult<()> {
        self.store.clear()
    }
}

impl Default for StubMappingService {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl std::fmt::Debug for StubMappingService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StubMappingService")
            .field("mappings", &self.store.all().len())
            .finish()
    }
}

/// Returns an error when a service has no saver and saving is required.
pub fn require_saver(service: &StubMappingService) -> StoreResult<()> {
    if service.saver.is_some() {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "no mappings saver configured".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::StubMappingService;
    use crate::stub_mapping::{DuplicatePolicy, StubImport, StubImportOptions, StubMapping};

    fn mapping(path: &str, persistent: bool) -> StubMapping {
        StubMapping::from_json(&json!({
            "persistent": persistent,
            "request": { "urlPath": path },
            "response": { "status": 200 }
        }))
        .expect("mapping")
    }

    #[test]
    fn add_list_and_reset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let service = StubMappingService::with_file_root(dir.path());
        let added = service.add(mapping("/a", true)).expect("add");
        assert_eq!(service.all().len(), 1);
        service.save().expect("save");

        service.clear().expect("clear");
        assert!(service.all().is_empty());
        assert_eq!(service.load_defaults().expect("load"), 1);
        assert_eq!(service.get(added.id).expect("get").id, added.id);
    }

    #[test]
    fn import_overwrite_and_ignore() {
        let service = StubMappingService::in_memory();
        let existing = service.add(mapping("/a", false)).expect("add");

        let mut replacement = mapping("/b", false);
        replacement.id = existing.id;
        let imported = service
            .import(StubImport {
                mappings: vec![replacement.clone()],
                import_options: StubImportOptions {
                    duplicate_policy: DuplicatePolicy::Overwrite,
                    delete_all_not_in_import: false,
                },
            })
            .expect("import");
        assert_eq!(imported, 1);
        assert_eq!(
            service.get(existing.id).expect("get").request.to_json()["urlPath"],
            "/b"
        );

        let imported = service
            .import(StubImport {
                mappings: vec![mapping("/c", false)],
                import_options: StubImportOptions {
                    duplicate_policy: DuplicatePolicy::Ignore,
                    delete_all_not_in_import: false,
                },
            })
            .expect("import");
        assert_eq!(imported, 1);
        assert_eq!(service.all().len(), 2);
    }

    #[test]
    fn saves_persistent_mappings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let service = StubMappingService::with_file_root(dir.path());
        service.add(mapping("/a", true)).expect("add");
        service.add(mapping("/b", false)).expect("add");
        assert_eq!(service.save().expect("save").len(), 2);
    }
}
