//! Central JetStream stream provisioning. Ensures every stream the backend
//! depends on exists with the shape this version expects. Idempotent via
//! `create_or_update_stream`.

use agentforge_core::credential_protocol::creds_subject_wildcard;
use agentforge_core::orchestration_protocol::{
    ORCHESTRATION_ASSIGNMENTS_STREAM, assign_subject_wildcard, result_subject_wildcard,
};
use agentforge_jobs::{EVENTS_STREAM, ORCHESTRATION_RESULTS_STREAM};
use anyhow::{Context, Result};
use async_nats::jetstream::{self, stream};
use std::time::Duration;

pub const CREDENTIALS_STREAM: &str = "CREDENTIALS";
pub const EVENTS_STREAM_SUBJECT: &str = "events.ingest.>";

pub async fn ensure(client: async_nats::Client) -> Result<()> {
    let js = jetstream::new(client);

    js.create_or_update_stream(stream::Config {
        name: EVENTS_STREAM.to_string(),
        subjects: vec![EVENTS_STREAM_SUBJECT.to_string()],
        retention: stream::RetentionPolicy::Limits,
        max_age: Duration::from_secs(24 * 60 * 60),
        storage: stream::StorageType::File,
        discard: stream::DiscardPolicy::Old,
        ..Default::default()
    })
    .await
    .context("create or update EVENTS stream")?;

    js.create_or_update_stream(stream::Config {
        name: CREDENTIALS_STREAM.to_string(),
        subjects: vec![creds_subject_wildcard()],
        retention: stream::RetentionPolicy::WorkQueue,
        max_age: Duration::from_secs(24 * 60 * 60),
        storage: stream::StorageType::File,
        max_messages_per_subject: 100,
        discard: stream::DiscardPolicy::Old,
        ..Default::default()
    })
    .await
    .context("create or update CREDENTIALS stream")?;

    js.create_or_update_stream(stream::Config {
        name: ORCHESTRATION_ASSIGNMENTS_STREAM.to_string(),
        subjects: vec![assign_subject_wildcard()],
        retention: stream::RetentionPolicy::WorkQueue,
        max_age: Duration::from_secs(24 * 60 * 60),
        storage: stream::StorageType::File,
        max_messages_per_subject: 1_000,
        discard: stream::DiscardPolicy::Old,
        ..Default::default()
    })
    .await
    .context("create or update ORCHESTRATION_ASSIGNMENTS stream")?;

    js.create_or_update_stream(stream::Config {
        name: ORCHESTRATION_RESULTS_STREAM.to_string(),
        subjects: vec![result_subject_wildcard()],
        retention: stream::RetentionPolicy::WorkQueue,
        max_age: Duration::from_secs(24 * 60 * 60),
        storage: stream::StorageType::File,
        max_messages_per_subject: 1_000,
        discard: stream::DiscardPolicy::Old,
        ..Default::default()
    })
    .await
    .context("create or update ORCHESTRATION_RESULTS stream")?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_stream_name_is_stable() {
        assert_eq!(CREDENTIALS_STREAM, "CREDENTIALS");
    }

    #[test]
    fn events_stream_name_is_stable() {
        assert_eq!(EVENTS_STREAM, "EVENTS");
        assert_eq!(agentforge_jobs::EVENTS_FILTER, "events.>");
        assert_eq!(EVENTS_STREAM_SUBJECT, "events.ingest.>");
    }

    #[tokio::test]
    async fn prop_contract_drift_events_boot_preserves_stream_and_sequence() {
        let url =
            std::env::var("NATS_BOOT_TEST_URL").expect("set NATS_BOOT_TEST_URL to a fresh disposable JetStream broker");
        let client = async_nats::connect(url).await.expect("connect to disposable JetStream broker");
        let js = jetstream::new(client.clone());
        assert_eq!(
            js.query_account().await.expect("inspect test broker").streams,
            0,
            "NATS_BOOT_TEST_URL must point to a fresh broker"
        );

        let messages = [
            ("events.ingest.agent-a", b"first".as_slice()),
            ("events.ingest.agent-a", b"second".as_slice()),
            ("events.ingest.agent-b", b"third".as_slice()),
        ];
        for (index, next) in messages.iter().map(Some).chain([None]).enumerate() {
            ensure(client.clone()).await.expect("ensure startup streams");
            let mut events = js.get_stream("EVENTS").await.expect("open EVENTS");
            let info = events.info().await.expect("read EVENTS config and state");
            assert_eq!(info.config.subjects, ["events.ingest.>"]);
            assert_eq!(info.config.retention, stream::RetentionPolicy::Limits);
            assert_eq!(info.config.storage, stream::StorageType::File);
            assert_eq!(info.config.max_age, Duration::from_secs(86_400));
            assert_eq!(info.config.discard, stream::DiscardPolicy::Old);
            assert_eq!(info.config.max_messages_per_subject, -1);
            let count = index as u64;
            assert_eq!(info.state.messages, count);
            assert_eq!(info.state.last_sequence, count);
            for (stored_index, (stored_subject, stored_payload)) in messages[..index].iter().enumerate() {
                let seq = stored_index as u64 + 1;
                let message = events.get_raw_message(seq).await.expect("read preserved event");
                assert_eq!(message.sequence, seq);
                assert_eq!(message.subject.as_str(), *stored_subject);
                assert_eq!(message.payload.as_ref(), *stored_payload);
            }

            if let Some((subject, payload)) = next {
                let ack = js
                    .publish(*subject, (*payload).into())
                    .await
                    .expect("send test event")
                    .await
                    .expect("EVENTS acknowledges test event");
                assert_eq!(ack.stream, "EVENTS");
                assert_eq!(ack.sequence, count + 1);
            }
        }

        // JetStream cannot convert storage types in place.
        js.delete_stream("EVENTS").await.expect("remove disposable test stream");
        js.create_stream(stream::Config {
            name: "EVENTS".to_string(),
            subjects: vec!["events.ingest.>".to_string()],
            storage: stream::StorageType::Memory,
            ..Default::default()
        })
        .await
        .expect("seed incompatible storage type");
        let error = ensure(client).await.expect_err("cannot repair storage type");
        assert_eq!(error.to_string(), "create or update EVENTS stream");
        let mut events = js.get_stream("EVENTS").await.expect("incompatible stream survived");
        assert_eq!(events.info().await.expect("read existing storage").config.storage, stream::StorageType::Memory);
    }

    #[test]
    fn orchestration_results_stream_name_is_stable() {
        assert_eq!(ORCHESTRATION_RESULTS_STREAM, "ORCHESTRATION_RESULTS");
    }

    #[test]
    fn orchestration_assignments_stream_name_is_stable() {
        assert_eq!(ORCHESTRATION_ASSIGNMENTS_STREAM, "ORCHESTRATION_ASSIGNMENTS");
    }
}
