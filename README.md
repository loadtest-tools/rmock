# Rmock Rust port

Standalone mock server written in Rust, originally inspired by
[Rmock](https://rmock.org).

The project covers the `/__admin` API, stub/message JSON formats, CLI flags,
`mappings/` and `__files/` layout, matching semantics, response templating,
proxy/recording, TLS/browser proxying, WebSocket/SSE messaging, webhooks and a
native Rust extension API. Java runtime APIs, JUnit integration and JAR/SPI
extensions are not part of this project.

- Status: standalone mock server, version `1.0.0`.
- User documentation: [docs/index.html](docs/index.html) (HTML).

## Capabilities

| Area | Status |
|---|---|
| Admin API, JSON schemas, stub matching | Supported |
| `mappings/` and `__files/` | Supported |
| Templating, proxy/recording, TLS, browser proxying | Supported |
| WebSocket/SSE messaging, webhooks, native extensions | Supported |
| Java runtime, JUnit, JAR/SPI extensions, WASM | Not supported |
| Prometheus metrics | Not implemented (outside the admin contract) |

## Installation

```bash
# From crates.io, once published
cargo install rm-cli --bin rmock

# From a source checkout
cargo install --path crates/rm-cli --bin rmock

# Pre-built binaries: download an archive from GitHub Releases and verify it
sha256sum -c SHA256SUMS
```

Docker:

```bash
docker build -t rmock-rust .
docker run --rm -p 8080:8080 \
  -v "$PWD/mappings:/home/rmock/mappings" \
  -v "$PWD/__files:/home/rmock/__files" \
  rmock-rust
curl http://127.0.0.1:8080/__admin/health
```

The image runs as non-root (UID 10001), exposes 8080/8443 and has a health
check on `/__admin/health`. For a read-only root filesystem, mount the writable
volumes and a tmpfs:

```bash
docker run --rm -p 8080:8080 --read-only --tmpfs /tmp \
  -v "$PWD/mappings:/home/rmock/mappings" \
  -v "$PWD/__files:/home/rmock/__files" \
  -v "$PWD/message-mappings:/home/rmock/message-mappings" \
  rmock-rust
```

With admin authentication enabled, use a custom health check that sends the
configured token.


## Quick start

Standalone server:

```bash
cargo run --package rm-cli -- --port 8080 --bind-address 127.0.0.1
curl -X POST http://127.0.0.1:8080/__admin/mappings \
  -H 'Content-Type: application/json' \
  -d '{"request":{"method":"GET","urlPath":"/hello"},"response":{"status":200,"body":"Hello"}}'
curl http://127.0.0.1:8080/hello
```

Embedded server in a test:

```rust
use serde_json::json;
use rm_client::dsl::*;
use rm_test::TestServer;

#[tokio::test]
async fn returns_hello() {
    let server = TestServer::start().await.unwrap();
    let _stub = server
        .stub_for(get(url_path_equal_to("/hello"))
            .will_return(ok_json(json!({ "message": "Hello" }))))
        .await
        .unwrap();

    let response = server.get("/hello").await.unwrap();
    let _ = response
        .assert_status(200)
        .assert_json(&json!({ "message": "Hello" }));
}
```

The same server can be driven synchronously with `TestServer::start_blocking`
and `rm_test::block_on`, which is useful for ordinary `#[test]` functions.

## Build

```bash
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

## CLI

```bash
cargo run --package rm-cli -- --help
cargo run --package rm-cli -- --version
cargo run --package rm-cli -- --port 0 --root-dir ./rmock
cargo run --package rm-cli -- --disable-http --https-port 8443 --https-keystore server.p12
cargo run --package rm-cli -- --proxy-all https://api.example.test --record-mappings \
  --match-headers 'X-Tenant,Accept' --filename-template '{{{method}}}-{{{url}}}.json'
cargo run --package rm-cli -- --proxy-via http://proxy.internal:3128 \
  --allow-proxy-targets '10.0.0.0/8,*.example.test' --deny-proxy-targets metadata.google.internal
cargo run --package rm-cli -- --admin-api-basic-auth user:pass
cargo run --package rm-cli -- --admin-api-token secret
cargo run --package rm-cli -- --admin-api-single-header X-Api-Key:secret
cargo run --package rm-cli -- --enable-stub-cors
cargo run --package rm-cli -- --global-response-templating
cargo run --package rm-cli -- --local-response-templating
cargo run --package rm-cli -- --disable-response-templating
cargo run --package rm-cli -- --permitted-system-keys 'rmock.*,allowed.*'
cargo run --package rm-cli -- --max-template-cache-entries 1000
cargo run --package rm-cli -- --no-request-journal --max-request-journal-entries 1000
cargo run --package rm-cli -- --log-format json --verbose
cargo run --package rm-cli -- --enable-browser-proxying
```

See [docs/index.html](docs/index.html#cli) for the full grouped flag list,
defaults, environment variables and exit codes. `rmock --help` exits 0, argument
errors exit 2 and configuration/startup errors exit 1. SIGINT/SIGTERM trigger a
graceful shutdown; a second signal exits immediately.

The server exposes mappings, requests, scenarios, near misses, settings, files,
health, version, docs/swagger, reset, shutdown, recording, channels,
channel providers, messages, message mappings and the CA certificate endpoints.

## Rust client and DSL

`rm-client` is a typed asynchronous client for `/__admin` plus a stub DSL. It
does not depend on the server crates.

```rust,no_run
use serde_json::json;
use rm_client::{AdminClient, dsl::*};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let client = AdminClient::builder("http://127.0.0.1:8080")
    .token("secret")
    .retries(2)
    .build()?;

let stub = get(url_path_equal_to("/hello"))
    .named("hello")
    .will_return(ok_json(json!({ "message": "Hello" })).header("X-Test", "1"));
client.create_stub(&stub.to_mapping()?).await?;

client
    .verify(exactly(1), &url_path_equal_to("/hello").method("GET").to_pattern()?)
    .await?;
# Ok(())
# }
```

See [docs/index.html](docs/index.html#rust-client) for the full API,
authentication, TLS, pagination and verification behaviour.

## Response templating

Stage 09 lives in `crates/rm-template`. Responses with the
`response-template` transformer are rendered locally; use
`--global-response-templating` to template every response or
`--disable-response-templating` to turn it off. Templates can use the request
model (`request.path`, `query`, `headers`, `cookies`, `body`, multipart parts,
`clientIp`, ...), transformer parameters and the documented Rmock helpers
(`jsonPath`, `xPath`, `soapXPath`, `randomValue`, `now`/`date`, string/JSON
helpers, conditionals and more). Headers, additional proxy request headers,
`proxyBaseUrl`, inline body/JSON and body-file path/content are templated;
`statusMessage` and `browserProxyUrl` are not. `systemValue` is restricted by
`--permitted-system-keys` (default `rmock.*`).

## Benchmarks and release

```bash
cargo bench --workspace --no-run
cargo bench -p rm-bench --bench core -- --quick
cargo xtask release --dist-dir dist --checksums --sbom --notes dist/RELEASE_NOTES.md
```

## Layout

| Path | Purpose |
|---|---|
| `crates/rm-url` | URL, path, query and absolute URL primitives |
| `crates/rm-core` | Domain types, configuration, errors, ports |
| `crates/rm-*` | Stage-by-stage server, matching, storage, admin, messaging and client layers |
| `crates/rm-client` | Admin client and stub DSL |
| `crates/rm-cli` | `rmock` binary |
| `crates/rm-test` | Test server, assertions and fixtures |
| `crates/rm-bench` | Criterion benchmarks |
| `xtask` | Developer automation (`release`) |
| `scripts` | Docker smoke and release gate helpers |
| `docs` | Implementation plan, stage documents and user guides |

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
