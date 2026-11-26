// SPDX-License-Identifier: Apache-2.0

use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct};

/// Timing measurements for a serve event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    added_delay: Option<u64>,
    process_time: Option<u64>,
    response_send_time: Option<u64>,
}

impl Timing {
    /// Creates an empty timing record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a timing record with explicit values.
    pub fn from_parts(
        added_delay: Option<u64>,
        process_time: Option<u64>,
        response_send_time: Option<u64>,
    ) -> Self {
        Self {
            added_delay,
            process_time,
            response_send_time,
        }
    }

    /// Returns the configured delay in milliseconds.
    pub fn added_delay(&self) -> Option<u64> {
        self.added_delay
    }

    /// Returns the time spent handling the stub request.
    pub fn process_time(&self) -> Option<u64> {
        self.process_time
    }

    /// Returns the time spent sending the response.
    pub fn response_send_time(&self) -> Option<u64> {
        self.response_send_time
    }

    /// Returns processing plus send time.
    pub fn serve_time(&self) -> Option<u64> {
        match (self.process_time, self.response_send_time) {
            (Some(process), Some(send)) => process.checked_add(send),
            _ => None,
        }
    }

    /// Returns total time including the added delay.
    pub fn total_time(&self) -> Option<u64> {
        match (self.serve_time(), self.added_delay) {
            (Some(serve), Some(delay)) => serve.checked_add(delay),
            _ => None,
        }
    }

    /// Sets the added delay.
    pub fn set_added_delay(&mut self, millis: u64) {
        self.added_delay = Some(millis);
    }

    /// Sets the processing time.
    pub fn set_process_time(&mut self, millis: u64) {
        self.process_time = Some(millis);
    }

    /// Sets the response send time.
    pub fn set_response_send_time(&mut self, millis: u64) {
        self.response_send_time = Some(millis);
    }
}

impl Serialize for Timing {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("Timing", 5)?;
        if let Some(value) = self.added_delay {
            state.serialize_field("addedDelay", &value)?;
        }
        if let Some(value) = self.process_time {
            state.serialize_field("processTime", &value)?;
        }
        if let Some(value) = self.response_send_time {
            state.serialize_field("responseSendTime", &value)?;
        }
        if let Some(value) = self.serve_time() {
            state.serialize_field("serveTime", &value)?;
        }
        if let Some(value) = self.total_time() {
            state.serialize_field("totalTime", &value)?;
        }
        state.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimingWire {
    #[serde(default)]
    added_delay: Option<u64>,
    #[serde(default)]
    process_time: Option<u64>,
    #[serde(default)]
    response_send_time: Option<u64>,
    #[serde(default)]
    serve_time: Option<u64>,
    #[serde(default)]
    total_time: Option<u64>,
}

impl<'de> Deserialize<'de> for Timing {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = TimingWire::deserialize(deserializer)?;
        let _ = (wire.serve_time, wire.total_time);
        Ok(Self {
            added_delay: wire.added_delay,
            process_time: wire.process_time,
            response_send_time: wire.response_send_time,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Timing;

    #[test]
    fn timing_serialises_computed_values() {
        let timing = Timing::from_parts(Some(100), Some(10), Some(5));
        assert_eq!(
            serde_json::to_value(&timing).expect("serialisable"),
            json!({
                "addedDelay": 100,
                "processTime": 10,
                "responseSendTime": 5,
                "serveTime": 15,
                "totalTime": 115
            })
        );
    }

    #[test]
    fn timing_ignores_computed_values_on_input() {
        let timing: Timing = serde_json::from_value(json!({
            "addedDelay": 100,
            "processTime": 10,
            "responseSendTime": 5,
            "serveTime": 999,
            "totalTime": 999
        }))
        .expect("valid timing");

        assert_eq!(timing.serve_time(), Some(15));
        assert_eq!(timing.total_time(), Some(115));
    }
}
