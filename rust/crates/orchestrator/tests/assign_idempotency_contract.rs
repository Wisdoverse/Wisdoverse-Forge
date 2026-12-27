//! Contract tests for assign idempotency (#892 F040).
//!
//! A retried assign must not spawn a second agent session for the same task.
//! Two guards enforce this: the partial-unique index (migration 013) rejects a
//! second active dispatch, and `assign` only transitions a re-dispatchable
//! (pending/failed) task.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;
use tokio::time::{interval, timeout};
use tower::ServiceExt;

use agentforge_orchestrator::mcp::client::{CreateSessionArgs, CreateSessionResult, OutboundMcp, SessionStatusResult};
use agentforge_orchestrator::state::AppState;
use agentforge_orchestrator::task::{PgTaskStore, Store, TaskDispatch, TaskError, TaskState};

async fn seed_participant_and_task(pool: &PgPool, org_id: &str, state: &str) -> (String, String) {
    let participant_id: String = sqlx::query_scalar(
        "INSERT INTO participants (type, display_name, casdoor_user_id, org_id)
         VALUES ('human', 'idem-user', 'casdoor-idem', $1)
         RETURNING id::text",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed participant");

    let task_id: String = sqlx::query_scalar(
        "INSERT INTO tasks (title, state, created_by, org_id)
         VALUES ('idem-task', $1, CAST($2 AS uuid), $3)
         RETURNING id::text",
    )
    .bind(state)
    .bind(&participant_id)
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed task");

    (participant_id, task_id)
}

#[sqlx::test(migrations = "./migrations")]
async fn duplicate_active_dispatch_is_rejected(pool: PgPool) {
    let store = PgTaskStore::new(pool.clone());
    let (_participant, task_id) = seed_participant_and_task(&pool, "org-idem", "assigned").await;

    // First dispatch succeeds.
    store.create_dispatch(&task_id, "org-idem").await.expect("first dispatch should succeed");

    // A second active dispatch for the same task is rejected by the partial-unique index.
    let err = store.create_dispatch(&task_id, "org-idem").await.expect_err("second active dispatch must conflict");
    assert!(matches!(err, TaskError::Conflict(_)), "expected Conflict, got {err:?}");

    // Once the active dispatch is terminal (failed), a fresh dispatch is allowed.
    sqlx::query("UPDATE task_dispatches SET status = 'failed' WHERE task_id = $1")
        .bind(&task_id)
        .execute(&pool)
        .await
        .expect("fail the active dispatch");
    store.create_dispatch(&task_id, "org-idem").await.expect("re-dispatch allowed once the prior one failed");
}

#[sqlx::test(migrations = "./migrations")]
async fn assign_rejects_non_redispatchable_task(pool: PgPool) {
    let store = PgTaskStore::new(pool.clone());
    let (participant, task_id) = seed_participant_and_task(&pool, "org-idem2", "pending").await;

    // A pending task assigns fine (pending -> assigned).
    store.assign(&task_id, "org-idem2", participant.clone(), TaskState::Assigned).await.expect("assign pending task");

    // Re-assigning the now-assigned task is a conflict (state not pending/failed),
    // so a retry cannot silently spawn a second agent.
    let err = store
        .assign(&task_id, "org-idem2", participant.clone(), TaskState::Assigned)
        .await
        .expect_err("re-assigning an assigned task must conflict");
    assert!(matches!(err, TaskError::Conflict(_)), "expected Conflict, got {err:?}");

    // A genuinely missing task is still NotFound (not Conflict).
    let missing = store
        .assign("00000000-0000-0000-0000-000000000000", "org-idem2", participant, TaskState::Assigned)
        .await
        .expect_err("missing task must error");
    assert!(matches!(missing, TaskError::NotFound), "expected NotFound, got {missing:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_idempotency_dedup_duplicate_dispatch_keeps_one_active_row(pool: PgPool) {
    let store = PgTaskStore::new(pool.clone());
    let mut dispatched = Vec::new();
    for (org, state) in [("repeat-pending", "pending"), ("repeat-failed", "failed")] {
        let (participant, task) = seed_participant_and_task(&pool, org, state).await;
        store.assign(&task, org, participant.clone(), TaskState::Assigned).await.unwrap();
        let dispatch = store.create_dispatch(&task, org).await.unwrap();
        dispatched.push((org, participant, task, dispatch));
    }

    for (task_state, dispatch_state) in
        [(TaskState::Assigned, "queued"), (TaskState::Working, "starting"), (TaskState::Working, "started")]
    {
        for (org, participant, task, dispatch) in &dispatched {
            store.update_state(task, org, task_state).await.unwrap();
            store.update_dispatch(dispatch, org, dispatch_state, None, None).await.unwrap();

            let assignment = store.assign(task, org, participant.clone(), TaskState::Assigned).await;
            assert!(assignment.is_err(), "duplicate assignment must fail in {task_state:?}");
            assert_eq!(store.get_by_id(task, org).await.unwrap().state, task_state);

            let duplicate = store.create_dispatch(task, org).await;
            assert!(duplicate.is_err(), "duplicate dispatch must fail while {dispatch_state}");
            let stored = store.get_dispatch(task, org).await.unwrap();
            assert_eq!((&stored.id, stored.status.as_str()), (dispatch, dispatch_state));
        }
    }

    for (org, participant, task, dispatch) in &dispatched {
        store.update_dispatch(dispatch, org, "failed", None, None).await.unwrap();
        store.update_state(task, org, TaskState::Failed).await.unwrap();
        store.assign(task, org, participant.clone(), TaskState::Assigned).await.unwrap();
        let next = store.create_dispatch(task, org).await.unwrap();
        assert_ne!(&next, dispatch);
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id::text, status FROM task_dispatches WHERE task_id = $1 AND org_id = $2 ORDER BY status",
        )
        .bind(task)
        .bind(org)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows, vec![(dispatch.clone(), "failed".into()), (next, "queued".into())]);
    }
}

#[derive(Clone, Copy)]
enum SpawnOutcome {
    CreateFailed,
    PromptFailed,
    Started,
}

#[derive(Default)]
struct SpawnGate {
    entered: Notify,
    release: Notify,
}

impl SpawnGate {
    async fn pause(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }
}

struct DispatchSpawnProbe {
    outcome: SpawnOutcome,
    create: SpawnGate,
    prompt: SpawnGate,
}

#[async_trait]
impl OutboundMcp for DispatchSpawnProbe {
    async fn session_create(&self, args: CreateSessionArgs) -> anyhow::Result<CreateSessionResult> {
        self.create.pause().await;
        if matches!(self.outcome, SpawnOutcome::CreateFailed) {
            anyhow::bail!("fixture session creation failed");
        }
        Ok(CreateSessionResult {
            agent_id: "fixture-agent-session".into(),
            status: "created".into(),
            name: args.name.unwrap_or_default(),
            workspace_id: "dispatch-fixture-workspace".into(),
        })
    }

    async fn session_prompt(
        &self,
        _org_id: &str,
        _workspace_id: &str,
        _agent_id: &str,
        _prompt: &str,
    ) -> anyhow::Result<()> {
        self.prompt.pause().await;
        if matches!(self.outcome, SpawnOutcome::PromptFailed) {
            anyhow::bail!("fixture prompt failed");
        }
        Ok(())
    }

    async fn session_destroy(&self, _org_id: &str, _workspace_id: &str, _agent_id: &str) -> anyhow::Result<()> {
        unreachable!("task assignment does not destroy a session")
    }

    async fn session_status(
        &self,
        _org_id: &str,
        _workspace_id: &str,
        _agent_id: &str,
    ) -> anyhow::Result<SessionStatusResult> {
        unreachable!("task assignment does not poll the session")
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_state_machine_dispatch_persists_each_spawn_outcome(pool: PgPool) {
    let observer_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("open independent dispatch observer");
    let observer = PgTaskStore::new(observer_pool);
    for (outcome, org_id, terminal, error) in [
        (SpawnOutcome::CreateFailed, "dispatch-create", "failed", Some("fixture session creation failed")),
        (SpawnOutcome::PromptFailed, "dispatch-prompt", "failed", Some("fixture prompt failed")),
        (SpawnOutcome::Started, "dispatch-started", "started", None),
    ] {
        let (participant, task_id) = seed_participant_and_task(&pool, org_id, "pending").await;
        let probe =
            Arc::new(DispatchSpawnProbe { outcome, create: SpawnGate::default(), prompt: SpawnGate::default() });
        let mut state = AppState::test_task_internal_token("dispatch-fixture-token", org_id, "casdoor-idem")
            .with_outbound_mcp(probe.clone());
        state.task_store = Some(Arc::new(PgTaskStore::new(pool.clone())));
        let request = Request::post(format!("/api/v1/tasks/{task_id}/assign"))
            .header(header::AUTHORIZATION, "Bearer dispatch-fixture-token")
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-Org-ID", org_id)
            .header("X-User-ID", "casdoor-idem")
            .body(Body::from(
                json!({
                    "participantId": participant,
                    "agentProvider": "claude",
                    "projectId": "dispatch-fixture-project",
                })
                .to_string(),
            ))
            .unwrap();

        let response = state.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(body["task"]["state"], "assigned");
        let dispatch_id = body["dispatchId"].as_str().expect("assignment response must identify its durable dispatch");
        let dispatch = observer.get_dispatch(&task_id, org_id).await.expect("dispatch exists when assignment returns");
        assert_eq!(
            (dispatch.id.as_str(), dispatch.task_id.as_str(), dispatch.org_id.as_str(), dispatch.attempt),
            (dispatch_id, task_id.as_str(), org_id, 1)
        );
        assert!(matches!(dispatch.status.as_str(), "queued" | "starting"));
        assert_eq!((dispatch.session_id, dispatch.last_error), (None, None));

        timeout(Duration::from_secs(5), probe.create.entered.notified()).await.expect("spawn entered session creation");
        let starting = observer.get_dispatch(&task_id, org_id).await.unwrap();
        assert_eq!(
            (starting.id.as_str(), starting.status.as_str(), starting.session_id, starting.last_error),
            (dispatch_id, "starting", None, None)
        );
        probe.create.release.notify_one();

        let created_session = if matches!(outcome, SpawnOutcome::CreateFailed) {
            None
        } else {
            timeout(Duration::from_secs(5), probe.prompt.entered.notified())
                .await
                .expect("spawn entered session prompt");
            let prompting = observer.get_dispatch(&task_id, org_id).await.unwrap();
            let task = observer.get_by_id(&task_id, org_id).await.unwrap();
            assert_eq!(
                (prompting.id.as_str(), prompting.status.as_str(), prompting.attempt, prompting.last_error),
                (dispatch_id, "starting", 1, None)
            );
            assert_eq!(prompting.session_id.as_deref(), Some("fixture-agent-session"));
            assert_eq!(
                (task.state, task.agentforge_session_id.as_deref()),
                (TaskState::Assigned, Some("fixture-agent-session"))
            );
            probe.prompt.release.notify_one();
            Some("fixture-agent-session")
        };

        let finished: TaskDispatch = timeout(Duration::from_secs(5), async {
            let mut cadence = interval(Duration::from_millis(10));
            loop {
                cadence.tick().await;
                let row = observer.get_dispatch(&task_id, org_id).await.unwrap();
                if matches!(row.status.as_str(), "started" | "failed") {
                    break row;
                }
            }
        })
        .await
        .expect("spawn recorded a terminal outcome");
        assert_eq!(
            (finished.id.as_str(), finished.task_id.as_str(), finished.org_id.as_str(), finished.attempt),
            (dispatch_id, task_id.as_str(), org_id, 1)
        );
        assert_eq!(
            (finished.status.as_str(), finished.last_error.as_deref(), finished.session_id.as_deref()),
            (terminal, error, created_session)
        );
        let task = observer.get_by_id(&task_id, org_id).await.unwrap();
        let state = if error.is_some() { TaskState::Assigned } else { TaskState::Working };
        assert_eq!((task.state, task.agentforge_session_id.as_deref()), (state, created_session));
    }
}
