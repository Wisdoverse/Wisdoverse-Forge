use std::time::Duration;

use agentforge_infra::nats::connect_nats;

/// Connect only to an explicitly selected disposable JetStream broker.
pub async fn connect() -> async_nats::Client {
    let url =
        std::env::var("NATS_TEST_URL").unwrap_or_else(|_| panic!("set NATS_TEST_URL to a disposable JetStream broker"));
    tokio::time::timeout(Duration::from_secs(5), async {
        let client = connect_nats(&url).await.unwrap_or_else(|_| panic!("cannot connect to NATS_TEST_URL"));
        async_nats::jetstream::new(client.clone())
            .query_account()
            .await
            .unwrap_or_else(|_| panic!("NATS_TEST_URL must enable JetStream"));
        client
    })
    .await
    .expect("timed out connecting to JetStream at NATS_TEST_URL")
}
