// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use http::{Method, Response as HttpResponse, StatusCode, Version};
use hyper::{body::Incoming, service::service_fn, upgrade::OnUpgrade};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto::Builder as AutoBuilder,
};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, watch},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, warn};

use crate::{
    adapter::{
        HttpResponseBody, empty_body, error_response, plain_text_response, request_from_http_parts,
        response_to_http, streaming_response_to_http,
    },
    browser_proxy::{BrowserProxyRuntime, parse_connect_authority},
    error::{FaultError, HttpServerError},
    handler::{Handler, HandlerOutcome},
    options::HttpServerOptions,
};

/// A running HTTP listener set.
pub struct ServerHandle {
    http_port: Option<u16>,
    https_port: Option<u16>,
    bind_address: IpAddr,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    /// Returns the actual HTTP port, when enabled.
    pub fn http_port(&self) -> Option<u16> {
        self.http_port
    }

    /// Returns the actual HTTPS port, when enabled.
    pub fn https_port(&self) -> Option<u16> {
        self.https_port
    }

    /// Returns the configured bind address.
    pub fn bind_address(&self) -> IpAddr {
        self.bind_address
    }

    /// Returns the HTTP base URL when the HTTP listener is enabled.
    pub fn http_url(&self) -> Option<String> {
        self.http_port
            .map(|port| format!("http://{}:{port}", url_host(self.bind_address)))
    }

    /// Returns the HTTPS base URL when the HTTPS listener is enabled.
    pub fn https_url(&self) -> Option<String> {
        self.https_port
            .map(|port| format!("https://{}:{port}", url_host(self.bind_address)))
    }

    /// Requests a graceful shutdown.
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Stops accepting connections and waits for active requests to finish.
    pub async fn shutdown(mut self) -> Result<(), HttpServerError> {
        self.trigger_shutdown();
        for task in self.tasks.drain(..) {
            task.await
                .map_err(|error| HttpServerError::Task(error.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Starts HTTP and/or HTTPS listeners.
pub async fn start<H: Handler>(
    options: HttpServerOptions,
    handler: Arc<H>,
) -> Result<ServerHandle, HttpServerError> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    start_internal(options, handler, shutdown_tx, shutdown_rx).await
}

/// Starts listeners with an externally supplied shutdown signal.
///
/// Sending `true` on the returned [`watch::Sender`] triggers the same graceful
/// shutdown as [`ServerHandle::trigger_shutdown`].
pub async fn start_with_shutdown<H: Handler>(
    options: HttpServerOptions,
    handler: Arc<H>,
    shutdown_tx: watch::Sender<bool>,
) -> Result<ServerHandle, HttpServerError> {
    let shutdown_rx = shutdown_tx.subscribe();
    start_internal(options, handler, shutdown_tx, shutdown_rx).await
}

async fn start_internal<H: Handler>(
    options: HttpServerOptions,
    handler: Arc<H>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<ServerHandle, HttpServerError> {
    options
        .validate()
        .map_err(HttpServerError::InvalidOptions)?;

    let tls_config = match options.https_port {
        Some(_) => Some(
            options
                .tls_config
                .clone()
                .ok_or(HttpServerError::MissingTlsConfig)?,
        ),
        None => None,
    };

    let http_listener = match options.http_port {
        Some(port) => {
            let listener = TcpListener::bind(SocketAddr::new(options.bind_address, port)).await?;
            Some((listener, port))
        }
        None => None,
    };
    let https_listener = match options.https_port {
        Some(port) => {
            let listener = TcpListener::bind(SocketAddr::new(options.bind_address, port)).await?;
            Some((listener, port))
        }
        None => None,
    };

    let mut tasks = Vec::new();
    let mut http_port = None;
    let mut https_port = None;

    if let Some((listener, _configured_port)) = http_listener {
        let actual = listener.local_addr()?.port();
        http_port = Some(actual);
        tracing::info!(port = actual, "HTTP listener started");

        let handler = Arc::clone(&handler);
        let options = options.clone();
        let shutdown_rx = shutdown_rx.clone();
        tasks.push(tokio::spawn(async move {
            accept_loop(listener, handler, options, false, shutdown_rx).await;
        }));
    }

    if let (Some((listener, _configured_port)), Some(tls_config)) = (https_listener, tls_config) {
        let actual = listener.local_addr()?.port();
        https_port = Some(actual);
        tracing::info!(port = actual, "HTTPS listener started");

        let handler = Arc::clone(&handler);
        let options = options.clone();
        let shutdown_rx = shutdown_rx.clone();
        tasks.push(tokio::spawn(async move {
            accept_loop_with_tls(
                listener,
                handler,
                options,
                TlsAcceptor::from(tls_config),
                shutdown_rx,
            )
            .await;
        }));
    }

    Ok(ServerHandle {
        http_port,
        https_port,
        bind_address: options.bind_address,
        shutdown_tx,
        tasks,
    })
}

async fn accept_loop<H: Handler>(
    listener: TcpListener,
    handler: Arc<H>,
    options: HttpServerOptions,
    is_tls: bool,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    let disable_http2 = options.disable_http2_plain;
    let header_read_timeout = options.header_read_timeout;

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    debug!(%error, "connection task failed");
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        let handler = Arc::clone(&handler);
                        let shutdown_rx = shutdown_rx.clone();
                        let max_body_size = options.max_request_body_size;
                        let max_header_size = options.max_header_size;
                        let browser_proxy = options.browser_proxy.clone();
                        connections.spawn(async move {
                            serve_connection(stream, handler, peer, is_tls, max_body_size, max_header_size, shutdown_rx, browser_proxy, false, true, disable_http2, header_read_timeout).await;
                        });
                    }
                    Err(error) => {
                        warn!(%error, "failed to accept connection");
                    }
                }
            }
        }
    }

    drop(listener);
    drain_connections(&mut connections, options.shutdown_timeout).await;
}

async fn accept_loop_with_tls<H: Handler>(
    listener: TcpListener,
    handler: Arc<H>,
    options: HttpServerOptions,
    acceptor: TlsAcceptor,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    let header_read_timeout = options.header_read_timeout;

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    debug!(%error, "connection task failed");
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        let handler = Arc::clone(&handler);
                        let shutdown_rx = shutdown_rx.clone();
                        let acceptor = acceptor.clone();
                        let max_body_size = options.max_request_body_size;
                        let max_header_size = options.max_header_size;
                        let browser_proxy = options.browser_proxy.clone();
                        connections.spawn(async move {
                            match acceptor.accept(stream).await {
                                Ok(tls_stream) => {
                                    serve_connection(tls_stream, handler, peer, true, max_body_size, max_header_size, shutdown_rx, browser_proxy, false, true, false, header_read_timeout).await;
                                }
                                Err(error) => {
                                    debug!(%error, %peer, "TLS handshake failed");
                                }
                            }
                        });
                    }
                    Err(error) => {
                        warn!(%error, "failed to accept TLS connection");
                    }
                }
            }
        }
    }

    drop(listener);
    drain_connections(&mut connections, options.shutdown_timeout).await;
}

async fn drain_connections(connections: &mut JoinSet<()>, shutdown_timeout: Duration) {
    let grace = sleep(shutdown_timeout);
    tokio::pin!(grace);

    loop {
        tokio::select! {
            _ = &mut grace => {
                connections.shutdown().await;
                break;
            }
            result = connections.join_next() => {
                if result.is_none() {
                    break;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_connection<I, H>(
    io: I,
    handler: Arc<H>,
    peer: SocketAddr,
    is_tls: bool,
    max_body_size: usize,
    max_header_size: usize,
    mut shutdown_rx: watch::Receiver<bool>,
    browser_proxy: Option<Arc<BrowserProxyRuntime>>,
    browser_proxy_request: bool,
    allow_connect: bool,
    disable_http2: bool,
    header_read_timeout: Option<Duration>,
) where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    H: Handler,
{
    let service_shutdown = shutdown_rx.clone();
    let service = service_fn(move |request: hyper::Request<Incoming>| {
        let handler = Arc::clone(&handler);
        let browser_proxy = browser_proxy.clone();
        let shutdown_rx = service_shutdown.clone();
        async move {
            handle_request(
                request,
                handler,
                peer,
                is_tls,
                max_body_size,
                max_header_size,
                browser_proxy,
                browser_proxy_request,
                allow_connect,
                shutdown_rx,
            )
            .await
        }
    });

    let mut builder = AutoBuilder::new(TokioExecutor::new());
    if let Some(timeout) = header_read_timeout {
        builder.http1().header_read_timeout(timeout);
    }
    builder.http1().max_buf_size(max_header_size.max(8192));
    builder
        .http2()
        .max_pending_accept_reset_streams(Some(100))
        .max_local_error_reset_streams(Some(100));
    if disable_http2 {
        builder = builder.http1_only();
    }
    let connection = builder.serve_connection_with_upgrades(TokioIo::new(io), service);
    tokio::pin!(connection);

    let mut shutting_down = false;
    loop {
        if shutting_down {
            if let Err(error) = connection.as_mut().await {
                debug!(%error, "connection closed during graceful shutdown");
            }
            break;
        }

        tokio::select! {
            result = connection.as_mut() => {
                if let Err(error) = result {
                    debug!(%error, "connection closed");
                }
                break;
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                if *shutdown_rx.borrow() {
                    shutting_down = true;
                    connection.as_mut().graceful_shutdown();
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_request<H: Handler>(
    request: hyper::Request<Incoming>,
    handler: Arc<H>,
    peer: SocketAddr,
    is_tls: bool,
    max_body_size: usize,
    max_header_size: usize,
    browser_proxy: Option<Arc<BrowserProxyRuntime>>,
    browser_proxy_request: bool,
    allow_connect: bool,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<HttpResponse<HttpResponseBody>, FaultError> {
    if request.method() == Method::CONNECT {
        return handle_connect(
            request,
            handler,
            peer,
            max_body_size,
            max_header_size,
            browser_proxy,
            allow_connect,
            shutdown_rx,
        )
        .await;
    }

    let is_head = request.method() == Method::HEAD;
    let (mut parts, body) = request.into_parts();
    let on_upgrade = parts.extensions.remove::<OnUpgrade>();

    match request_from_http_parts(parts, body, peer, is_tls, max_body_size).await {
        Ok(mut request) => {
            if browser_proxy_request {
                request.browser_proxy_request = true;
            }
            let outcome = handler.handle_with_upgrade(request, on_upgrade).await;
            let response = match outcome {
                HandlerOutcome::Response(response) => response,
                HandlerOutcome::Streaming(response) => {
                    return streaming_response_to_http(response)
                        .or_else(|error| Ok(error_response(&error)));
                }
            };

            if response.initial_delay_ms > 0 {
                sleep(Duration::from_millis(response.initial_delay_ms)).await;
            }

            if let Some(fault) = response.fault {
                warn!(?fault, "injecting transport fault and closing connection");
                return Err(FaultError::new(format!("{fault}")));
            }

            match response_to_http(response, is_head) {
                Ok(response) => Ok(response),
                Err(error) => Ok(error_response(&error)),
            }
        }
        Err(error) => Ok(error_response(&error)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_connect<H: Handler>(
    request: hyper::Request<Incoming>,
    handler: Arc<H>,
    peer: SocketAddr,
    max_body_size: usize,
    max_header_size: usize,
    browser_proxy: Option<Arc<BrowserProxyRuntime>>,
    allow_connect: bool,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<HttpResponse<HttpResponseBody>, FaultError> {
    if !allow_connect {
        return Ok(plain_text_response(
            StatusCode::BAD_REQUEST,
            "CONNECT is not permitted on this connection",
        ));
    }
    if request.version() == Version::HTTP_2 {
        return Ok(plain_text_response(
            StatusCode::BAD_REQUEST,
            "CONNECT over HTTP/2 is not supported",
        ));
    }
    let Some(runtime) = browser_proxy else {
        return Ok(plain_text_response(
            StatusCode::BAD_REQUEST,
            "Browser proxying is not enabled",
        ));
    };
    let Some(authority) = request.uri().authority() else {
        return Ok(plain_text_response(
            StatusCode::BAD_REQUEST,
            "CONNECT requires an authority",
        ));
    };
    let (host, _port) = match parse_connect_authority(authority) {
        Ok(target) => target,
        Err(error) => {
            return Ok(plain_text_response(
                StatusCode::BAD_REQUEST,
                error.to_string(),
            ));
        }
    };
    let (mut parts, _body) = request.into_parts();
    let Some(on_upgrade) = parts.extensions.remove::<OnUpgrade>() else {
        return Ok(plain_text_response(
            StatusCode::BAD_REQUEST,
            "CONNECT upgrade is unavailable",
        ));
    };
    let Some(permit) = runtime.try_acquire() else {
        return Ok(plain_text_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many concurrent CONNECT requests",
        ));
    };

    spawn_mitm_connection(
        on_upgrade,
        permit,
        runtime,
        handler,
        peer,
        host,
        max_body_size,
        max_header_size,
        shutdown_rx,
    );

    Ok(connection_established())
}

#[allow(clippy::too_many_arguments)]
fn spawn_mitm_connection<H: Handler>(
    on_upgrade: OnUpgrade,
    permit: OwnedSemaphorePermit,
    runtime: Arc<BrowserProxyRuntime>,
    handler: Arc<H>,
    peer: SocketAddr,
    host: String,
    max_body_size: usize,
    max_header_size: usize,
    shutdown_rx: watch::Receiver<bool>,
) {
    let handshake_timeout = runtime.handshake_timeout();
    tokio::spawn(async move {
        let _permit = permit;
        let upgraded = match timeout(handshake_timeout, on_upgrade).await {
            Ok(Ok(upgraded)) => upgraded,
            Ok(Err(error)) => {
                debug!(%error, %peer, "CONNECT upgrade failed");
                return;
            }
            Err(_) => {
                debug!(%peer, host = %host, "CONNECT upgrade timed out");
                return;
            }
        };

        let config = runtime.server_config(&host);
        let acceptor = TlsAcceptor::from(config);
        let tls_stream =
            match timeout(handshake_timeout, acceptor.accept(TokioIo::new(upgraded))).await {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => {
                    debug!(%error, %peer, host = %host, "MITM TLS handshake failed");
                    return;
                }
                Err(_) => {
                    debug!(%peer, host = %host, "MITM TLS handshake timed out");
                    return;
                }
            };

        serve_connection(
            tls_stream,
            handler,
            peer,
            true,
            max_body_size,
            max_header_size,
            shutdown_rx,
            Some(runtime),
            true,
            false,
            false,
            None,
        )
        .await;
    });
}

fn connection_established() -> HttpResponse<HttpResponseBody> {
    let mut response = http::Response::builder()
        .status(StatusCode::OK)
        .body(empty_body())
        .unwrap_or_else(|_| {
            let mut response = http::Response::new(empty_body());
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
        });
    if let Ok(reason) = hyper::ext::ReasonPhrase::try_from(&b"Connection Established"[..]) {
        response.extensions_mut().insert(reason);
    }
    response
}

fn url_host(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) if address.is_unspecified() => Ipv4Addr::LOCALHOST.to_string(),
        IpAddr::V6(address) if address.is_unspecified() => format!("[{}]", Ipv6Addr::LOCALHOST),
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}
