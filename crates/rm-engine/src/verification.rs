// SPDX-License-Identifier: Apache-2.0

use rm_core::Request;
use rm_matching::{MatchResult, RequestPattern, StringValuePattern};
use rm_store::StubMapping;
use serde_json::{Value, json};

use crate::{
    journal::{Journal, ServeEvent, logged_request_json},
    scenarios::Scenarios,
};

/// Request count result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerificationResult {
    /// Match count, or `-1` when the journal is disabled.
    pub count: i64,
    /// Whether the journal is disabled.
    pub request_journal_disabled: bool,
}

impl VerificationResult {
    /// Serialises the result.
    pub fn to_json(self) -> Value {
        json!({
            "count": self.count,
            "requestJournalDisabled": self.request_journal_disabled
        })
    }
}

/// A near miss candidate.
#[derive(Clone, Debug)]
pub struct NearMiss {
    /// Request that was compared.
    pub request: Request,
    /// Stub mapping when comparing a request to stubs.
    pub mapping: Option<StubMapping>,
    /// Request pattern when comparing a pattern to journal entries.
    pub request_pattern: Option<RequestPattern>,
    /// Match result.
    pub match_result: MatchResult,
    /// Scenario state observed while comparing.
    pub scenario_state: Option<String>,
}

impl NearMiss {
    /// Serialises the near miss.
    pub fn to_json(&self) -> Value {
        let mut object = serde_json::Map::new();
        object.insert("request".to_owned(), logged_request_json(&self.request));
        if let Some(mapping) = &self.mapping {
            object.insert("stubMapping".to_owned(), mapping.to_json());
        }
        if let Some(pattern) = &self.request_pattern {
            object.insert("requestPattern".to_owned(), pattern.to_json());
        }
        object.insert(
            "matchResult".to_owned(),
            json!({
                "distance": self.match_result.distance,
                "subEvents": [],
                "diffDescriptions": self.match_result.diffs.iter().map(|diff| json!({
                    "expected": diff.expected,
                    "actual": diff.actual,
                    "errorMessage": diff.detail
                })).collect::<Vec<_>>()
            }),
        );
        object.insert(
            "scenarioState".to_owned(),
            self.scenario_state
                .as_ref()
                .map(|state| Value::String(state.clone()))
                .unwrap_or(Value::Null),
        );
        Value::Object(object)
    }
}

/// Counts journal requests matching a pattern.
pub fn count_matching(journal: &Journal, pattern: &RequestPattern) -> VerificationResult {
    if journal.is_disabled() {
        return VerificationResult {
            count: -1,
            request_journal_disabled: true,
        };
    }

    let count = journal
        .all()
        .iter()
        .filter(|event| pattern.match_request(&event.request).is_exact())
        .count() as i64;
    VerificationResult {
        count,
        request_journal_disabled: false,
    }
}

/// Finds journal requests matching a pattern.
pub fn find_matching(journal: &Journal, pattern: &RequestPattern) -> Vec<Request> {
    if journal.is_disabled() {
        return Vec::new();
    }
    journal
        .all()
        .into_iter()
        .filter(|event| pattern.match_request(&event.request).is_exact())
        .map(|event| event.request)
        .collect()
}

/// Finds unmatched journal requests.
pub fn find_unmatched(journal: &Journal) -> Vec<Request> {
    if journal.is_disabled() {
        return Vec::new();
    }
    journal
        .all()
        .into_iter()
        .filter(|event| !event.was_matched)
        .map(|event| event.request)
        .collect()
}

/// Removes journal requests matching a pattern.
pub fn remove_matching(journal: &Journal, pattern: &RequestPattern) -> Vec<ServeEvent> {
    let matching: Vec<ServeEvent> = journal
        .all()
        .into_iter()
        .filter(|event| pattern.match_request(&event.request).is_exact())
        .collect();
    for event in &matching {
        journal.remove(event.id);
    }
    matching
}

/// Removes journal requests whose matched stub metadata matches a pattern.
pub fn remove_by_metadata(journal: &Journal, pattern: &StringValuePattern) -> Vec<ServeEvent> {
    let mut removed = Vec::new();
    for event in journal.all() {
        let Some(mapping) = &event.stub_mapping else {
            continue;
        };
        let metadata = mapping.metadata.as_value().to_string();
        if pattern.match_value(Some(&metadata)).is_exact()
            && let Some(event) = journal.remove(event.id)
        {
            removed.push(event);
        }
    }
    removed
}

/// Finds the three closest stubs for a request.
pub fn near_misses_for_request(
    stubs: &[StubMapping],
    request: &Request,
    scenarios: &Scenarios,
) -> Vec<NearMiss> {
    let mut candidates: Vec<NearMiss> = stubs
        .iter()
        .map(|mapping| {
            let outcome = mapping.request.match_request(request);
            NearMiss {
                request: request.clone(),
                mapping: Some(mapping.clone()),
                request_pattern: None,
                match_result: outcome.result,
                scenario_state: scenarios.state_for_mapping(mapping),
            }
        })
        .collect();
    candidates.sort_by(|left, right| {
        left.match_result
            .distance
            .total_cmp(&right.match_result.distance)
    });
    candidates.truncate(3);
    candidates
}

/// Finds the three journal requests closest to a request pattern.
pub fn near_misses_for_pattern(journal: &Journal, pattern: &RequestPattern) -> Vec<NearMiss> {
    let mut candidates: Vec<NearMiss> = journal
        .all()
        .into_iter()
        .map(|event| {
            let outcome = pattern.match_request(&event.request);
            NearMiss {
                request: event.request,
                mapping: None,
                request_pattern: Some(pattern.clone()),
                match_result: outcome.result,
                scenario_state: None,
            }
        })
        .collect();
    candidates.sort_by(|left, right| {
        left.match_result
            .distance
            .total_cmp(&right.match_result.distance)
    });
    candidates.truncate(3);
    candidates
}

/// Finds top near misses for all unmatched requests.
pub fn near_misses_for_unmatched(
    stubs: &[StubMapping],
    journal: &Journal,
    scenarios: &Scenarios,
) -> Vec<NearMiss> {
    let mut candidates = Vec::new();
    for event in journal.all().into_iter().filter(|event| !event.was_matched) {
        candidates.extend(near_misses_for_request(stubs, &event.request, scenarios));
    }
    candidates.sort_by(|left, right| {
        left.match_result
            .distance
            .total_cmp(&right.match_result.distance)
    });
    candidates.truncate(3);
    candidates
}

/// Finds matching serve events without pagination.
pub fn find_serve_events(journal: &Journal, pattern: &RequestPattern) -> Vec<ServeEvent> {
    journal
        .all()
        .into_iter()
        .filter(|event| pattern.match_request(&event.request).is_exact())
        .collect()
}
