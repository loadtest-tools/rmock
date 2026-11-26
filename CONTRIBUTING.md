# Contributing

## Workflow

1. Pick an issue or a feature to work on.
2. Read the relevant section of `docs/index.html` before changing behaviour.
3. Keep the public contract and tests in sync.
4. Run the checks locally before opening a pull request:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

## Style

- Apache-2.0 SPDX header in every Rust source file.
- No `unsafe` code.
- No panics in request paths; use typed errors.
- Keep `rm-core` free of transport-specific types where practical.
- Prefer explicit, serialisable domain types over ad-hoc JSON maps.

## Testing

- Every behaviour change needs a unit or integration test.
- Document intentional behaviour changes in the relevant document and `CHANGELOG.md`.
