use agentforge_api::test_support::{seed_provider_agent, test_app_with_mock_provider};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn post(app: &Router, path: &str, jwt: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("authorization", format!("Bearer {jwt}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn issue(app: &Router, path: &str, jwt: &str, email: &str, role: &str) -> String {
    let (status, body) = post(app, path, jwt, json!({ "email": email, "role": role })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pending"], true);
    let (_, token) = body["inviteUrl"].as_str().unwrap().rsplit_once("?invite=").unwrap();
    format!("/api/v1/invites/{token}/redeem")
}

#[sqlx::test(migrations = "../db/migrations")]
async fn invite_routes_reissue_and_claim_atomically(pool: PgPool) {
    let manager = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let invitee = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let other_manager = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let team = Uuid::new_v4();
    let other_team = Uuid::new_v4();
    for (team_id, org_id) in [(team, manager.org_id), (other_team, other_manager.org_id)] {
        sqlx::query("INSERT INTO teams (id, organization_id, name, slug) VALUES ($1, $2, 'Team', 'team')")
            .bind(team_id)
            .bind(org_id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(invitee.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let app = test_app_with_mock_provider(pool.clone(), "openai", "unused").await;
    let issue_path = format!("/api/v1/orgs/{}/teams/{team}/invites", manager.org_id);
    let first = issue(&app, &issue_path, &manager.jwt, &email, "member").await;
    let other_issue_path = format!("/api/v1/orgs/{}/teams/{other_team}/invites", other_manager.org_id);
    issue(&app, &other_issue_path, &other_manager.jwt, &email, "member").await;
    let other_snapshot = || {
        sqlx::query_as::<_, (Uuid, Uuid, String, String, bool)>(
            "SELECT id, organization_id, token_hash, role, accepted_at IS NULL
             FROM team_invites WHERE team_id = $1 AND email = $2",
        )
        .bind(other_team)
        .bind(&email)
        .fetch_one(&pool)
    };
    let other_before = other_snapshot().await.unwrap();
    assert_eq!(other_before.1, other_manager.org_id.as_uuid());
    assert!(other_before.4);

    let pending = || {
        sqlx::query_as::<_, (Uuid, bool)>("SELECT id, accepted_at IS NULL FROM team_invites WHERE team_id = $1")
            .bind(team)
            .fetch_one(&pool)
    };
    let (invite_id, _) = pending().await.unwrap();
    sqlx::query("UPDATE team_invites SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
        .bind(invite_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(post(&app, &first, &invitee.jwt, Value::Null).await.0, StatusCode::BAD_REQUEST);

    let latest = issue(&app, &issue_path, &manager.jwt, &email, "maintainer").await;
    assert_ne!(first, latest);
    assert_eq!(pending().await.unwrap(), (invite_id, true));
    assert_eq!(post(&app, &first, &invitee.jwt, Value::Null).await.0, StatusCode::BAD_REQUEST);

    sqlx::query("ALTER TABLE team_members ADD CONSTRAINT fixture_disallow_maintainer CHECK (role <> 'maintainer')")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(post(&app, &latest, &invitee.jwt, Value::Null).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(pending().await.unwrap(), (invite_id, true));
    let balances = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT (SELECT COUNT(*) FROM organization_members WHERE organization_id = $1 AND user_id = $2),
                    (SELECT COUNT(*) FROM team_members WHERE team_id = $3 AND user_id = $2)",
        )
        .bind(manager.org_id)
        .bind(invitee.user_id)
        .bind(team)
        .fetch_one(&pool)
    };
    assert_eq!(balances().await.unwrap(), (0, 0));
    sqlx::query("ALTER TABLE team_members DROP CONSTRAINT fixture_disallow_maintainer").execute(&pool).await.unwrap();

    sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(manager.org_id)
        .bind(invitee.user_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team)
        .bind(invitee.user_id)
        .execute(&pool)
        .await
        .unwrap();

    let (a, b) =
        tokio::join!(post(&app, &latest, &invitee.jwt, Value::Null), post(&app, &latest, &invitee.jwt, Value::Null),);
    let (winner, loser) = if a.0 == StatusCode::OK { (a, b) } else { (b, a) };
    assert_eq!(winner, (StatusCode::OK, json!({ "ok": true, "orgId": manager.org_id, "teamId": team })));
    assert_eq!(loser.0, StatusCode::BAD_REQUEST);
    assert_eq!(pending().await.unwrap(), (invite_id, false));
    assert_eq!(balances().await.unwrap(), (1, 1));
    let roles: (String, String) = sqlx::query_as(
        "SELECT om.role, tm.role FROM organization_members om CROSS JOIN team_members tm
         WHERE om.organization_id = $1 AND om.user_id = $2 AND tm.team_id = $3 AND tm.user_id = $2",
    )
    .bind(manager.org_id)
    .bind(invitee.user_id)
    .bind(team)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(roles, ("admin".into(), "maintainer".into()));
    assert_eq!(other_snapshot().await.unwrap(), other_before);
    let unrelated_memberships: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM organization_members WHERE organization_id = $1 AND user_id = $2),
                (SELECT COUNT(*) FROM team_members WHERE team_id = $3 AND user_id = $2)",
    )
    .bind(other_manager.org_id)
    .bind(invitee.user_id)
    .bind(other_team)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unrelated_memberships, (0, 0));

    let newcomer = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(newcomer.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let first_time = issue(&app, &issue_path, &manager.jwt, &email, "member").await;
    assert_eq!(
        post(&app, &first_time, &newcomer.jwt, Value::Null).await,
        (StatusCode::OK, json!({ "ok": true, "orgId": manager.org_id, "teamId": team }))
    );
    let newcomer_roles: (String, String) = sqlx::query_as(
        "SELECT om.role, tm.role FROM organization_members om CROSS JOIN team_members tm
         WHERE om.organization_id = $1 AND om.user_id = $2 AND tm.team_id = $3 AND tm.user_id = $2",
    )
    .bind(manager.org_id)
    .bind(newcomer.user_id)
    .bind(team)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(newcomer_roles, ("member".into(), "member".into()));
}
