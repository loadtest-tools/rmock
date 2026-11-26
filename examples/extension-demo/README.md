# Extension demo

This example shows how to build, register and use a native Rust extension.

`DemoExtension` contributes two extension points:

* a response transformer named `demo` (the extension name) that uppercases text
  response bodies;
* a serve event listener named `demo` that counts completed requests.

## Registering

```rust
use extension_demo::DemoExtension;
use rm_server::RmockServerBuilder;

let extension = DemoExtension::new();
let server = RmockServerBuilder::new()
    .extension(extension.clone())
    .start()
    .await?;
```

Factories are also supported:

```rust
builder.extension_factory(std::sync::Arc::new(MyFactory));
```

## Using from a JSON stub

```json
{
  "request": { "urlPath": "/demo" },
  "response": {
    "status": 200,
    "body": "hello",
    "transformers": ["demo"]
  },
  "serveEventListeners": [{ "name": "demo" }]
}
```

Run the example test with:

```powershell
cargo test -p extension-demo
```

Native extensions are trusted, linked Rust code. Java JARs and classpath
scanning are not supported. See `docs/index.html#extensions` for the extension
API.
