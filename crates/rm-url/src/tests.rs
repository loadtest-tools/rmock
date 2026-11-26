// SPDX-License-Identifier: Apache-2.0

use crate::{AbsoluteUrl, Host, Path, PathAndQuery, Port, Query, Scheme};

#[test]
fn schemes_are_normalised() {
    let scheme = Scheme::parse("HTTPS").expect("valid scheme");
    assert_eq!(scheme.as_str(), "https");
    assert!(scheme.is_https());
    assert_eq!(scheme.default_port(), Some(443));
}

#[test]
fn invalid_scheme_is_rejected() {
    assert!(Scheme::parse("").is_err());
    assert!(Scheme::parse("http://").is_err());
}

#[test]
fn hosts_compare_case_insensitively_but_preserve_display() {
    let upper = Host::parse("Example.COM").expect("valid host");
    let lower = Host::parse("example.com").expect("valid host");

    assert_eq!(upper, lower);
    assert_eq!(upper.as_str(), "Example.COM");
}

#[test]
fn hosts_reject_invalid_values() {
    assert!(Host::parse("").is_err());
    assert!(Host::parse("bad host").is_err());
}

#[test]
fn port_resolution_uses_scheme_defaults() {
    let port = Port::new(0);
    assert_eq!(port.resolved_for(&Scheme::http()), 80);
    assert_eq!(Port::new(8080).resolved_for(&Scheme::http()), 8080);
}

#[test]
fn path_preserves_raw_and_decodes_segments() {
    let path = Path::parse("/hello%20world/a").expect("valid path");
    assert_eq!(path.as_str(), "/hello%20world/a");
    assert_eq!(path.decoded(), "/hello world/a");
    assert_eq!(
        path.segments().collect::<Vec<_>>(),
        vec!["hello%20world", "a"]
    );
}

#[test]
fn path_append_and_remove_prefix() {
    let base = Path::parse("/api").expect("valid path");
    let suffix = Path::parse("/v1/users").expect("valid path");
    assert_eq!(base.append(&suffix).as_str(), "/api/v1/users");

    let prefix = Path::parse("/api").expect("valid path");
    assert_eq!(
        Path::parse("/api/v1")
            .expect("valid path")
            .remove_prefix(&prefix),
        Path::parse("/v1").expect("valid path")
    );
    assert_eq!(
        Path::parse("/apix/v1")
            .expect("valid path")
            .remove_prefix(&prefix),
        Path::parse("/apix/v1").expect("valid path")
    );
}

#[test]
fn query_parses_multiple_values() {
    let query = Query::parse("?a=1&a=2&b=hello+world").expect("valid query");
    assert_eq!(query.get_all("a"), vec!["1", "2"]);
    assert_eq!(query.get_first("b").as_deref(), Some("hello world"));
    assert!(query.get_first("missing").is_none());
}

#[test]
fn path_and_query_roundtrips() {
    let target = PathAndQuery::parse("/orders?state=open&state=closed").expect("valid target");
    assert_eq!(target.path().as_str(), "/orders");
    assert_eq!(target.query().get_all("state"), vec!["open", "closed"]);
    assert_eq!(target.as_str(), "/orders?state=open&state=closed");
}

#[test]
fn absolute_url_parses_components() {
    let url = AbsoluteUrl::parse("https://example.test:8443/orders?state=open").expect("valid URL");
    assert_eq!(url.scheme().as_str(), "https");
    assert_eq!(url.host().as_str(), "example.test");
    assert_eq!(url.port(), Some(Port::new(8443)));
    assert_eq!(url.resolved_port(), Some(8443));
    assert_eq!(url.path().as_str(), "/orders");
    assert_eq!(url.query().get_first("state").as_deref(), Some("open"));
}

#[test]
fn absolute_url_applies_default_port() {
    let url = AbsoluteUrl::parse("http://example.test/").expect("valid URL");
    assert_eq!(url.port(), None);
    assert_eq!(url.resolved_port(), Some(80));
}

#[test]
fn absolute_url_requires_a_host() {
    assert!(AbsoluteUrl::parse("file:///tmp/test").is_err());
    assert!(AbsoluteUrl::parse("not a url").is_err());
}

#[test]
fn absolute_url_supports_ipv6_hosts() {
    let url = AbsoluteUrl::parse("http://[::1]:8080/health").expect("valid IPv6 URL");
    assert_eq!(url.host().as_str(), "[::1]");
    assert_eq!(url.port(), Some(Port::new(8080)));
    assert_eq!(url.path().as_str(), "/health");
}
