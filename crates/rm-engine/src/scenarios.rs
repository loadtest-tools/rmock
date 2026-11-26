// SPDX-License-Identifier: Apache-2.0

use std::{
    collections::{BTreeSet, HashMap},
    sync::RwLock,
};

use rm_store::StubMapping;

/// Initial scenario state.
pub const STARTED: &str = "Started";

/// Scenario state manager.
#[derive(Debug, Default)]
pub struct Scenarios {
    states: RwLock<HashMap<String, String>>,
}

impl Scenarios {
    /// Creates an empty scenario manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a point-in-time snapshot of all scenario states.
    pub fn snapshot(&self) -> HashMap<String, String> {
        self.states
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns the current state of a scenario.
    pub fn state(&self, name: &str) -> String {
        self.states
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
            .unwrap_or_else(|| STARTED.to_owned())
    }

    /// Sets a scenario state without validating possible states.
    pub fn set_state(&self, name: &str, state: &str) {
        self.states
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned(), state.to_owned());
    }

    /// Resets one scenario to `Started`.
    pub fn reset(&self, name: &str) {
        self.states
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
    }

    /// Resets all scenarios.
    pub fn reset_all(&self) {
        self.states
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Applies a stub's new scenario state, if present.
    pub fn transition(&self, mapping: &StubMapping) {
        if let (Some(name), Some(new_state)) = (
            mapping.scenario_name.as_deref(),
            mapping.new_scenario_state.as_deref(),
        ) {
            let previous = self.state(name);
            self.set_state(name, new_state);
            tracing::debug!(
                scenario = name,
                from = %previous,
                to = new_state,
                "scenario state transition"
            );
        }
    }

    /// Returns true when a mapping may match in the supplied snapshot.
    pub fn allowed(&self, mapping: &StubMapping, snapshot: &HashMap<String, String>) -> bool {
        let Some(name) = mapping.scenario_name.as_deref() else {
            return true;
        };
        let Some(required) = mapping.required_scenario_state.as_deref() else {
            return true;
        };

        snapshot.get(name).map(String::as_str).unwrap_or(STARTED) == required
    }

    /// Returns the current state for a mapping, if it belongs to a scenario.
    pub fn state_for_mapping(&self, mapping: &StubMapping) -> Option<String> {
        mapping
            .scenario_name
            .as_deref()
            .map(|name| self.state(name))
    }

    /// Returns all states referenced by mappings with the given scenario name.
    pub fn possible_states(stubs: &[StubMapping], name: &str) -> BTreeSet<String> {
        let mut states = BTreeSet::new();
        for stub in stubs
            .iter()
            .filter(|stub| stub.scenario_name.as_deref() == Some(name))
        {
            if let Some(state) = &stub.required_scenario_state {
                states.insert(state.clone());
            }
            if let Some(state) = &stub.new_scenario_state {
                states.insert(state.clone());
            }
        }
        states
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{STARTED, Scenarios};
    use rm_store::StubMapping;

    fn mapping(required: Option<&str>, new_state: Option<&str>) -> StubMapping {
        let mut value = json!({
            "scenarioName": "checkout",
            "request": { "urlPath": "/checkout" },
            "response": { "status": 200 }
        });
        if let Some(required) = required {
            value["requiredScenarioState"] = json!(required);
        }
        if let Some(new_state) = new_state {
            value["newScenarioState"] = json!(new_state);
        }
        StubMapping::from_json(&value).expect("mapping")
    }

    #[test]
    fn transitions_and_snapshots() {
        let scenarios = Scenarios::new();
        let mapping = mapping(None, Some("Second"));
        assert_eq!(scenarios.state("checkout"), STARTED);
        scenarios.transition(&mapping);
        assert_eq!(scenarios.state("checkout"), "Second");
        assert_eq!(
            scenarios.snapshot().get("checkout").map(String::as_str),
            Some("Second")
        );
    }

    #[test]
    fn required_state_gates_matching() {
        let scenarios = Scenarios::new();
        let mapping = mapping(Some("Second"), None);
        let snapshot = scenarios.snapshot();
        assert!(!scenarios.allowed(&mapping, &snapshot));
        scenarios.set_state("checkout", "Second");
        assert!(scenarios.allowed(&mapping, &scenarios.snapshot()));
    }

    #[test]
    fn possible_states_are_collected() {
        let stubs = vec![
            mapping(Some(STARTED), Some("Second")),
            mapping(Some("Second"), None),
        ];
        let states = Scenarios::possible_states(&stubs, "checkout");
        assert!(states.contains(STARTED));
        assert!(states.contains("Second"));
    }
}
