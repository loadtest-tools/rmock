// SPDX-License-Identifier: Apache-2.0

use std::{sync::Arc, time::Instant};

use rm_admin::AdminRouter;
use rm_engine::{
    Journal, JournalOptions, ResponseRenderOptions, ResponseRenderer, Scenarios, StubEngine,
};
use rm_store::StubMappingService;
use serde_json::Value;

fn router() -> AdminRouter {
    let service = Arc::new(StubMappingService::in_memory());
    let journal = Arc::new(Journal::new(JournalOptions::default()));
    let scenarios = Arc::new(Scenarios::new());
    let renderer = Arc::new(ResponseRenderer::new(ResponseRenderOptions::default()));
    let engine = Arc::new(StubEngine::new(service, journal, scenarios, renderer));
    AdminRouter::with_crate_version(Instant::now(), engine)
}

fn endpoint_lines(spec: &Value) -> String {
    let mut lines = Vec::new();
    let paths = spec["paths"].as_object().expect("paths");
    for (path, operations) in paths {
        for method in operations.as_object().expect("operations").keys() {
            lines.push(format!("{} {}", method.to_ascii_uppercase(), path));
        }
    }
    lines.sort();
    lines.join("\n")
}

#[test]
fn openapi_route_matrix_matches_snapshot() {
    let spec = router().openapi();
    assert_eq!(spec["openapi"], "3.0.0");
    insta::assert_snapshot!(endpoint_lines(&spec));
}
