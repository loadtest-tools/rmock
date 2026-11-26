# Examples

All examples use a locally started server and never the public internet.

## 1. Basic stubbing

```bash
rmock --port 8080 --root-dir ./rmock
curl -X POST http://127.0.0.1:8080/__admin/mappings \
  -H 'Content-Type: application/json' \
  --data-binary @examples/fixtures/basic.json
curl http://127.0.0.1:8080/hello
```

The same mapping can be written to `rmock/mappings/basic.json` and loaded on
startup.

## 2. Templating

```bash
rmock --port 8080 --global-response-templating --root-dir ./rmock
curl -X POST http://127.0.0.1:8080/__admin/mappings \
  -H 'Content-Type: application/json' \
  --data-binary @examples/fixtures/templated.json
curl -X POST http://127.0.0.1:8080/greet \
  -H 'Content-Type: application/json' -d '{"name":"Ada"}'
```

Use `--local-response-templating` and `"transformers": ["response-template"]`
instead of global templating if only selected responses should be rendered.

## 3. Proxy and record

```bash
rmock --port 8080 \
  --proxy-all https://api.example.test \
  --record-mappings \
  --match-headers 'X-Tenant,Accept' \
  --filename-template '{{{method}}}-{{{url}}}.json' \
  --root-dir ./rmock
```

Recorded mappings are written to `rmock/mappings` on shutdown, bodies to
`rmock/__files`.

## 4. TLS

```bash
rmock --disable-http --https-port 8443 \
  --https-keystore server.p12 --keystore-type pkcs12 \
  --keystore-password changeit --key-manager-password changeit \
  --root-dir ./rmock

curl --cacert ca.pem https://127.0.0.1:8443/__admin/health
```

Client certificates:

```bash
rmock --https-port 8443 --https-require-client-cert \
  --https-truststore clients.p12 --truststore-type pkcs12 --truststore-password changeit
```

## 5. Browser proxy

```bash
rmock --port 8080 --enable-browser-proxying --root-dir ./rmock
# Configure the browser HTTP and HTTPS proxy to 127.0.0.1:8080 and trust the CA
curl http://127.0.0.1:8080/__admin/certificates > rmock-ca.pem
```

Use `--ca-keystore` to keep a stable CA between runs. Deny metadata endpoints:

```bash
rmock --enable-browser-proxying \
  --deny-proxy-targets '169.254.169.254,metadata.google.internal'
```

## 6. WebSocket and SSE

SSE stub: post `examples/fixtures/sse.json`, then:

```bash
curl -N http://127.0.0.1:8080/events
```

WebSocket stubs use the standard message mapping format under
`message-mappings/`; see [../docs/index.html#messaging](../docs/index.html#messaging)
for channel creation and message actions.

## 7. Webhooks

```bash
# Terminal 1: receive the callback
python -m http.server 9090

# Terminal 2
rmock --port 0 --root-dir ./rmock
curl -X POST http://127.0.0.1:8080/__admin/mappings \
  -H 'Content-Type: application/json' \
  --data-binary @examples/fixtures/webhook.json
curl -X POST http://127.0.0.1:8080/order
```

Webhook failures are logged and recorded as journal sub-events; they never crash
the request path.

## 8. Native extension

See [../examples/extension-demo](../examples/extension-demo) and
[../docs/index.html#extensions](../docs/index.html#extensions).

```rust,no_run
use std::sync::Arc;
use rm_server::RmockServer;
# use rm_extension_api::Extension;
# async fn example(extension: Arc<dyn Extension>) -> Result<(), Box<dyn std::error::Error>> {
let server = RmockServer::builder()
    .bind_localhost()
    .port(0)
    .extension(extension)
    .start()
    .await?;
# server.stop().await?;
# Ok(())
# }
```

## Docker

```bash
docker build -t rmock-rust .
docker run --rm -p 8080:8080 \
  -v "$PWD/examples/fixtures:/home/rmock/mappings:ro" \
  rmock-rust
curl http://127.0.0.1:8080/hello
```
