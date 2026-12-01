# Changelog

All notable changes to the Rmock Rust port are documented here. The format
follows Keep a Changelog; versions follow semantic versioning.

## [1.1.1] - Unreleased

### Fixed

- HTTP and HTTPS accept loops now reap completed connection tasks from their
  `JoinSet`, preventing unbounded growth under connection churn.

## [1.1.0] - Unreleased

### Changed

- Request and message journal entries now store the body only once as `body`;
  the duplicated `bodyAsBase64` field is no longer emitted.

## [1.0.0] - Unreleased

### Added

- Stage 01-13: `rm-url`, `rm-core`, `rm-matching`, `rm-store`, `rm-http`,
  `rm-engine`, `rm-admin`, `rm-server`, `rm-messaging`, `rm-webhooks`,
  `rm-extension-api`, `rm-client`, `rm-test` and xtask.
- Stage 14: native CLI with grouped help, version with commit, documented
  `RMOCK_*` environment variables, exit codes 0/1/2 and graceful signal handling.
- Structured tracing, sensitive-header masking and
  request/response/unmatched log events.
- HTTP/2 cleartext disable switch, configurable header read timeout, oversize
  body rejection and HTTP/2 reset-stream limits.
- Recorder filename templates and mapping-file persistence with traversal-safe
  names.
- Docker multi-stage image, non-root runtime, health check, OCI labels,
  `.dockerignore`, CI/release workflows and release helper scripts.
- `rm-bench` Criterion suite and documented benchmark baseline.
- Security tests for traversal, oversized input, ambiguous framing, CRLF
  injection and secret redaction.
- HTML user documentation in `docs/index.html`.
- `--quiet` to disable console logs and the startup banner.

### Changed

- Removed the default 256 KiB template source size cap. Template size is now
  unlimited by default; an explicit limit remains available via
  `rm_template::TemplateLimits`.
- Removed the `--verbose` flag and `RUST_LOG` support; log levels are fixed at
  info for workspace crates.
- Removed `--print-all-network-traffic` and the hex/ASCII traffic dump logging.
- Removed `--disable-request-logging` and `--log-format`; request logs are always
  emitted in the compact format.
- All 404 responses are logged at ERROR instead of WARN/INFO. Matched stubs are
  detected via `Matched-Stub-Id`, so unnamed stubs are labeled correctly.

### Notes

- Removed Java/Jetty CLI compatibility switches, classpath emulation and Java
  CLI parity tooling.
- Java runtime APIs, JUnit, JAR/SPI extensions and classpath scanning are not
  supported.
- Prometheus metrics are not implemented and are not part of the admin API
  contract.
- Java API/JUnit compatibility, JAR/SPI extension loading and WASM remain out of
  scope.
