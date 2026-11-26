// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Metadata, stubbing::DelayDistribution};

/// Global response settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSettings {
    /// Global fixed delay in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_delay: Option<u32>,
    /// Global delay distribution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_distribution: Option<DelayDistribution>,
    /// Extension settings.
    #[serde(default, skip_serializing_if = "Metadata::is_empty")]
    pub extended: Metadata,
    /// Browser proxy pass-through setting.
    #[serde(default = "default_proxy_pass_through")]
    pub proxy_pass_through: bool,
}

impl GlobalSettings {
    /// Parses global settings from JSON.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())
    }

    /// Parses the two accepted payloads used by the Java admin API: either a
    /// bare `GlobalSettings` object or an object wrapped in `settings`.
    pub fn from_admin_json(value: &Value) -> Result<Self, String> {
        let candidate = value.get("settings").unwrap_or(value);
        Self::from_json(candidate)
    }

    /// Serialises global settings to JSON.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Validates delay distribution bounds.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(distribution) = &self.delay_distribution {
            distribution.validate()?;
        }
        Ok(())
    }
}

impl DelayDistribution {
    /// Validates distribution bounds the way the Java implementation does.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Uniform { lower, upper } => {
                if lower > upper {
                    return Err(format!(
                        "uniform distribution lower bound {lower} must not exceed upper bound {upper}"
                    ));
                }
            }
            Self::LogNormal {
                median, max_value, ..
            } => {
                if let Some(max_value) = max_value
                    && max_value < &f64::from(*median)
                {
                    return Err(format!(
                        "lognormal maxValue ({max_value}) has to be greater than or equal to the median ({median})"
                    ));
                }
            }
            Self::Fixed { .. } => {}
        }
        Ok(())
    }
}

/// Thread-safe store for the current global settings.
///
/// All responses read from the same store, so settings changes apply to
/// subsequent requests without recreating the response renderer.
#[derive(Clone, Debug)]
pub struct GlobalSettingsStore {
    settings: Arc<RwLock<GlobalSettings>>,
}

impl GlobalSettingsStore {
    /// Creates a store seeded with the supplied settings.
    pub fn new(defaults: GlobalSettings) -> Self {
        Self {
            settings: Arc::new(RwLock::new(defaults)),
        }
    }

    /// Creates a store seeded with default settings.
    pub fn with_defaults() -> Self {
        Self::new(GlobalSettings::default())
    }

    /// Returns a snapshot of the current settings.
    pub fn get(&self) -> GlobalSettings {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replaces the settings and returns the previous value.
    pub fn replace(&self, settings: GlobalSettings) -> GlobalSettings {
        let mut guard = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *guard, settings)
    }

    /// Merges `extended` values into the current settings.
    pub fn patch_extended(&self, extended: Metadata) -> GlobalSettings {
        let mut guard = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (key, value) in extended {
            guard.extended.insert(key, value);
        }
        guard.clone()
    }

    /// Resets the settings to defaults and returns the new value.
    pub fn reset(&self) -> GlobalSettings {
        let defaults = GlobalSettings::default();
        self.replace(defaults.clone());
        defaults
    }
}

impl Default for GlobalSettingsStore {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            fixed_delay: None,
            delay_distribution: None,
            extended: Metadata::new(),
            proxy_pass_through: true,
        }
    }
}

fn default_proxy_pass_through() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::GlobalSettings;
    use crate::Metadata;

    #[test]
    fn settings_roundtrip() {
        let settings = GlobalSettings::from_json(&json!({
            "fixedDelay": 50,
            "delayDistribution": { "type": "fixed", "milliseconds": 100 },
            "extended": { "a": 1 },
            "proxyPassThrough": false
        }))
        .expect("settings");

        assert_eq!(settings.fixed_delay, Some(50));
        assert!(!settings.proxy_pass_through);
    }

    #[test]
    fn default_settings_pass_through() {
        assert!(GlobalSettings::default().proxy_pass_through);
    }

    #[test]
    fn admin_payload_accepts_bare_and_wrapped_settings() {
        let bare = GlobalSettings::from_admin_json(&json!({ "fixedDelay": 10 })).expect("bare");
        assert_eq!(bare.fixed_delay, Some(10));

        let wrapped = GlobalSettings::from_admin_json(&json!({ "settings": { "fixedDelay": 20 } }))
            .expect("wrapped");
        assert_eq!(wrapped.fixed_delay, Some(20));
    }

    #[test]
    fn distribution_validation_matches_java_bounds() {
        let uniform = GlobalSettings::from_json(&json!({
            "delayDistribution": { "type": "uniform", "lower": 50, "upper": 10 }
        }))
        .expect("settings");
        assert!(uniform.validate().is_err());

        let lognormal = GlobalSettings::from_json(&json!({
            "delayDistribution": {
                "type": "lognormal",
                "median": 100,
                "sigma": 0.1,
                "maxValue": 50
            }
        }))
        .expect("settings");
        assert!(lognormal.validate().is_err());

        let valid = GlobalSettings::from_json(&json!({
            "delayDistribution": { "type": "uniform", "lower": 10, "upper": 50 }
        }))
        .expect("settings");
        assert!(valid.validate().is_ok());
    }

    #[test]
    fn store_replaces_patches_and_resets() {
        let store = super::GlobalSettingsStore::with_defaults();
        store.replace(GlobalSettings {
            fixed_delay: Some(30),
            ..GlobalSettings::default()
        });
        assert_eq!(store.get().fixed_delay, Some(30));

        let mut extended = Metadata::new();
        extended.insert("a", json!(1));
        store.patch_extended(extended);
        let mut more = Metadata::new();
        more.insert("b", json!(2));
        store.patch_extended(more);
        let settings = store.get();
        assert_eq!(settings.extended.get("a"), Some(&json!(1)));
        assert_eq!(settings.extended.get("b"), Some(&json!(2)));

        let reset = store.reset();
        assert_eq!(reset, GlobalSettings::default());
        assert_eq!(store.get(), GlobalSettings::default());
    }
}
