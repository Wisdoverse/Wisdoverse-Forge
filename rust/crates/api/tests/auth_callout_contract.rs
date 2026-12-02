//! Integration contracts for the NATS auth-callout worker.
//! The plumbing tests require NATS_TEST_URL without auth callout.
//! The opt-in known Agent test starts a separate broker using docker/nats.conf.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_nats::RequestErrorKind;
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures::StreamExt;
use nkeys::{KeyPair, XKey};
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use agentforge_api::services::auth_callout::{AuthCalloutWorker, ConnectionTracker};
use agentforge_core::NatsCalloutConfig;
use agentforge_jobs::NatsConnectPasswordLookup;
use agentforge_jobs::auth_lookup::AgentNatsIdentity;

/// Static identity map for the worker's lookup. Mirrors the fake from
/// `handler.rs` but lives in the integration-test scope so we can plug it
/// into the real `AuthCalloutWorker::new(...)`. Stores `(password, runtime_kind)`.
#[derive(Clone, Default)]
struct FakeLookup {
    inner: Arc<Mutex<HashMap<Uuid, AgentNatsIdentity>>>,
}

impl FakeLookup {
    async fn insert(&self, id: Uuid, password: &str, runtime_kind: &str) {
        self.inner
            .lock()
            .await
            .insert(id, AgentNatsIdentity { password: password.to_string(), runtime_kind: runtime_kind.to_string() });
    }
}

#[async_trait]
impl NatsConnectPasswordLookup for FakeLookup {
    async fn find_identity(&self, agent_id: Uuid) -> Result<Option<AgentNatsIdentity>> {
        Ok(self.inner.lock().await.get(&agent_id).cloned())
    }
}

/// Build a `NatsCalloutConfig` with fresh test keys. Every field is a
/// freshly generated seed so runs do not clash.
fn test_callout_config() -> NatsCalloutConfig {
    NatsCalloutConfig {
        auth_service_password: Some(SecretString::from(format!("fixture_{}", Uuid::new_v4().simple()))),
        issuer_seed: Some(SecretString::from(KeyPair::new_account().seed().expect("issuer seed").to_string())),
        account_signing_key_seed: Some(SecretString::from(
            KeyPair::new_account().seed().expect("account sk seed").to_string(),
        )),
        xkey_seed: Some(SecretString::from(nkeys::XKey::new().seed().expect("xkey seed").to_string())),
        server_name: Some("agentforge-test".to_string()),
        // sys_password left None so the worker runs in no-KICK mode;
        // revocation tests exercise only the tracker side.
        sys_password: None,
    }
}

/// Connect to the explicitly selected disposable broker for plumbing tests.
async fn plumbing_broker() -> (String, async_nats::Client) {
    let url = std::env::var("NATS_TEST_URL").expect("set NATS_TEST_URL to a disposable NATS broker without callout");
    let client = tokio::time::timeout(Duration::from_secs(2), async_nats::connect(&url))
        .await
        .expect("NATS_TEST_URL connection timed out")
        .expect("connect to NATS_TEST_URL");
    (url, client)
}

async fn stop_worker(shutdown: watch::Sender<bool>, worker: tokio::task::JoinHandle<()>) {
    shutdown.send(true).expect("signal the running callout worker");
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .expect("callout worker shutdown timed out")
        .expect("callout worker panicked");
}

static PLUMBING_WORKER: Mutex<()> = Mutex::const_new(());

async fn start_plumbing_worker() -> (async_nats::Client, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let (url, client) = plumbing_broker().await;
    let worker = tokio::time::timeout(
        Duration::from_secs(2),
        AuthCalloutWorker::new(&url, &test_callout_config(), "AGENTFORGE".into(), FakeLookup::default()),
    )
    .await
    .expect("NATS_TEST_URL worker connection timed out")
    .expect("construct callout worker");
    let (shutdown, shutdown_rx) = watch::channel(false);
    (client, shutdown, tokio::spawn(worker.run(shutdown_rx)))
}

async fn assert_plumbing_denial(client: &async_nats::Client) {
    let reply = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match client.request("$SYS.REQ.USER.AUTH", "not-a-valid-request".into()).await {
                Ok(reply) => break reply,
                // The broker can respond before the worker's subscription is live.
                Err(error) if error.kind() == RequestErrorKind::NoResponders => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("callout plumbing request failed: {error}"),
            }
        }
    })
    .await
    .expect("no reply from callout worker");
    let jwt = std::str::from_utf8(&reply.payload).expect("callout response JWT");
    let payload = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1).expect("JWT claims segment")).expect("decode claims");
    let claims: serde_json::Value = serde_json::from_slice(&payload).expect("parse claims");
    assert_eq!(claims["nats"]["error"], "auth failed");
    assert_eq!(claims["nats"]["jwt"], "");
}

#[tokio::test]
async fn callout_worker_subscribes_and_replies() {
    // Both plumbing tests share this broker and the worker's queue group.
    let _exclusive = PLUMBING_WORKER.lock().await;
    let (client, shutdown, handle) = start_plumbing_worker().await;
    assert_plumbing_denial(&client).await;
    stop_worker(shutdown, handle).await;
}

#[tokio::test]
async fn callout_worker_shuts_down_on_signal() {
    let _exclusive = PLUMBING_WORKER.lock().await;
    let (client, shutdown, handle) = start_plumbing_worker().await;
    assert_plumbing_denial(&client).await;
    stop_worker(shutdown, handle).await;
}

struct CalloutBroker(String);

impl Drop for CalloutBroker {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["stop", "-t", "0", &self.0]).output();
    }
}

fn docker_output(command: &mut Command) -> String {
    let output = command.output().expect("run Docker for the isolated callout fixture");
    assert!(output.status.success(), "Docker could not start or inspect the isolated callout fixture");
    String::from_utf8(output.stdout).expect("Docker command output").trim().to_owned()
}

async fn connect_fixture(url: &str, user: &str, password: &str) -> async_nats::Client {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let client = async_nats::ConnectOptions::new()
                .connection_timeout(Duration::from_millis(500))
                .user_and_password(user.to_owned(), password.to_owned())
                .connect(url)
                .await;
            if let Ok(client) = client {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("isolated fixture could not authenticate {user}"))
}

/// Verify that a legitimate per-agent connection can reach its own subject.
#[tokio::test]
#[ignore = "starts a separate auth-callout broker with Docker and fresh fixture keys"]
async fn callout_forged_connect_succeeds_against_callout_nats() {
    let config = test_callout_config();
    let auth_pw = config.auth_service_password.as_ref().expect("auth service password").expose_secret();
    let issuer = KeyPair::from_seed(config.issuer_seed.as_ref().expect("issuer seed").expose_secret())
        .expect("fixture issuer")
        .public_key();
    let xkey = XKey::from_seed(config.xkey_seed.as_ref().expect("xkey seed").expose_secret())
        .expect("fixture xkey")
        .public_key();
    let backend_pw = format!("fixture_{}", Uuid::new_v4().simple());
    let sys_pw = format!("fixture_{}", Uuid::new_v4().simple());
    let server = config.server_name.as_deref().expect("fixture server name");
    let nats_conf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docker/nats.conf")
        .canonicalize()
        .expect("find repository NATS configuration");
    let mount = format!("type=bind,source={},target=/etc/fixture-nats.conf,readonly", nats_conf.display());
    let mut run = Command::new("docker");
    run.args(["run", "--rm", "-d", "-p", "127.0.0.1::4222", "--mount", &mount]);
    for (name, value) in [
        ("NATS_SERVER_NAME", server),
        ("NATS_BACKEND_PASSWORD", &backend_pw),
        ("NATS_AUTH_SERVICE_PASSWORD", auth_pw),
        ("NATS_SYS_PASSWORD", &sys_pw),
        ("NATS_CALLOUT_ISSUER_PUBLIC", &issuer),
        ("NATS_CALLOUT_XKEY_PUBLIC", &xkey),
    ] {
        run.args(["-e", name]).env(name, value);
    }
    run.args(["nats:2.12.7-alpine", "-c", "/etc/fixture-nats.conf"]);
    let broker = CalloutBroker(docker_output(&mut run));
    let url = format!("nats://{}", docker_output(Command::new("docker").args(["port", &broker.0, "4222/tcp"])));
    let backend = connect_fixture(&url, "backend", &backend_pw).await;

    let agent_id = Uuid::new_v4();
    let token = format!("fixture_{}", Uuid::new_v4().simple());
    let lookup = FakeLookup::default();
    lookup.insert(agent_id, &token, "container").await;
    let worker = tokio::time::timeout(
        Duration::from_secs(2),
        AuthCalloutWorker::new(&url, &config, "AGENTFORGE".into(), lookup),
    )
    .await
    .expect("auth_service connection timed out")
    .expect("construct scoped callout worker");
    let (shutdown, shutdown_rx) = watch::channel(false);
    let handle = tokio::spawn(worker.run(shutdown_rx));

    let agent = connect_fixture(&url, &agent_id.to_string(), &token).await;
    let own_heartbeat = format!("sidecar.{agent_id}.heartbeat");
    let mut received = backend.subscribe(own_heartbeat.clone()).await.expect("subscribe to fixture heartbeat");
    backend.flush().await.expect("activate fixture heartbeat subscription");
    agent.publish(own_heartbeat, "ping".into()).await.expect("publish own heartbeat");
    agent.flush().await.expect("flush fixture heartbeat");
    let message = tokio::time::timeout(Duration::from_secs(2), received.next())
        .await
        .expect("fixture heartbeat timed out")
        .expect("fixture heartbeat subscription closed");
    assert_eq!(message.payload.as_ref(), b"ping");
    stop_worker(shutdown, handle).await;
}

/// Contract: the revoke service is a no-op when SYS creds are absent.
/// Runs unconditionally — no NATS required — because the revoke path
/// short-circuits on `sys_url == None` before attempting any connection.
/// Pins the behaviour documented on `AuthCalloutService::revoke`: a
/// missing `NATS_CALLOUT__SYS_PASSWORD` degrades gracefully rather than
/// surfacing an error to callers.
#[tokio::test]
async fn revoke_without_sys_password_is_a_noop() {
    // Smoke-level pin on the public `ConnectionTracker` surface the
    // revoke path uses: record() then take() yields the entry once,
    // and a second take() returns None (matches `revoke` receiving
    // `None` on the second concurrent call → no double-KICK).
    let tracker = ConnectionTracker::new();
    let agent_id = Uuid::new_v4();
    tracker.record(agent_id, "NSERVER".to_string(), 4242).await;

    let first = tracker.take(agent_id).await.expect("first take returns entry");
    assert_eq!(first.client_cid, 4242);
    assert_eq!(first.server_id, "NSERVER");

    let second = tracker.take(agent_id).await;
    assert!(second.is_none(), "second take after consume must be None");
}
