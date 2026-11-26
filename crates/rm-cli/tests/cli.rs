// SPDX-License-Identifier: Apache-2.0

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rmock"))
}

fn stdout_of(args: &[&str]) -> (std::process::ExitStatus, String, String) {
    let output = binary().args(args).output().expect("run rmock binary");
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn version_prints_name_version_and_commit() {
    let (status, stdout, _) = stdout_of(&["--version"]);
    assert!(status.success());
    assert!(stdout.contains("rmock"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
    assert!(stdout.contains("commit"));
}

#[test]
fn help_is_grouped_and_contains_defaults() {
    let (status, stdout, _) = stdout_of(&["--help"]);
    assert!(status.success());
    for heading in [
        "Listener:",
        "Timeouts:",
        "TLS:",
        "Proxy:",
        "Recording:",
        "Templating:",
        "Journal:",
        "Response:",
        "Admin API:",
        "Extensions:",
        "Messaging:",
        "Observability:",
        "Misc:",
    ] {
        assert!(stdout.contains(heading), "missing heading {heading}");
    }
    for flag in [
        "--port",
        "--https-port",
        "--bind-address",
        "--disable-http",
        "--disable-http2-plain",
        "--disable-http2-tls",
        "--container-threads",
        "--timeout",
        "--proxy-timeout",
        "--https-keystore",
        "--keystore-password",
        "--keystore-type",
        "--key-manager-password",
        "--https-truststore",
        "--truststore-password",
        "--truststore-type",
        "--https-require-client-cert",
        "--ca-keystore",
        "--ca-keystore-password",
        "--ca-keystore-type",
        "--proxy-all",
        "--proxy-via",
        "--preserve-host-header",
        "--preserve-user-agent-proxy-header",
        "--trust-all-proxy-targets",
        "--trust-proxy-target",
        "--allow-proxy-targets",
        "--deny-proxy-targets",
        "--proxy-pass-through",
        "--max-http-client-connections",
        "--disable-connection-reuse",
        "--supported-proxy-encodings",
        "--record-mappings",
        "--match-headers",
        "--root-dir",
        "--filename-template",
        "--global-response-templating",
        "--local-response-templating",
        "--disable-response-templating",
        "--max-template-cache-entries",
        "--permitted-system-keys",
        "--no-request-journal",
        "--max-request-journal-entries",
        "--logged-response-body-size-limit",
        "--disable-gzip",
        "--enable-stub-cors",
        "--admin-api-basic-auth",
        "--admin-api-require-https",
        "--extensions",
        "--webhook-threadpool-size",
        "--websocket-idle-timeout",
        "--websocket-max-text-message-size",
        "--websocket-max-binary-message-size",
        "--verbose",
        "--disable-banner",
        "--print-all-network-traffic",
        "--disable-request-logging",
    ] {
        assert!(stdout.contains(flag), "missing {flag} in help output");
    }
    assert!(stdout.contains("default: JKS"));
    assert!(stdout.contains("RMOCK_PORT"));
}

#[test]
fn unknown_flag_exits_with_code_two() {
    let (status, _, stderr) = stdout_of(&["--definitely-not-a-flag"]);
    assert_eq!(status.code(), Some(2));
    assert!(stderr.contains("unexpected argument") || stderr.contains("unknown"));
}

#[test]
fn invalid_value_exits_with_code_two() {
    let (status, _, _) = stdout_of(&["--port", "not-a-port"]);
    assert_eq!(status.code(), Some(2));
}

#[test]
fn configuration_errors_exit_with_code_one() {
    for args in [
        vec!["--port", "8080", "--disable-http"],
        vec!["--disable-http"],
        vec!["--record-mappings", "--no-request-journal"],
        vec!["--https-port", "70000"],
        vec!["--admin-api-basic-auth", "missing-colon"],
        vec!["--filename-template", "no-handlebars"],
        vec!["--container-threads", "0"],
    ] {
        let (status, _, stderr) = stdout_of(&args);
        assert_eq!(status.code(), Some(1), "args: {args:?}");
        assert!(!stderr.trim().is_empty(), "args: {args:?}");
    }
}

#[test]
fn root_dir_creates_layout() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = spawn_server(&[
        "--port",
        "0",
        "--disable-banner",
        "--root-dir",
        root.path().to_str().expect("utf-8 path"),
    ]);
    let _ = wait_for_listening(&mut child);
    assert!(root.path().join("mappings").is_dir());
    assert!(root.path().join("__files").is_dir());
    assert!(root.path().join("message-mappings").is_dir());
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn port_zero_prints_listener_url() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = spawn_server(&[
        "--port",
        "0",
        "--disable-banner",
        "--root-dir",
        root.path().to_str().expect("utf-8 path"),
    ]);
    let line = wait_for_listening(&mut child);
    assert!(line.contains("Listening on http://"), "{line}");
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn environment_port_is_used_when_flag_is_absent() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = binary()
        .args([
            "--disable-banner",
            "--root-dir",
            root.path().to_str().expect("utf-8 path"),
        ])
        .env("RMOCK_PORT", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rmock");
    let line = wait_for_listening(&mut child);
    assert!(line.contains("Listening on http://"), "{line}");
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test(flavor = "multi_thread")]
async fn https_only_with_admin_token_serves_health() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = spawn_server(&[
        "--disable-http",
        "--https-port",
        "0",
        "--admin-api-token",
        "secret-token",
        "--disable-banner",
        "--root-dir",
        root.path().to_str().expect("utf-8 path"),
    ]);
    let line = wait_for_listening(&mut child);
    let url = line
        .split_whitespace()
        .find(|part| part.starts_with("https://"))
        .expect("https URL")
        .to_owned();
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .expect("client");

    let unauthorized = client
        .get(format!("{url}/__admin/health"))
        .send()
        .await
        .expect("health request");
    assert_eq!(unauthorized.status(), 401);

    let authorized = client
        .get(format!("{url}/__admin/health"))
        .bearer_auth("secret-token")
        .send()
        .await
        .expect("health request");
    assert_eq!(authorized.status(), 200);

    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test(flavor = "multi_thread")]
async fn proxy_all_registers_priority_mapping() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = spawn_server(&[
        "--port",
        "0",
        "--proxy-all",
        "http://127.0.0.1:9/base",
        "--disable-banner",
        "--root-dir",
        root.path().to_str().expect("utf-8 path"),
    ]);
    let line = wait_for_listening(&mut child);
    let url = line
        .split_whitespace()
        .find(|part| part.starts_with("http://"))
        .expect("http URL")
        .to_owned();

    let mappings: serde_json::Value = reqwest::get(format!("{url}/__admin/mappings"))
        .await
        .expect("mappings request")
        .json()
        .await
        .expect("mappings json");
    let mappings = mappings["mappings"].as_array().expect("mappings array");
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0]["priority"], 10);
    assert_eq!(
        mappings[0]["response"]["proxyBaseUrl"],
        "http://127.0.0.1:9/base"
    );

    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
#[test]
fn sigint_triggers_graceful_shutdown() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut child = spawn_server(&[
        "--port",
        "0",
        "--disable-banner",
        "--root-dir",
        root.path().to_str().expect("utf-8 path"),
    ]);
    let _ = wait_for_listening(&mut child);
    let pid = child.id();
    let status = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .expect("send SIGINT");
    assert!(status.success());
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            assert!(status.success(), "graceful shutdown should exit 0");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "server did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_server(args: &[&str]) -> Child {
    binary()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rmock")
}

fn wait_for_listening(child: &mut Child) -> String {
    let stdout = child.stdout.take().expect("stdout piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!("server did not report a listener within 20s");
        }
        match rx.recv_timeout(remaining) {
            Ok(line) if line.contains("Listening on") => return line,
            Ok(_) => {}
            Err(error) => panic!("server did not start: {error}"),
        }
    }
}
