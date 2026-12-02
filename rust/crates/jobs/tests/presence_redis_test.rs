//! Integration coverage for the ADR 0008 Phase 2 Redis presence backend.
//!
//! Set `REDIS_TEST_URL` to an isolated Redis instance and run this binary with
//! `-- --ignored`. CI supplies Redis and runs all five tests explicitly.

use std::sync::Arc;
use std::time::Duration;

use agentforge_infra::RedisClient;
use agentforge_jobs::{PresenceBackend, RedisRecord};
use tokio::sync::RwLock;
use uuid::Uuid;

async fn backend(ttl: Duration) -> PresenceBackend {
    let url = std::env::var("REDIS_TEST_URL").expect("set REDIS_TEST_URL to an isolated Redis instance");
    let client = RedisClient::connect(Some(&url)).await;
    assert!(client.is_connected(), "cannot connect to test Redis");
    PresenceBackend::new(Some(Arc::new(RwLock::new(client))), true, ttl)
}

#[tokio::test]
#[ignore = "requires isolated Redis at REDIS_TEST_URL"]
async fn record_distinguishes_first_beat_from_steady_state() {
    let backend = backend(Duration::from_secs(30)).await;
    assert!(backend.redis_enabled());
    let agent = Uuid::new_v4();

    // First beat: key absent -> Transition (caller does the PG status write).
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::Transition);
    // Second beat: same fingerprint, key present -> SteadyState (zero PostgreSQL).
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::SteadyState);
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::SteadyState);
    // A successful Redis op clears any fallback grace.
    assert!(!backend.pg_sweep_within_grace());
}

#[tokio::test]
#[ignore = "requires isolated Redis at REDIS_TEST_URL"]
async fn changed_capabilities_force_a_transition() {
    let backend = backend(Duration::from_secs(30)).await;
    let agent = Uuid::new_v4();

    // Steady-state on an old capability set.
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::Transition);
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::SteadyState);
    // A rolling-deploy restart that now advertises `image_input` changes the
    // fingerprint, so even though the presence key still exists it must be a
    // Transition — forcing the PG capability write instead of being suppressed.
    assert_eq!(
        backend.record(agent, "claude,image_input").await,
        RedisRecord::Transition,
        "a changed capability fingerprint must force the PostgreSQL write"
    );
    // The new fingerprint is now the steady-state baseline.
    assert_eq!(backend.record(agent, "claude,image_input").await, RedisRecord::SteadyState);
}

#[tokio::test]
#[ignore = "requires isolated Redis at REDIS_TEST_URL"]
async fn dead_agents_reports_only_expired_keys() {
    // Short TTL so the key expires within the test.
    let backend = backend(Duration::from_secs(1)).await;
    let live = Uuid::new_v4();
    let never_seen = Uuid::new_v4();

    backend.record(live, "claude").await; // sets live's key with a 1s TTL

    // Immediately: live is present, never_seen is absent (dead).
    let dead = backend.dead_agents(&[live, never_seen]).await.expect("redis available");
    assert!(!dead.contains(&live), "a just-recorded agent is live");
    assert!(dead.contains(&never_seen), "an agent with no key is dead");

    // After the TTL elapses, live expires and is reported dead.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let dead = backend.dead_agents(&[live]).await.expect("redis available");
    assert!(dead.contains(&live), "an expired key means offline");
}

#[tokio::test]
#[ignore = "requires isolated Redis at REDIS_TEST_URL"]
async fn forget_clears_a_stray_key_so_the_next_beat_retries() {
    let backend = backend(Duration::from_secs(30)).await;
    let agent = Uuid::new_v4();

    // First beat sets the key (Transition). Simulate the "no agent row" path by
    // forgetting it; the agent must then look absent again so the PG write retries.
    assert_eq!(backend.record(agent, "claude").await, RedisRecord::Transition);
    backend.forget(agent).await;
    assert_eq!(
        backend.record(agent, "claude").await,
        RedisRecord::Transition,
        "after forget the next beat is a transition again, not a suppressed steady-state"
    );
}

#[tokio::test]
#[ignore = "requires isolated Redis at REDIS_TEST_URL"]
async fn empty_candidate_set_is_handled() {
    let backend = backend(Duration::from_secs(30)).await;
    assert_eq!(backend.dead_agents(&[]).await, Some(Vec::new()));
}
