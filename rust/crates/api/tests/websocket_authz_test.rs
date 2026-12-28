//! WebSocket authorization uses live membership before forwarding and after upgrade.

use agentforge_api::test_support::app_state_with_mock_provider;
use sqlx::PgPool;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

async fn advance_authorization_interval() {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(25)).await;
    tokio::time::resume();
}

#[sqlx::test(migrations = "../db/migrations")]
async fn revoked_websocket_reconnect_is_denied_and_open_connection_closes(pool: PgPool) {
    let org = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Test', $2)")
        .bind(org)
        .bind(format!("ws-{org}"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'dev@example.com')")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'owner')")
        .bind(org)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let state = app_state_with_mock_provider(pool.clone(), "mock", "hello").await;
    let token = state.jwt.create_token(user, org, "owner").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, agentforge_api::router::create_router(state)).await.unwrap();
    });
    let client = reqwest::Client::new();
    let upgrade = || {
        client
            .get(format!("http://{address}/ws?token={token}"))
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
    };
    let response = upgrade().send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::SWITCHING_PROTOCOLS);
    let mut connection = response.upgrade().await.unwrap();
    // Wait for the initial degraded-NATS frame, proving the upgraded handler
    // has finished its initial authorization check before withdrawing access.
    let mut initial = [0u8; 1024];
    let received = tokio::time::timeout(Duration::from_secs(5), connection.read(&mut initial)).await.unwrap().unwrap();
    assert!(received > 0);
    sqlx::query("DELETE FROM organization_members WHERE organization_id = $1 AND user_id = $2")
        .bind(org)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let denied = upgrade().send().await.unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::UNAUTHORIZED);
    advance_authorization_interval().await;
    let mut remaining = Vec::new();
    tokio::time::timeout(Duration::from_secs(7), connection.read_to_end(&mut remaining))
        .await
        .expect("withdrawn membership must close an established WebSocket")
        .unwrap();
    server.abort();
}

async fn upgrade(address: std::net::SocketAddr, token: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("http://{address}/ws?token={token}"))
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await
        .unwrap()
}

/// #1394 end to end through the real gateway and refresh route: removing the
/// user from the session's team closes the open connection and refuses a
/// reconnect with the stale token; a refresh drops only the team, and the
/// narrower token is accepted.
#[sqlx::test(migrations = "../db/migrations")]
async fn team_removal_closes_websocket_and_refresh_reconnects_without_team(pool: PgPool) {
    let [org, user, workspace, team] = std::array::from_fn(|_| Uuid::new_v4());
    for (sql, ids) in [
        ("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Test', $1::text)", vec![org]),
        ("INSERT INTO users (id, email) VALUES ($1, $1::text || '@example.com')", vec![user]),
        (
            "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')",
            vec![org, user],
        ),
        ("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $2, 'Main')", vec![workspace, org]),
        ("INSERT INTO teams (id, organization_id, name, slug) VALUES ($1, $2, 'T', $1::text)", vec![team, org]),
        ("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'maintainer')", vec![team, user]),
    ] {
        let mut query = sqlx::query(sql);
        for id in ids {
            query = query.bind(id);
        }
        query.execute(&pool).await.unwrap();
    }
    let state = app_state_with_mock_provider(pool.clone(), "mock", "hello").await;
    let jwt = state.jwt.clone();
    let token = jwt.create_token_with_axes(user, org, "member", Some(workspace), Some(team), None).unwrap();
    let refresh = jwt
        .create_refresh_token_with_axes_and_expiry(user, org, "member", Some(workspace), Some(team), None, 3600)
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, agentforge_api::router::create_router(state)).await.unwrap();
    });

    let response = upgrade(address, &token).await;
    assert_eq!(response.status(), reqwest::StatusCode::SWITCHING_PROTOCOLS);
    let mut connection = response.upgrade().await.unwrap();
    let mut initial = [0u8; 1024];
    let received = tokio::time::timeout(Duration::from_secs(5), connection.read(&mut initial)).await.unwrap().unwrap();
    assert!(received > 0);

    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(upgrade(address, &token).await.status(), reqwest::StatusCode::UNAUTHORIZED);
    advance_authorization_interval().await;
    let mut remaining = Vec::new();
    tokio::time::timeout(Duration::from_secs(7), connection.read_to_end(&mut remaining))
        .await
        .expect("losing the team must close the established WebSocket within one check")
        .unwrap();

    let refreshed = reqwest::Client::new()
        .post(format!("http://{address}/api/v1/auth/refresh"))
        .header("cookie", format!("af_rt={refresh}"))
        .send()
        .await
        .unwrap();
    assert_eq!(refreshed.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&refreshed.bytes().await.unwrap()).unwrap();
    let narrower = body["tokens"]["accessToken"].as_str().expect("refresh returns an access token").to_string();
    let claims = jwt.verify_token(&narrower).unwrap();
    assert_eq!((claims.workspace_id, claims.team_id), (Some(workspace), None), "refresh must drop only the lost team");
    assert_eq!(upgrade(address, &narrower).await.status(), reqwest::StatusCode::SWITCHING_PROTOCOLS);
    server.abort();
}
