// SPDX-License-Identifier: Apache-2.0

use std::{collections::BTreeMap, sync::RwLock};

use rm_core::{Metadata, PathParams, Request};
use rm_matching::{Candidate, MatchResult, StringValuePattern, select_best as select_matching};
use uuid::Uuid;

use crate::{
    error::{StoreError, StoreResult},
    stub_mapping::StubMapping,
};

/// A matched stub and its match details.
#[derive(Clone, Debug)]
pub struct StubMatch {
    /// Matched mapping.
    pub mapping: StubMapping,
    /// Match result.
    pub result: MatchResult,
    /// Path parameters extracted while matching.
    pub path_params: PathParams,
}

/// Result of selecting the best stub.
#[derive(Clone, Debug, Default)]
pub struct StubSelection {
    /// Exact match, when present.
    pub matched: Option<StubMatch>,
    /// Closest non-exact candidates.
    pub near_misses: Vec<StubMatch>,
}

/// Storage interface for stub mappings.
pub trait StubMappingStore: Send + Sync {
    /// Adds a mapping, assigning an insertion index.
    fn add(&self, mapping: StubMapping) -> StoreResult<StubMapping>;

    /// Gets a mapping by ID.
    fn get(&self, id: Uuid) -> Option<StubMapping>;

    /// Removes a mapping by ID.
    fn remove(&self, id: Uuid) -> StoreResult<StubMapping>;

    /// Replaces an existing mapping.
    fn replace(&self, mapping: StubMapping) -> StoreResult<StubMapping>;

    /// Removes all mappings.
    fn clear(&self) -> StoreResult<()>;

    /// Returns all mappings in selection order.
    fn all(&self) -> Vec<StubMapping>;

    /// Returns all mappings that match the request exactly.
    fn find_matching(&self, request: &Request) -> Vec<(StubMapping, MatchResult)> {
        self.all()
            .into_iter()
            .filter_map(|mapping| {
                let outcome = mapping.request.match_request(request);
                outcome.is_exact().then_some((mapping, outcome.result))
            })
            .collect()
    }

    /// Finds mappings whose metadata matches a pattern.
    fn find_by_metadata(&self, pattern: &StringValuePattern) -> Vec<StubMapping> {
        self.all()
            .into_iter()
            .filter(|mapping| {
                let metadata = mapping.metadata.as_value().to_string();
                pattern.match_value(Some(&metadata)).is_exact()
            })
            .collect()
    }

    /// Removes mappings whose metadata matches a pattern.
    fn remove_by_metadata(&self, pattern: &StringValuePattern) -> StoreResult<Vec<StubMapping>> {
        let matching = self.find_by_metadata(pattern);
        let mut removed = Vec::with_capacity(matching.len());
        for mapping in matching {
            removed.push(self.remove(mapping.id)?);
        }
        Ok(removed)
    }

    /// Selects the highest-priority exact match and collects near misses.
    fn select_best(&self, request: &Request) -> StubSelection {
        let snapshot = self.all();
        let candidates = snapshot.iter().map(|mapping| Candidate {
            value: mapping,
            pattern: &mapping.request,
            priority: mapping.priority_value(),
            insertion_index: mapping.insertion_index,
            allowed: true,
        });
        let selection = select_matching(request, candidates);

        let matched = selection.matched.map(|mapping| StubMatch {
            mapping: mapping.clone(),
            result: MatchResult::exact(),
            path_params: selection.path_params.clone(),
        });
        let near_misses = selection
            .near_misses
            .into_iter()
            .map(|near_miss| StubMatch {
                mapping: near_miss.value.clone(),
                result: near_miss.result,
                path_params: near_miss.path_params,
            })
            .collect();

        StubSelection {
            matched,
            near_misses,
        }
    }
}

#[derive(Default)]
struct InMemoryState {
    mappings: BTreeMap<Uuid, StubMapping>,
    next_insertion_index: i64,
}

/// Thread-safe in-memory stub store.
#[derive(Default)]
pub struct InMemoryStubMappingStore {
    state: RwLock<InMemoryState>,
}

impl InMemoryStubMappingStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of mappings.
    pub fn len(&self) -> usize {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .len()
    }

    /// Returns true when the store is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl StubMappingStore for InMemoryStubMappingStore {
    fn add(&self, mut mapping: StubMapping) -> StoreResult<StubMapping> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.mappings.contains_key(&mapping.id) {
            return Err(StoreError::DuplicateId(mapping.id));
        }

        let insertion_index = if mapping.insertion_index > 0 {
            mapping.insertion_index
        } else {
            state.next_insertion_index
        };
        state.next_insertion_index = state
            .next_insertion_index
            .max(insertion_index.saturating_add(1));
        mapping.insertion_index = insertion_index;
        state.mappings.insert(mapping.id, mapping.clone());
        Ok(mapping)
    }

    fn get(&self, id: Uuid) -> Option<StubMapping> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .get(&id)
            .cloned()
    }

    fn remove(&self, id: Uuid) -> StoreResult<StubMapping> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .remove(&id)
            .ok_or(StoreError::NotFound(id))
    }

    fn replace(&self, mut mapping: StubMapping) -> StoreResult<StubMapping> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let existing = state
            .mappings
            .get(&mapping.id)
            .ok_or(StoreError::NotFound(mapping.id))?;
        mapping.insertion_index = existing.insertion_index;
        state.mappings.insert(mapping.id, mapping.clone());
        Ok(mapping)
    }

    fn clear(&self) -> StoreResult<()> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.mappings.clear();
        state.next_insertion_index = 0;
        Ok(())
    }

    fn all(&self) -> Vec<StubMapping> {
        let mut mappings: Vec<StubMapping> = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .values()
            .cloned()
            .collect();
        mappings.sort_by(|left, right| {
            left.priority_value()
                .cmp(&right.priority_value())
                .then_with(|| right.insertion_index.cmp(&left.insertion_index))
                .then_with(|| left.id.cmp(&right.id))
        });
        mappings
    }
}

/// Metadata matcher helper retained for callers that reason about metadata
/// objects rather than string value patterns.
pub fn metadata_matches(expected: &Metadata, actual: &Metadata) -> bool {
    expected
        .as_map()
        .iter()
        .all(|(key, value)| actual.get(key) == Some(value))
}

#[cfg(test)]
mod tests {
    use rm_core::{Request, RequestMethod, url::PathAndQuery};
    use serde_json::json;

    use super::{InMemoryStubMappingStore, StubMappingStore};
    use crate::stub_mapping::StubMapping;

    fn mapping(path: &str, priority: Option<i32>) -> StubMapping {
        let mut mapping = StubMapping::from_json(&json!({
            "request": { "urlPath": path },
            "response": { "status": 200, "body": path },
            "priority": priority
        }))
        .expect("mapping");
        mapping.insertion_index = 0;
        mapping
    }

    fn request(path: &str) -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        )
    }

    #[test]
    fn add_get_replace_remove() {
        let store = InMemoryStubMappingStore::new();
        let added = store.add(mapping("/a", None)).expect("add");
        assert_eq!(store.len(), 1);
        assert!(store.get(added.id).is_some());
        assert!(store.add(added.clone()).is_err());

        let mut replacement = mapping("/b", Some(1));
        replacement.id = added.id;
        let replaced = store.replace(replacement).expect("replace");
        assert_eq!(replaced.request.to_json()["urlPath"], "/b");

        store.remove(added.id).expect("remove");
        assert!(store.get(added.id).is_none());
    }

    #[test]
    fn all_is_sorted_by_priority_and_insertion() {
        let store = InMemoryStubMappingStore::new();
        store.add(mapping("/a", None)).expect("add");
        store.add(mapping("/b", Some(1))).expect("add");
        store.add(mapping("/c", Some(1))).expect("add");

        let all = store.all();
        assert_eq!(all[0].request.to_json()["urlPath"], "/c");
        assert_eq!(all[1].request.to_json()["urlPath"], "/b");
        assert_eq!(all[2].request.to_json()["urlPath"], "/a");
    }

    #[test]
    fn selects_best_match() {
        let store = InMemoryStubMappingStore::new();
        store.add(mapping("/a", None)).expect("add");
        store.add(mapping("/b", Some(1))).expect("add");

        let selection = store.select_best(&request("/a"));
        assert_eq!(
            selection
                .matched
                .expect("matched")
                .mapping
                .request
                .to_json()["urlPath"],
            "/a"
        );
    }

    #[test]
    fn finds_by_metadata_pattern() {
        let store = InMemoryStubMappingStore::new();
        let mut mapping = mapping("/a", None);
        mapping.metadata =
            rm_core::Metadata::from_value(json!({ "team": "payments" })).expect("metadata");
        store.add(mapping).expect("add");

        let pattern = rm_matching::StringValuePattern::from_json(&json!({
            "matchesJsonPath": {
                "expression": "$.team",
                "equalTo": "payments"
            }
        }))
        .expect("pattern");
        assert_eq!(store.find_by_metadata(&pattern).len(), 1);
    }
}
