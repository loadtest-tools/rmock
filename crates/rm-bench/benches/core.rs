// SPDX-License-Identifier: Apache-2.0

use std::{collections::BTreeMap, hint::black_box};

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rm_core::{Entity, Metadata, NetworkAddressRules, Request, http::RequestMethod};
use rm_engine::{Journal, JournalOptions, ServeEvent};
use rm_matching::{RequestPattern, StringValuePattern, evaluate_xpath};
use rm_store::{StubMapping, StubMappingService};
use rm_template::{TemplateEngine, TemplateModel, TemplateOptions};
use serde_json::json;
use uuid::Uuid;

fn stub_value(index: usize) -> serde_json::Value {
    json!({
        "id": Uuid::new_v4(),
        "request": {
            "method": "GET",
            "urlPath": format!("/api/items/{index}")
        },
        "response": { "status": 200, "body": "ok" }
    })
}

fn service_with_stubs(count: usize) -> StubMappingService {
    let service = StubMappingService::in_memory();
    for index in 0..count {
        service
            .add(StubMapping::from_json(&stub_value(index)).expect("stub"))
            .expect("add");
    }
    service
}

fn request(path: &str) -> Request {
    Request::new(
        RequestMethod::get(),
        rm_core::url::PathAndQuery::parse(path).expect("path"),
    )
}

fn bench_path_method_matching(c: &mut Criterion) {
    let mut group = c.benchmark_group("matching/path-method");
    let pattern = RequestPattern::from_json(&json!({
        "method": "GET",
        "urlPath": "/api/items/5000"
    }))
    .expect("pattern");
    let request = request("/api/items/5000");
    group.bench_function("exact", |bencher| {
        bencher.iter(|| black_box(pattern.match_request(black_box(&request))));
    });
    group.finish();
}

fn bench_store_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("store/lookup");
    for count in [10usize, 100, 1000, 10_000] {
        let service = service_with_stubs(count);
        let request = request(&format!("/api/items/{}", count / 2));
        group.bench_with_input(BenchmarkId::from_parameter(count), &count, |bencher, _| {
            bencher.iter(|| black_box(service.select_best(black_box(&request))));
        });
    }
    group.finish();
}

fn bench_json_path(c: &mut Criterion) {
    let body = serde_json::to_string(&json!({
        "items": (0..20).map(|index| json!({
            "id": index,
            "name": format!("item-{index}"),
            "price": index * 3,
            "tags": ["a", "b", "c"]
        })).collect::<Vec<_>>()
    }))
    .expect("body");

    let mut group = c.benchmark_group("matching/jsonpath");
    for (name, expression) in [
        ("simple", "$.items[0].name"),
        ("advanced", "$.items[?(@.price > 10)].name"),
    ] {
        let pattern = StringValuePattern::from_json(&json!({ "matchesJsonPath": expression }))
            .expect("jsonpath");
        group.bench_function(name, |bencher| {
            bencher.iter(|| black_box(pattern.match_value(black_box(Some(&body)))));
        });
    }
    group.finish();
}

fn bench_xpath(c: &mut Criterion) {
    let xml = r#"<catalog><book id="1"><title>Rust</title><price>30</price></book><book id="2"><title>Rmock</title><price>20</price></book></catalog>"#;
    let namespaces = BTreeMap::new();
    c.bench_function("matching/xpath", |bencher| {
        bencher.iter(|| {
            black_box(evaluate_xpath(
                black_box(xml),
                black_box("/catalog/book[price > 10]/title"),
                black_box(&namespaces),
            ))
        });
    });
}

fn bench_templating(c: &mut Criterion) {
    let engine = TemplateEngine::new(TemplateOptions::default()).expect("engine");
    let request = request("/api/items/7?x=1");
    let request = request.with_body(Entity::text(r#"{"name":"bench"}"#));
    let model = TemplateModel::for_request(&request, &Metadata::new());
    let simple = "{{request.method}} {{request.path}}";
    let advanced = "{{request.method}} {{jsonPath request.body '$.name'}} {{randomValue length=8}}";
    let mut group = c.benchmark_group("templating");
    group.bench_function("simple", |bencher| {
        bencher.iter(|| black_box(engine.render_uncached(black_box(simple), black_box(&model))));
    });
    group.bench_function("jsonpath", |bencher| {
        bencher.iter(|| black_box(engine.render_uncached(black_box(advanced), black_box(&model))));
    });
    group.finish();
}

fn bench_json_serialization(c: &mut Criterion) {
    let mapping = StubMapping::from_json(&stub_value(1)).expect("mapping");
    let value = mapping.to_json();
    let encoded = serde_json::to_vec(&value).expect("encode");
    let mut group = c.benchmark_group("json");
    group.bench_function("serialize", |bencher| {
        bencher.iter(|| black_box(serde_json::to_vec(black_box(&value)).expect("encode")));
    });
    group.bench_function("deserialize", |bencher| {
        bencher.iter(|| {
            black_box(serde_json::from_slice::<serde_json::Value>(black_box(
                &encoded,
            )))
        });
    });
    group.finish();
}

fn bench_journal(c: &mut Criterion) {
    let mut group = c.benchmark_group("journal");
    for (name, disabled) in [("enabled", false), ("disabled", true)] {
        let journal = Journal::new(JournalOptions {
            disabled,
            max_entries: Some(1000),
            response_body_size_limit: None,
        });
        let request = request("/api/items/1");
        let response = rm_core::Response::new(200);
        let timing = rm_core::Timing::default();
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                let event =
                    ServeEvent::unmatched(request.clone(), response.clone(), timing.clone());
                journal.add(black_box(event));
                journal.clear();
            });
        });
    }
    group.finish();
}

fn bench_proxy_rules(c: &mut Criterion) {
    let rules = NetworkAddressRules::from_expressions(
        ["10.0.0.0/8", "*.example.test"],
        ["metadata.google.internal"],
    )
    .expect("rules");
    let mut group = c.benchmark_group("proxy");
    group.bench_function("allow-rule", |bencher| {
        bencher.iter(|| black_box(rules.is_allowed(black_box("api.example.test"))));
    });
    group.bench_function("ip-rule", |bencher| {
        bencher.iter(|| black_box(rules.is_allowed(black_box("10.1.2.3"))));
    });
    group.finish();
}

criterion_group!(
    benches,
    bench_path_method_matching,
    bench_store_lookup,
    bench_json_path,
    bench_xpath,
    bench_templating,
    bench_json_serialization,
    bench_journal,
    bench_proxy_rules
);
criterion_main!(benches);
