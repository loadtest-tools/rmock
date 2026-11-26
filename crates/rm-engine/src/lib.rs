// SPDX-License-Identifier: Apache-2.0

//! Stubbing, response, journal, proxy and recording engine.

pub mod extensions;
pub mod filters;
pub mod journal;
pub mod proxy;
pub mod recording;
pub mod response;
pub mod scenarios;
pub mod serving;
pub mod verification;

pub use extensions::{
    ExtensionMatcherRegistry, ExtensionRecorderServeEventTransformer,
    ExtensionStubMappingTransformer, JournalServeEventSink, from_api_event, to_api_event,
};
pub use filters::{StubRequestFilter, StubRequestFilterAction};
pub use journal::{
    Journal, JournalOptions, ServeEvent, SubEvent, logged_request_json, logged_response_json,
    request_from_json,
};
pub use proxy::{ProxyRenderOptions, ProxyResponseRenderer};
pub use recording::{
    CaptureHeadersSpec, ProxiedServeEventFilters, RecordError, RecordSpec, Recorder,
    RecorderServeEventTransformer, RecordingError, RecordingStatus,
    RecordingStubMappingTransformer, RecordingTransformers, RequestBodyPatternFactory,
    ResponseDefinitionBodyMatcher, SnapshotOutputFormat, SnapshotRecordResult,
};
pub use response::{ResponseRenderOptions, ResponseRenderer, StubDebugInfo};
pub use scenarios::{STARTED, Scenarios};
pub use serving::StubEngine;
pub use verification::{
    NearMiss, VerificationResult, count_matching, find_matching, find_serve_events, find_unmatched,
    near_misses_for_pattern, near_misses_for_request, near_misses_for_unmatched,
    remove_by_metadata, remove_matching,
};

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-engine";
