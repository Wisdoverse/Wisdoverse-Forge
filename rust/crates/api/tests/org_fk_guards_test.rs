//! Tenant-isolation tests for org-scoped FK guards (#887 F013/F017).
//!
//! A member of one org must not be able to create rows that reference another
//! org's agent or a foreign-org user. The referenced agent/user exists globally
//! (so the raw FK is satisfied), but it belongs to a different org — the guard
//! enforces the org boundary as a write-time invariant.
//!
//! - F017: event ingest with a foreign-org agent_id is rejected (NotFound).
//! - F013b: participant register with a foreign-org agent_id is rejected.
//! - F013a: adding a foreign-org user as a collaborator is rejected.

use agentforge_api::domain::agent::NewAgent;
use agentforge_api::repositories::agent::{AgentRepository, EventRepository};
use agentforge_api::repositories::orchestration::ParticipantRepository;
use agentforge_core::{AgentId, CliToolKind, ErrorKind, TenantScope};
use sqlx::PgPool;
use uuid::Uuid;

async fn seed_org(pool: &PgPool) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(org_id)
        .bind(format!("Org {org_id}"))
        .bind(format!("org-{org_id}"))
        .execute(pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed workspace");
    org_id
}

/// Seed a user that is a member of `org_id`.
async fn seed_member(pool: &PgPool, org_id: Uuid) -> Uuid {
    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind(format!("u-{user_id}@example.com"))
        .execute(pool)
        .await
        .expect("seed user");
    sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(org_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed membership");
    user_id
}

fn scope(org: Uuid, user: Uuid) -> TenantScope {
    agentforge_api::test_support::tenant_scope_for_ids(org, user)
}

async fn seed_agent(repo: &AgentRepository, owner_scope: &TenantScope, workspace_id: Uuid, name: &str) -> AgentId {
    let new_agent =
        NewAgent::container(owner_scope, CliToolKind::Claude, Some(name), None, None, workspace_id, None, None)
            .expect("build NewAgent");
    AgentId::from(repo.create_aggregate(owner_scope, new_agent).await.expect("create agent"))
}

// ---------------------------------------------------------------------------
// F017 — event ingest
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn event_ingest_rejects_foreign_org_agent(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let org_b = seed_org(&pool).await;
    let owner_b = seed_member(&pool, org_b).await;

    let repo = AgentRepository::new(pool.clone());
    let agent_b = seed_agent(&repo, &scope(org_b, owner_b), org_b, "agent-b").await;

    let events = EventRepository::new(pool.clone());
    let err = events
        .insert(&scope(org_a, owner_a), agent_b, "session_start", serde_json::json!({}), None)
        .await
        .expect_err("foreign-org agent event must be rejected");
    assert!(matches!(err.kind, ErrorKind::NotFound(_)), "got: {:?}", err.kind);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn event_ingest_accepts_own_agent(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let repo = AgentRepository::new(pool.clone());
    let scope_a = scope(org_a, owner_a);
    let agent_a = seed_agent(&repo, &scope_a, org_a, "agent-a").await;

    let events = EventRepository::new(pool.clone());
    events.insert(&scope_a, agent_a, "session_start", serde_json::json!({}), None).await.expect("own agent event ok");
}

// ---------------------------------------------------------------------------
// F013b — participant register
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn participant_register_rejects_foreign_org_agent(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let org_b = seed_org(&pool).await;
    let owner_b = seed_member(&pool, org_b).await;

    let repo = AgentRepository::new(pool.clone());
    let agent_b = seed_agent(&repo, &scope(org_b, owner_b), org_b, "agent-b").await;

    let participants = ParticipantRepository::new(pool.clone());
    let err = participants
        .register(&scope(org_a, owner_a), agent_b, "p", &[])
        .await
        .expect_err("foreign-org agent participant must be rejected");
    assert!(matches!(err.kind, ErrorKind::NotFound(_)), "got: {:?}", err.kind);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn participant_register_accepts_own_agent(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let repo = AgentRepository::new(pool.clone());
    let scope_a = scope(org_a, owner_a);
    let agent_a = seed_agent(&repo, &scope_a, org_a, "agent-a").await;

    let participants = ParticipantRepository::new(pool.clone());
    participants.register(&scope_a, agent_a, "p", &["chat".to_string()]).await.expect("own agent register ok");
}

// ---------------------------------------------------------------------------
// F013a — collaborator membership
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn add_collaborator_rejects_foreign_org_user(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let org_b = seed_org(&pool).await;
    let foreign_user = seed_member(&pool, org_b).await; // member of B, NOT A

    let repo = AgentRepository::new(pool.clone());
    let scope_a = scope(org_a, owner_a);
    let agent_a = seed_agent(&repo, &scope_a, org_a, "agent-a").await;

    let err = repo
        .add_collaborator(&scope_a, agent_a, foreign_user, "view")
        .await
        .expect_err("foreign-org user must not become a collaborator");
    assert!(matches!(err.kind, ErrorKind::NotFound(_)), "got: {:?}", err.kind);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn add_collaborator_accepts_org_member(pool: PgPool) {
    let org_a = seed_org(&pool).await;
    let owner_a = seed_member(&pool, org_a).await;
    let local_member = seed_member(&pool, org_a).await;

    let repo = AgentRepository::new(pool.clone());
    let scope_a = scope(org_a, owner_a);
    let agent_a = seed_agent(&repo, &scope_a, org_a, "agent-a").await;

    let collab = repo.add_collaborator(&scope_a, agent_a, local_member, "view").await.expect("org member add ok");
    assert_eq!(collab.user_id.as_uuid(), local_member);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn prop_agent_retirement_rejects_late_events_and_registrations(pool: PgPool) {
    let org = seed_org(&pool).await;
    let scope = scope(org, seed_member(&pool, org).await);
    let agents = AgentRepository::new(pool.clone());
    let events = EventRepository::new(pool.clone());
    let participants = ParticipantRepository::new(pool);

    for (retired_index, survivor_index) in [(0, 1), (1, 0)] {
        let mut registrations = Vec::new();
        for (name, capability) in [("agent-a", "chat"), ("agent-b", "review")] {
            let agent = seed_agent(&agents, &scope, org, name).await;
            let event = events
                .insert(&scope, agent, "session_start", serde_json::json!({}), Some(name))
                .await
                .expect("record initial event");
            let participant = participants
                .register(&scope, agent, name, &[capability.to_string()])
                .await
                .expect("register initial participant");
            registrations.push((agent, event, participant));
        }

        let (retired, retired_event, _) = &registrations[retired_index];
        let (survivor, original_event, original_participant) = &registrations[survivor_index];
        agents.delete(&scope, *retired).await.expect("retire agent");

        let event_error = events
            .insert(&scope, *retired, "session_end", serde_json::json!({}), retired_event.session_id.as_deref())
            .await
            .err()
            .map(|error| error.kind);
        let participant_error = participants
            .register(&scope, *retired, "late-participant", &["chat".to_string()])
            .await
            .err()
            .map(|error| error.kind);
        assert!(
            matches!((&event_error, &participant_error), (Some(ErrorKind::NotFound(_)), Some(ErrorKind::NotFound(_)))),
            "retiring agent at index {retired_index}: expected NotFound for both writes, got event {event_error:?} and participant {participant_error:?}"
        );

        let surviving_agents = agents.list(&scope, 2, 0).await.expect("list surviving agents");
        let surviving_ids: Vec<_> = surviving_agents.iter().map(|agent| agent.id).collect();
        assert_eq!(surviving_ids, [*survivor]);

        let surviving_events = events.list_by_org(&scope, 2, 0).await.expect("list surviving events");
        assert_eq!(surviving_events.len(), 1);
        assert_eq!(
            serde_json::to_value(&surviving_events[0]).expect("serialize surviving event"),
            serde_json::to_value(original_event).expect("serialize initial event")
        );

        let surviving_participants = participants.list(&scope, None).await.expect("list surviving participants");
        assert_eq!(surviving_participants.len(), 1);
        let participant = &surviving_participants[0];
        assert_eq!(participant.id, original_participant.id);
        assert_eq!(participant.organization_id.as_uuid(), org);
        assert_eq!(participant.agent_id, *survivor);
        assert_eq!(participant.name, original_participant.name);
        assert_eq!(participant.capabilities, original_participant.capabilities);
        assert_eq!(participant.status, "available");
        assert_eq!(participant.registered_at, original_participant.registered_at);
        assert_eq!(participant.last_heartbeat_at, original_participant.last_heartbeat_at);

        agents.delete(&scope, *survivor).await.expect("clear survivor before next deletion order");
    }
}
