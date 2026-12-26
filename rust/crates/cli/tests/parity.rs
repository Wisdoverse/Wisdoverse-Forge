//! Exercise the real Rust CLI against API fixtures. An explicitly supplied
//! AGENTFORGE_GO_BIN adds a stdout and exit-code comparison after the Rust checks.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static RUST_BIN: OnceLock<Result<PathBuf, String>> = OnceLock::new();

fn binary_override(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|path| !path.is_empty()).map(|path| {
        let path = PathBuf::from(path);
        assert!(path.is_file(), "{name} must point to an existing executable");
        path.canonicalize().expect("resolve CLI executable path")
    })
}

fn build_rust_bin() -> Result<PathBuf, String> {
    if let Some(path) = binary_override("AGENTFORGE_RUST_BIN") {
        return Ok(path);
    }

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(cargo)
        .args(["build", "--locked", "--message-format=json", "-p", "agentforge-cli-bin", "--bin", "agentforge"])
        .current_dir(workspace)
        .output()
        .map_err(|error| format!("run Cargo to build the Rust CLI: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Rust CLI build failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    // Cargo reports the executable's full path, including a custom target directory or .exe suffix.
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|message| {
            if message["reason"] == "compiler-artifact" && message["target"]["name"] == "agentforge" {
                message["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .ok_or_else(|| "Cargo did not report the Rust CLI executable".to_string())
}

fn rust_bin() -> &'static Path {
    match RUST_BIN.get_or_init(build_rust_bin) {
        Ok(path) => path,
        Err(error) => panic!("{error}"),
    }
}

fn run(bin: &Path, home: &Path, server_uri: &str, args: &[&str]) -> Output {
    Command::new(bin)
        .args(args)
        .env_remove("AGENTFORGE_TOKEN")
        .env_remove("AGENTFORGE_OUTPUT")
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home)
        .env("AGENTFORGE_SERVER", server_uri)
        .env("AGENTFORGE_NON_INTERACTIVE", "true")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("NO_COLOR", "1")
        .env("CI", "true")
        .output()
        .expect("run CLI executable")
}

async fn check(server: &MockServer, args: &[&str], request: Option<&str>, assert_rust: impl FnOnce(&Output)) {
    let home = tempfile::tempdir().expect("create isolated CLI config directory");
    let uri = server.uri();
    let rust = run(rust_bin(), home.path(), &uri, args);
    assert_rust(&rust);
    let requests = server.received_requests().await.expect("record Rust CLI requests");
    if let Some(path) = request {
        assert_eq!(requests.len(), 1, "one request for {args:?}");
        assert_eq!(requests[0].method.as_str(), "GET", "request method for {args:?}");
        assert_eq!(requests[0].url.path(), path, "request path for {args:?}");
    } else {
        assert!(requests.is_empty(), "{args:?} should make no HTTP requests");
    }

    if let Some(go_bin) = binary_override("AGENTFORGE_GO_BIN") {
        let go = run(&go_bin, home.path(), &uri, args);
        assert_eq!(go.status.code(), rust.status.code(), "Go and Rust exit codes for {args:?}");
        assert_eq!(go.stdout, rust.stdout, "Go and Rust stdout bytes for {args:?}");
    }
}

async fn mock_get(server: &MockServer, endpoint: &str, status: u16, body: Value) {
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

fn json_output(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|err| panic!("invalid CLI JSON: {err}: {}", String::from_utf8_lossy(bytes)))
}

fn assert_success(output: &Output, expected: Value) {
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(json_output(&output.stdout), expected);
}

fn assert_error(output: &Output, exit: i32, code: &str, message: &str) {
    assert_eq!(output.status.code(), Some(exit), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
    assert_eq!(json_output(&output.stderr), json!({"ok": false, "error": code, "message": message}));
}

fn readiness() -> Value {
    json!({"status":"ready","checks":{"database":true,"redis":true,"nats":true,"docker":true}})
}

#[tokio::test]
async fn health_json() {
    let server = MockServer::start().await;
    let data = readiness();
    let mut response = data.clone();
    response["ok"] = json!(true);
    mock_get(&server, "/api/health", 200, response).await;
    check(&server, &["health", "-o", "json"], Some("/api/health"), |output| {
        assert_success(output, json!({"ok":true,"data":data}));
    })
    .await;
}

#[tokio::test]
async fn whoami_json() {
    let server = MockServer::start().await;
    let identity = json!({
        "user_id":"00000000-0000-4000-8000-000000000001",
        "org_id":"00000000-0000-4000-8000-000000000002",
        "role":"member",
        "isAdmin":false,
        "protocolVersion":agentforge_core::ws_protocol::PROTOCOL_VERSION
    });
    let mut response = identity.clone();
    response["ok"] = json!(true);
    mock_get(&server, "/api/v1/me", 200, response).await;
    check(&server, &["whoami", "-o", "json"], Some("/api/v1/me"), |output| {
        assert_success(output, json!({"ok":true,"data":identity}));
    })
    .await;
}

#[tokio::test]
async fn prop_contract_drift_whoami_uses_current_identity_columns() {
    for (user_id, org_id, role, is_admin) in [
        ("00000000-0000-4000-8000-000000000011", "00000000-0000-4000-8000-000000000101", "member", false),
        ("00000000-0000-4000-8000-000000000022", "00000000-0000-4000-8000-000000000202", "owner", true),
    ] {
        let identity = json!({
            "user_id":user_id,
            "org_id":org_id,
            "role":role,
            "isAdmin":is_admin,
            "protocolVersion":agentforge_core::ws_protocol::PROTOCOL_VERSION
        });
        for format in ["json", "table"] {
            let server = MockServer::start().await;
            let mut response = identity.clone();
            response["ok"] = json!(true);
            mock_get(&server, "/api/v1/me", 200, response).await;
            check(&server, &["whoami", "-o", format], Some("/api/v1/me"), |output| {
                if format == "json" {
                    assert_success(output, json!({"ok":true,"data":identity}));
                } else {
                    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
                    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
                    let text = std::str::from_utf8(&output.stdout).expect("UTF-8 identity table");
                    let mut lines = text.lines();
                    let headings: Vec<_> =
                        lines.next().expect("identity table headings").split_ascii_whitespace().collect();
                    let row: Vec<_> = lines.next().expect("one identity row").split_ascii_whitespace().collect();
                    assert_eq!(headings, ["USER", "ID", "ORGANIZATION", "ID", "ROLE"]);
                    assert_eq!(row, [user_id, org_id, role]);
                    assert_eq!(lines.next(), None);
                }
            })
            .await;
        }
    }
}

#[tokio::test]
async fn agents_list_json() {
    let server = MockServer::start().await;
    let agents = json!([
        {"id":"a","name":"alpha","cliTool":"claude","status":"idle"},
        {"id":"b","name":"beta","cliTool":"codex","status":"working"}
    ]);
    mock_get(&server, "/api/v1/agents", 200, json!({"ok":true,"agents":agents})).await;
    check(&server, &["agents", "list", "-o", "json"], Some("/api/v1/agents"), |output| {
        assert_success(output, json!({"ok":true,"data":agents,"pagination":{"total":2,"limit":50,"offset":0}}));
    })
    .await;
}

#[tokio::test]
async fn agents_get_json() {
    const ID: &str = "00000000-0000-4000-8000-000000000003";
    let server = MockServer::start().await;
    let route = format!("/api/v1/agents/{ID}");
    let agent = json!({"id":ID,"name":"xenon","cliTool":"claude","status":"idle"});
    mock_get(&server, &route, 200, json!({"ok":true,"agent":agent})).await;
    check(&server, &["agents", "get", ID, "-o", "json"], Some(&route), |output| {
        assert_success(output, json!({"ok":true,"data":agent}));
    })
    .await;
}

#[tokio::test]
async fn agents_get_not_found() {
    const ID: &str = "00000000-0000-4000-8000-000000000004";
    let server = MockServer::start().await;
    let route = format!("/api/v1/agents/{ID}");
    let message = "not found: agent";
    mock_get(&server, &route, 404, json!({"ok":false,"error":{"code":"NOT_FOUND","message":message}})).await;
    check(&server, &["agents", "get", ID, "-o", "json"], Some(&route), |output| {
        assert_error(output, 4, "NOT_FOUND", message);
    })
    .await;
}

#[tokio::test]
async fn events_list_json() {
    let server = MockServer::start().await;
    let events = json!([
        {"id":"e1","type":"tool_start","agentId":"a","timestamp":1776124800000_i64},
        {"id":"e2","type":"agent_idle","agentId":"a","timestamp":1776124801000_i64}
    ]);
    mock_get(&server, "/api/v1/events", 200, json!({"ok":true,"events":events})).await;
    check(&server, &["events", "list", "-o", "json"], Some("/api/v1/events"), |output| {
        assert_success(output, json!({"ok":true,"data":events,"pagination":{"total":2,"limit":50,"offset":0}}));
    })
    .await;
}

#[tokio::test]
async fn events_stats_json() {
    // Compatibility fixture: the CLI and OpenAPI still specify this path.
    // The Rust API router does not currently register it.
    let server = MockServer::start().await;
    let data = json!({"total":100,"by_type":{"tool_start":50,"agent_idle":50}});
    mock_get(&server, "/api/v1/events/stats", 200, json!({"ok":true,"data":data})).await;
    check(&server, &["events", "stats", "-o", "json"], Some("/api/v1/events/stats"), |output| {
        assert_success(output, json!({"ok":true,"data":data}));
    })
    .await;
}

#[tokio::test]
async fn groups_list_json() {
    let server = MockServer::start().await;
    let groups = json!([
        {"id":"g1","name":"core","description":"core team"},
        {"id":"g2","name":"infra","description":"infra team"}
    ]);
    mock_get(&server, "/api/v1/groups", 200, json!({"ok":true,"data":groups})).await;
    check(&server, &["groups", "list", "-o", "json"], Some("/api/v1/groups"), |output| {
        assert_success(output, json!({"ok":true,"data":groups,"pagination":{"total":2,"limit":50,"offset":0}}));
    })
    .await;
}

#[tokio::test]
async fn auth_status_no_creds_json() {
    let server = MockServer::start().await;
    check(&server, &["auth", "status", "-o", "json"], None, |output| {
        assert_success(output, json!({"ok":true,"data":{"authenticated":false}}));
    })
    .await;
}

#[tokio::test]
async fn version_offline() {
    let server = MockServer::start().await;
    mock_get(&server, "/api/health", 404, json!({"ok":false,"error":"NOT_FOUND","message":"health unavailable"})).await;
    check(&server, &["version", "-o", "json"], Some("/api/health"), |output| {
        assert_eq!(output.status.code(), Some(0));
        let body = json_output(&output.stdout);
        assert_eq!(body["ok"], true);
        assert_eq!(body["data"]["serverVersion"], "(unavailable)");
        for field in ["cliVersion", "commit", "buildDate"] {
            assert!(body["data"][field].as_str().is_some_and(|s| !s.is_empty()), "missing {field}");
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Server version: (unavailable:") && stderr.contains("health unavailable"), "{stderr}");
    })
    .await;
}

#[tokio::test]
async fn api_low_level_get_json() {
    let server = MockServer::start().await;
    let data = readiness();
    let mut response = data.clone();
    response["ok"] = json!(true);
    mock_get(&server, "/api/health", 200, response).await;
    check(&server, &["api", "/api/health", "-o", "json"], Some("/api/health"), |output| {
        assert_success(output, data);
    })
    .await;
}

#[tokio::test]
async fn unauthorized_exit_code_3() {
    let server = MockServer::start().await;
    let message = "missing or invalid token";
    mock_get(&server, "/api/v1/agents", 401, json!({"ok":false,"error":{"code":"UNAUTHORIZED","message":message}}))
        .await;
    check(&server, &["agents", "list"], Some("/api/v1/agents"), |output| {
        assert_eq!(output.status.code(), Some(3));
        assert!(output.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&output.stderr), format!("Error: {message} (UNAUTHORIZED)\n"));
    })
    .await;
}
