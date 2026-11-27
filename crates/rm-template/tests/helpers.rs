// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use rm_core::{
    Entity, Headers, Metadata, MultipartPart, Request, RequestMethod,
    ports::{FixedClock, SeededRng},
    url::PathAndQuery,
};
use rm_template::{
    ResponseTemplateTransformer, TemplateEngine, TemplateModel, TemplateOptions, TemplatingMode,
    options::ResponseTemplateOptions,
};
use serde_json::json;

fn engine() -> TemplateEngine {
    TemplateEngine::new(TemplateOptions {
        clock: Arc::new(FixedClock::from_millis(1_620_000_000_000)),
        rng: Arc::new(SeededRng::new(42)),
        ..TemplateOptions::default()
    })
    .expect("engine")
}

fn model(path: &str) -> TemplateModel {
    let request = Request::new(
        RequestMethod::get(),
        PathAndQuery::parse(path).expect("path"),
    );
    TemplateModel::for_request(&request, &Metadata::new())
}

fn render(template: &str) -> String {
    engine()
        .render_uncached(
            template,
            &model("/the/entire/path?multi=one&multi=two&single=1234"),
        )
        .expect("render")
}

#[test]
fn renders_request_model_and_list_or_single() {
    let mut request = Request::new(
        RequestMethod::get(),
        PathAndQuery::parse("/the/entire/path?multi=one&multi=two&single=1234").expect("path"),
    );
    request.headers.append("Case-KEY-123", "foundit");
    request.headers.append("X-Thing", "1");
    request.headers.append("awkward", "header");
    request.cookies.append("session", "session-1234");
    request.cookies.append("multi", "cookie1");
    request.cookies.append("multi", "cookie2");
    request.body = Entity::text("the body");
    let model = TemplateModel::for_request(&request, &Metadata::new());
    let engine = engine();
    let rendered = engine
        .render_uncached(
            "{{request.path}}|{{request.path.[1]}}|{{request.query.single}}|\
             {{request.query.multi.[1]}}|{{request.query.multi.first}}|\
             {{request.query.multi.last}}|{{request.query.multi.[-2]}}|\
             {{request.headers.Case-KEY-123}}|{{request.headers.[awkward]}}|\
             {{request.headers.X-Thing.[0]}}|{{request.cookies.session}}|\
             {{request.cookies.multi.[1]}}|{{request.body}}|{{request.method}}|\
             {{request.scheme}}|{{request.host}}|{{request.port}}|{{request.baseUrl}}",
            &model,
        )
        .expect("render");
    assert_eq!(
        rendered,
        "/the/entire/path|entire|1234|two|one|two|one|foundit|header|1|\
         session-1234|cookie2|the body|GET|http|localhost|80|http://localhost"
    );
}

#[test]
fn escaping_is_html_by_default_and_triple_braces_are_raw() {
    let request = Request::new(
        RequestMethod::get(),
        PathAndQuery::parse("/?value=%3Cb%3E%26%3C/b%3E").expect("path"),
    );

    let model = TemplateModel::for_request(&request, &Metadata::new());
    let engine = engine();
    assert_eq!(
        engine
            .render_uncached("{{request.query.value}}", &model)
            .expect("render"),
        "&lt;b&gt;&amp;&lt;/b&gt;"
    );
    assert_eq!(
        engine
            .render_uncached("{{{request.query.value}}}", &model)
            .expect("render"),
        "<b>&</b>"
    );
}

#[test]
fn multipart_and_binary_body_fields_are_available() {
    let mut request = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/upload").expect("path"),
    );
    request
        .headers
        .insert("Content-Type", "multipart/form-data; boundary=x");
    request.multiparts = vec![
        MultipartPart::new(
            Some("field".to_owned()),
            None,
            Headers::from_pairs([("X-Part", "one")]),
            Entity::text("value"),
        ),
        MultipartPart::new(None, None, Headers::new(), Entity::text("ignored")),
    ];
    let model = TemplateModel::for_request(&request, &Metadata::new());
    let engine = engine();
    let rendered = engine
        .render_uncached(
            "{{request.isMultipart}}|{{request.parts.field.body}}|\
             {{request.parts.field.headers.x-part}}",
            &model,
        )
        .expect("render");
    assert_eq!(rendered, "true|value|one");
}

#[test]
fn xml_and_json_helpers() {
    assert_eq!(render("{{xPath request.body '/things/thing[1]/@id'}}"), "");
    let mut request = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/").expect("path"),
    );
    request.body =
        Entity::text("<things><thing id=\"1\">one</thing><thing id=\"2\">two</thing></things>");
    let model = TemplateModel::for_request(&request, &Metadata::new());
    let engine = engine();
    assert_eq!(
        engine
            .render_uncached("{{xPath request.body '/things/thing[1]/@id'}}", &model)
            .expect("xpath"),
        "1"
    );
    assert_eq!(
        engine
            .render_uncached("{{size (xPath request.body '/things/thing')}}", &model)
            .expect("xpath size"),
        "2"
    );

    let mut request = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/").expect("path"),
    );
    request.body = Entity::text(r#"{"name":"Rmock","nested":{"x":1},"list":[1,2,3]}"#);
    let model = TemplateModel::for_request(&request, &Metadata::new());
    assert_eq!(
        engine
            .render_uncached("{{jsonPath request.body '$.name'}}", &model)
            .expect("json"),
        "Rmock"
    );
    assert_eq!(
        engine
            .render_uncached("{{jsonPath request.body '$.nested.x'}}", &model)
            .expect("json nested"),
        "1"
    );
    assert_eq!(
        engine
            .render_uncached("{{size (jsonPath request.body '$.list')}}", &model)
            .expect("json list"),
        "3"
    );
}

#[test]
fn string_helpers() {
    assert_eq!(render("{{trim '  hello  '}}"), "hello");
    assert_eq!(render("{{{base64 'hello'}}}"), "aGVsbG8=");
    assert_eq!(render("{{{base64 'aGVsbG8=' decode=true}}}"), "hello");
    assert_eq!(render("{{urlEncode 'a b&c'}}"), "a+b%26c");
    assert_eq!(render("{{{urlEncode 'a+b%26c' decode=true}}}"), "a b&c");
    assert_eq!(render("{{size 'hello'}}"), "5");
    assert_eq!(render("{{upper 'hello'}}"), "HELLO");
    assert_eq!(render("{{lowercase 'HELLO'}}"), "hello");
    assert_eq!(render("{{replace 'abcabc' 'a' 'x'}}"), "xbcxbc");
    assert_eq!(render("{{substring 'abcdef' 1 3}}"), "bc");
    assert_eq!(render("{{concat 'a' 'b' 1}}"), "ab1");
    assert_eq!(render("{{size (split 'a,b,c' ',')}}"), "3");
    assert_eq!(render("{{stripTags '<b>hello</b>'}}"), "hello");
    assert_eq!(render("{{slugify 'Hello World!'}}"), "hello-world");
    assert_eq!(render("{{capitalize 'hello world'}}"), "Hello World");
    assert_eq!(render("{{yesno true}}"), "yes");
}

#[test]
fn array_and_collection_helpers() {
    assert_eq!(render("{{size (array 1 2 3)}}"), "3");
    assert_eq!(render("{{arrayJoin ',' (array 'a' 'b')}}"), "a,b");
    assert_eq!(
        render("{{arrayJoin ',' (arrayAdd (array 'a') 'b')}}"),
        "a,b"
    );
    assert_eq!(
        render("{{arrayJoin ',' (arrayRemove (array 'a' 'b') position=0)}}"),
        "b"
    );
    assert_eq!(render("{{arrayJoin '-' (range 1 3)}}"), "1-2-3");
    assert_eq!(render("{{size (range 555 557)}}"), "3");
    assert_eq!(
        render("{{#arrayJoin ',' (array 'a' 'b') as |item|}}{{item}}{{/arrayJoin}}"),
        "a,b"
    );
    assert!(render("{{pickRandom (array 'a' 'b' 'c')}}").len() == 1);
    let rendered = render("{{size (pickRandom (array 'a' 'b' 'c') count=2)}}");
    assert_eq!(rendered, "2");
}

#[test]
fn json_manipulation_helpers() {
    assert_eq!(render("{{{toJson (parseJson '{\"a\":1}')}}}"), "{\"a\":1}");
    assert_eq!(
        render("{{jsonPath (jsonMerge '{\"a\":1}' '{\"b\":2}') '$.b'}}"),
        "2"
    );
    assert_eq!(
        render("{{{jsonRemove '{\"a\":1,\"b\":2}' '$.a'}}}"),
        "{\"b\":2}"
    );
    assert_eq!(
        render("{{{jsonArrayAdd '{\"a\":[1]}' '2' jsonPath='$.a'}}}"),
        "{\"a\":[1,2]}"
    );
    assert_eq!(
        render("{{{jsonSort '{\"users\":[{\"n\":\"b\"},{\"n\":\"a\"}]}' '$.users[*].n'}}}"),
        "{\"users\":[{\"n\":\"a\"},{\"n\":\"b\"}]}"
    );
    assert_eq!(
        render("{{{formatJson '{\"a\":1}' format='compact'}}}"),
        "{\"a\":1}"
    );
    assert!(render("{{formatJson '{\"a\":1}'}}").contains('\n'));
    assert_eq!(
        render("{{{formatXml '<a><b>1</b></a>' format='compact'}}}"),
        "<a><b>1</b></a>"
    );
}

#[test]
fn matches_contains_math_and_conditionals() {
    assert_eq!(render("{{matches 'abc' '^a'}}"), "true");
    assert_eq!(render("{{contains 'abc' 'b'}}"), "true");
    assert_eq!(
        render("{{#matches 'abc' '^a'}}yes{{else}}no{{/matches}}"),
        "yes"
    );
    assert_eq!(render("{{math 3 '+' 4}}"), "7");
    assert_eq!(render("{{math 3 '*' 4}}"), "12");
    assert_eq!(render("{{eq 5 5}}"), "true");
    assert_eq!(render("{{neq 5 6}}"), "true");
    assert_eq!(render("{{#eq 5 5}}yes{{else}}no{{/eq}}"), "yes");
    assert_eq!(render("{{eq 5 5 yes='y' no='n'}}"), "y");
    assert_eq!(render("{{#and true true}}yes{{/and}}"), "yes");
    assert_eq!(render("{{#or false true}}yes{{/or}}"), "yes");
    assert_eq!(render("{{not false}}"), "true");
    assert_eq!(render("{{add 1 2}}"), "3");
    assert_eq!(render("{{multiply 2 3}}"), "6");
    assert_eq!(render("{{isEven 4}}"), "true");
}

#[test]
fn date_helpers() {
    assert_eq!(
        render("{{now format='yyyy-MM-dd' timezone='UTC'}}"),
        "2021-05-03"
    );
    assert_eq!(
        render(
            "{{date (parseDate '2018-05-05T10:11:12Z') offset='-1 days' format='yyyy-MM-dd' timezone='UTC'}}"
        ),
        "2018-05-04"
    );
    assert_eq!(
        render("{{truncateDate (parseDate '2020-03-27T11:22:33Z') 'last day of month'}}"),
        "2020-03-31T00:00:00Z"
    );
    assert_eq!(
        render(
            "{{date (parseDate '2023-10-10T00:00:00Z') timezone='Australia/Sydney' format='yyyy-MM-dd HH:mm XXX'}}"
        ),
        "2023-10-10 11:00 +11:00"
    );
    assert_eq!(
        render("{{parseDate '2021-10' format='yyyy-MM'}}"),
        "2021-10-01T00:00:00Z"
    );
    assert_eq!(
        render("{{date 0 format='epoch'}}"),
        "[ERROR: A date object must be passed to the date helper]"
    );
}

#[test]
fn random_helpers_are_seeded() {
    let first = render("{{randomValue type='ALPHANUMERIC' length=10}}");
    assert_eq!(first.len(), 10);
    let second = render("{{randomValue type='ALPHANUMERIC' length=10}}");
    assert_eq!(first, second);

    let value: i64 = render("{{randomInt lower=10 upper=20}}")
        .parse()
        .expect("int");
    assert!((10..20).contains(&value));
    let value: f64 = render("{{randomDecimal lower=1 upper=2}}")
        .parse()
        .expect("decimal");
    assert!((1.0..2.0).contains(&value));
    assert!(!render("{{hostname}}").is_empty());
    let uuid = render("{{randomValue type='UUID' length=36}}");
    assert_eq!(uuid.len(), 36);
    assert_eq!(uuid.chars().filter(|c| *c == '-').count(), 4);
}

#[test]
fn form_data_regex_and_val_helpers() {
    assert_eq!(
        render("{{{formData 'a=1&b=2&b=3' urlDecode=true}}}"),
        "{\"a\":\"1\",\"b\":[\"2\",\"3\"]}"
    );
    assert_eq!(render("{{regexExtract 'abc123' '([0-9]+)'}}"), "123");
    assert_eq!(render("{{val missing or='fallback'}}"), "fallback");
    assert_eq!(render("{{#assign 'name'}}Ram{{/assign}}{{name}}"), "Ram");
}

#[test]
fn system_value_respects_allowlist() {
    let path = std::env::var("PATH").expect("PATH");
    let engine = TemplateEngine::new(TemplateOptions {
        permitted_system_keys: vec!["path".to_owned()],
        ..TemplateOptions::default()
    })
    .expect("engine");
    let model = model("/");
    assert_eq!(
        engine
            .render_uncached("{{systemValue key='PATH'}}", &model)
            .expect("allowed"),
        path
    );

    let denied = TemplateEngine::new(TemplateOptions::default()).expect("engine");
    assert_eq!(
        denied
            .render_uncached("{{systemValue key='PATH'}}", &model)
            .expect("denied"),
        "[ERROR: Access to PATH is denied]"
    );
}

#[test]
fn unknown_helper_and_bad_template_produce_errors() {
    let engine = engine();
    let model = model("/");
    let error = engine
        .render_uncached("{{noSuchHelper 1}}", &model)
        .expect_err("unknown helper");
    eprintln!("unknown error = {error:?} / {error}");
    assert!(error.to_string().contains("noSuchHelper"));
    let error = engine
        .render_uncached("{{#if}}", &model)
        .expect_err("dialect");
    assert!(!error.to_string().is_empty());
}

#[test]
fn cache_hits_misses_eviction_and_zero() {
    let options = TemplateOptions {
        max_cache_entries: Some(2),
        clock: Arc::new(FixedClock::from_millis(0)),
        rng: Arc::new(SeededRng::new(1)),
        ..TemplateOptions::default()
    };
    let engine = TemplateEngine::new(options).expect("engine");
    let model = model("/");
    let key = |name: &str| rm_template::TemplateCacheKey::inline_body(name, name);
    assert_eq!(engine.cache_size(), 0);
    engine
        .render("{{request.path}}", &key("a"), &model)
        .expect("a");
    assert_eq!(engine.cache_size(), 1);
    engine
        .render("{{request.path}}", &key("a"), &model)
        .expect("a");
    assert_eq!(engine.cache_size(), 1);
    engine
        .render("{{request.path}}b", &key("b"), &model)
        .expect("b");
    engine
        .render("{{request.path}}c", &key("c"), &model)
        .expect("c");
    assert_eq!(engine.cache_size(), 2);
    engine.invalidate_cache();
    assert_eq!(engine.cache_size(), 0);

    let engine = TemplateEngine::new(TemplateOptions {
        max_cache_entries: Some(0),
        ..TemplateOptions::default()
    })
    .expect("engine");
    engine
        .render("{{request.path}}", &key("a"), &model)
        .expect("a");
    assert_eq!(engine.cache_size(), 0);
}

#[test]
fn template_limits_are_enforced() {
    let engine = TemplateEngine::new(TemplateOptions {
        limits: rm_template::TemplateLimits {
            max_template_size: 10,
            max_output_size: 3,
            ..rm_template::TemplateLimits::default()
        },
        ..TemplateOptions::default()
    })
    .expect("engine");
    let model = model("/");
    assert!(matches!(
        engine.render_uncached("12345678901", &model),
        Err(rm_template::TemplateError::TemplateTooLarge { .. })
    ));

    let engine = TemplateEngine::new(TemplateOptions {
        limits: rm_template::TemplateLimits {
            max_template_size: 128,
            max_output_size: 3,
            ..rm_template::TemplateLimits::default()
        },
        ..TemplateOptions::default()
    })
    .expect("engine");
    assert!(matches!(
        engine.render_uncached(
            "{{request.path}}{{request.path}}{{request.path}}{{request.path}}",
            &model,
        ),
        Err(rm_template::TemplateError::OutputTooLarge { .. })
    ));
}

#[test]
fn default_template_size_is_unlimited() {
    let engine = TemplateEngine::new(TemplateOptions::default()).expect("engine");
    let model = model("/");
    let source = "x".repeat(300 * 1024);
    let rendered = engine.render_uncached(&source, &model).expect("render");
    assert_eq!(rendered.len(), source.len());
}

#[test]
fn response_templating_modes_and_targets() {
    let dir = tempfile::tempdir().expect("temp");
    std::fs::write(dir.path().join("body.txt"), "file {{request.query.name}}").expect("write");
    let files_root = dir.keep();
    let transformer = |mode| {
        ResponseTemplateTransformer::new(ResponseTemplateOptions {
            mode,
            files_root: files_root.clone(),
            engine: TemplateOptions {
                clock: Arc::new(FixedClock::from_millis(0)),
                rng: Arc::new(SeededRng::new(1)),
                ..TemplateOptions::default()
            },
        })
        .expect("transformer")
    };
    let request = Request::new(
        RequestMethod::get(),
        PathAndQuery::parse("/hello?name=Ram").expect("path"),
    );
    let definition = |transformers: Vec<&str>| {
        rm_core::ResponseDefinition::from_json(&json!({
            "body": "Hello {{request.query.name}}",
            "headers": { "X-Name": "{{request.query.name}}" },
            "transformers": transformers
        }))
        .expect("definition")
    };

    let global = transformer(TemplatingMode::Global);
    assert!(global.applies_to(&definition(vec![])));
    assert_eq!(
        global
            .transform(&definition(vec![]), &request)
            .expect("global")
            .body
            .as_text(),
        Some("Hello Ram")
    );

    let local = transformer(TemplatingMode::Local);
    assert!(!local.applies_to(&definition(vec![])));
    assert!(local.applies_to(&definition(vec!["response-template"])));
    assert_eq!(
        local
            .transform(&definition(vec!["response-template"]), &request)
            .expect("local")
            .body
            .as_text(),
        Some("Hello Ram")
    );

    let disabled = transformer(TemplatingMode::Disabled);
    assert!(!disabled.applies_to(&definition(vec!["response-template"])));

    let file_definition = rm_core::ResponseDefinition::from_json(&json!({
        "bodyFileName": "body.txt"
    }))
    .expect("file definition");
    assert_eq!(
        global
            .transform(&file_definition, &request)
            .expect("file")
            .body
            .as_text(),
        Some("file Ram")
    );

    let no_file_templating = rm_core::ResponseDefinition::from_json(&json!({
        "bodyFileName": "body.txt",
        "transformerParameters": { "disableBodyFileTemplating": true }
    }))
    .expect("file definition");
    assert!(matches!(
        global
            .transform(&no_file_templating, &request)
            .expect("file")
            .body,
        Entity::File(_)
    ));
}

#[test]
fn additional_rmock_helper_edge_cases() {
    let engine = engine();
    let mut xml = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/").expect("path"),
    );
    xml.body = Entity::text("<Envelope><Body><Greeting>Hello</Greeting></Body></Envelope>");
    let xml_model = TemplateModel::for_request(&xml, &Metadata::new());
    assert_eq!(
        engine
            .render_uncached("{{soapXPath request.body '/Greeting'}}", &xml_model)
            .expect("soap"),
        "Hello"
    );
    let mut bad_xml = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/").expect("path"),
    );
    bad_xml.body = Entity::text("not xml");
    let bad_xml_model = TemplateModel::for_request(&bad_xml, &Metadata::new());
    assert_eq!(
        engine
            .render_uncached("{{xPath request.body '/a'}}", &bad_xml_model)
            .expect("invalid xml"),
        "[ERROR: not xml is not valid XML]"
    );

    let mut json_request = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse("/").expect("path"),
    );
    json_request.body = Entity::text(r#"{"a":1}"#);
    let json_model = TemplateModel::for_request(&json_request, &Metadata::new());
    assert_eq!(
        engine
            .render_uncached("{{jsonPath request.body '$['}}", &json_model)
            .expect("invalid path"),
        "[ERROR: $[ is not a valid JSONPath expression]"
    );

    assert_eq!(
        engine
            .render_uncached(
                "{{regexExtract 'abc123' '([0-9]+)' 'number'}}{{number}}",
                &model("/"),
            )
            .expect("regex extract variable"),
        "123"
    );
    assert_eq!(
        engine
            .render_uncached("{{formData 'a=1&b=2' 'form'}}{{form.a}}", &model("/"))
            .expect("form data variable"),
        "1"
    );
    assert_eq!(
        engine
            .render_uncached(
                "{{{jsonSort '{\"u\":[{\"n\":2},{\"n\":1}]}' '$.u[*].n' order='desc'}}}",
                &model("/")
            )
            .expect("json sort desc"),
        "{\"u\":[{\"n\":2},{\"n\":1}]}"
    );
}
