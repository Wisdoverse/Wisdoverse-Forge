use super::{scope_for, seed_group, seed_org_user, seed_participant, seed_working_task};
use agentforge_api::repositories::orchestration::OrchestrationTaskRepository;
use agentforge_api::test_support::{mint_test_jwt, mint_test_jwt_with_axes, test_app_with_mock_provider};
use agentforge_core::orchestration_protocol::{TaskOutcome, TaskResult};
use agentforge_core::{ErrorKind, TaskStatus};
use agentforge_jobs::{SqlxTaskWriter, TaskWriter};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    pool: PgPool,
    app: Router,
    org: Uuid,
    user: Uuid,
    agent: Uuid,
    jwt: String,
}

#[derive(Default)]
struct Task<'a> {
    status: &'a str,
    reason: Option<&'a str>,
    approval: bool,
    retryable: bool,
    parent: Option<Uuid>,
    params: Value,
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let (org, user) = seed_org_user(&pool).await;
        let agent = seed_participant(&pool, org, user, "available").await;
        let app = test_app_with_mock_provider(pool.clone(), "mock", "ok").await;
        Self { pool, app, org, user, agent, jwt: mint_test_jwt(org, user, "owner") }
    }

    async fn task(&self, task: Task<'_>) -> Uuid {
        sqlx::query_scalar(
            r#"INSERT INTO orchestration_tasks
               (organization_id, created_by, title, status, blocked_reason, requires_approval, retryable,
                assigned_agent_id, last_assignment_id, lease_expires_at, failure_code, started_at,
                completed_at, canceled_at, error, progress, blocked_metadata, params, parent_task_id, attempt, result)
               VALUES ($1, $2, 'Retry contract', $3, $4, $5, $6, $7, $8, NOW(), 'old_failure',
                       NOW(), NOW(), NOW(), '{"message":"old error"}', 42, '{"old":true}', $9, $10, 3,
                       '{"previous":true}') RETURNING id"#,
        )
        .bind(self.org)
        .bind(self.user)
        .bind(task.status)
        .bind(task.reason)
        .bind(task.approval)
        .bind(task.retryable)
        .bind(self.agent)
        .bind(Uuid::new_v4())
        .bind(task.params)
        .bind(task.parent)
        .fetch_one(&self.pool)
        .await
        .expect("seed task with previous execution evidence")
    }

    async fn row(&self, id: Uuid) -> Value {
        sqlx::query_scalar("SELECT to_jsonb(t) FROM orchestration_tasks t WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .expect("read persisted task")
    }

    async fn retry(&self, id: Uuid, jwt: &str) -> (StatusCode, Value) {
        self.request(Method::POST, &format!("{id}/retry"), jwt, Body::empty()).await
    }

    async fn request(&self, method: Method, path: &str, jwt: &str, body: Body) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/orchestration/tasks/{path}"))
            .header("authorization", format!("Bearer {jwt}"))
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn assert_reset(&self, id: Uuid, mut before: Value, reason: Option<&str>, metadata: Value, case: &str) {
        let (http, payload) = self.retry(id, &self.jwt).await;
        assert_eq!(http, StatusCode::OK, "{case}: {payload}");
        let after = self.row(id).await;
        let status = if reason.is_some() { "blocked" } else { "backlog" };
        let version = before["row_version"].as_i64().unwrap() + 1;
        assert_eq!(payload["ok"], true, "{case}");
        let response = &payload["task"];
        for (field, expected) in [
            ("id", json!(id)),
            ("state", json!(status)),
            ("rowVersion", json!(version)),
            ("progress", json!(0)),
            ("blockedReason", json!(reason)),
            ("blockedMetadata", metadata.clone()),
            ("assignedTo", Value::Null),
            ("completedAt", Value::Null),
            ("leaseExpiresAt", Value::Null),
            ("error", Value::Null),
            ("attempt", before["attempt"].clone()),
        ] {
            assert_eq!(response[field], expected, "{case}: {field}");
        }
        for field in [
            "assigned_agent_id",
            "lease_expires_at",
            "last_assignment_id",
            "failure_code",
            "started_at",
            "completed_at",
            "canceled_at",
            "error",
        ] {
            before[field] = Value::Null;
        }
        before["status"] = json!(status);
        before["progress"] = json!(0);
        before["retryable"] = json!(false);
        before["row_version"] = json!(version);
        before["blocked_reason"] = json!(reason);
        before["blocked_metadata"] = metadata;
        assert_ne!(after["updated_at"], before["updated_at"], "{case}: missing write timestamp");
        before["updated_at"] = after["updated_at"].clone();
        assert_eq!(after, before, "{case}: stored task differs from the expected reset");
    }

    async fn retry_behind_writer(&self, id: Uuid, mut tx: Transaction<'_, Postgres>) -> (StatusCode, Value) {
        let writer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *tx).await.unwrap();
        let retry = self.retry(id, &self.jwt);
        tokio::pin!(retry);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let waiting: bool = tokio::select! {
                    response = &mut retry => panic!("retry finished before its write met the concurrent update: {response:?}"),
                    probe = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                         WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)))",
                    )
                    .bind(writer_pid)
                    .fetch_one(&self.pool) => probe.unwrap(),
                };
                if waiting {
                    break;
                }
            }
        })
        .await
        .expect("retry update should wait for the other writer");
        tx.commit().await.unwrap();
        retry.await
    }

    async fn assert_no_dispatch(&self) {
        let effects: (bool, bool, String) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM task_runs WHERE organization_id = $1),
                    EXISTS (SELECT 1 FROM orchestration_outbox WHERE organization_id = $1),
                    (SELECT status FROM participants WHERE agent_id = $2)",
        )
        .bind(self.org)
        .bind(self.agent)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        assert_eq!(effects, (false, false, "available".into()));
    }
}

fn approval_metadata() -> Value {
    json!({ "approver": "管理员" })
}

#[sqlx::test(migrations = "../db/migrations")]
async fn finite_retry_admission_and_reset(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Admission {
        Backlog,
        Approval,
        Refused,
        ApprovalRequired,
    }
    use Admission::{Approval, ApprovalRequired, Backlog, Refused};

    let flags = [(false, false), (false, true), (true, false), (true, true)];
    let ordinary_block = [Refused, Backlog, Refused, Approval];
    let closed_reopen = [Backlog, Backlog, Approval, Approval];
    let reasons = [
        (None, ordinary_block),
        (Some("waiting_agent"), ordinary_block),
        (Some("waiting_dependency"), ordinary_block),
        (Some("waiting_input"), ordinary_block),
        (Some("waiting_approval"), [Refused, Backlog, ApprovalRequired, ApprovalRequired]),
        (Some("quota_exceeded"), ordinary_block),
        (Some("waiting_verification"), closed_reopen),
        (Some("legacy_reason"), ordinary_block),
    ];
    for (status, ordinary_outcomes) in [
        ("backlog", Some([Refused; 4])),
        ("queued", Some([Refused; 4])),
        ("working", Some([Refused; 4])),
        ("blocked", None),
        ("completed", Some([Refused; 4])),
        ("failed", Some(closed_reopen)),
        ("canceled", Some(closed_reopen)),
    ] {
        for (reason, blocked_outcomes) in reasons {
            for ((approval, retryable), outcome) in flags.into_iter().zip(ordinary_outcomes.unwrap_or(blocked_outcomes))
            {
                let case = format!("{status}/{reason:?}, approval={approval}, retryable={retryable}");
                let id =
                    fixture.task(Task { status, reason, approval, retryable, parent: None, params: json!({}) }).await;
                let before = fixture.row(id).await;
                match outcome {
                    Backlog => fixture.assert_reset(id, before, None, Value::Null, &case).await,
                    Approval => {
                        fixture.assert_reset(id, before, Some("waiting_approval"), approval_metadata(), &case).await
                    }
                    Refused | ApprovalRequired => {
                        let (http, body) = fixture.retry(id, &fixture.jwt).await;
                        assert_eq!(http, StatusCode::BAD_REQUEST, "{case}: {body}");
                        assert_eq!(body["error"]["code"], "VALIDATION_ERROR", "{case}: {body}");
                        let message = if outcome == ApprovalRequired {
                            "approve or cancel approval-blocked tasks before retry".to_owned()
                        } else {
                            format!(
                                "can only retry failed, canceled, or retryable blocked tasks, current status: {status}"
                            )
                        };
                        assert_eq!(body["ok"], false, "{case}");
                        assert_eq!(body["error"]["message"], format!("validation error: {message}"), "{case}");
                        assert_eq!(fixture.row(id).await, before, "{case}: refused retry changed the row");
                    }
                }
            }
        }
    }
    fixture.assert_no_dispatch().await;
}

#[sqlx::test(migrations = "../db/migrations")]
async fn finite_retry_recomputes_lane_from_current_requirements(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let unfinished = seed_working_task(&fixture.pool, fixture.org, fixture.user, None).await;
    let completed = sqlx::query_scalar(
        "INSERT INTO orchestration_tasks (organization_id, title, status, created_by)
         VALUES ($1, 'Completed prerequisite', 'completed', $2) RETURNING id",
    )
    .bind(fixture.org)
    .bind(fixture.user)
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    enum Lane {
        Backlog,
        Dependency,
        Parent,
        Approval,
        MissingInput,
    }
    use Lane::{Approval, Backlog, Dependency, MissingInput, Parent};

    let cases = [
        (false, false, false, false, Backlog),
        (false, false, false, true, Dependency),
        (false, false, true, false, Parent),
        (false, false, true, true, Parent),
        (false, true, false, false, Approval),
        (false, true, false, true, Approval),
        (false, true, true, false, Approval),
        (false, true, true, true, Approval),
        (true, false, false, false, MissingInput),
        (true, false, false, true, MissingInput),
        (true, false, true, false, MissingInput),
        (true, false, true, true, MissingInput),
        (true, true, false, false, MissingInput),
        (true, true, false, true, MissingInput),
        (true, true, true, false, MissingInput),
        (true, true, true, true, MissingInput),
    ];
    for (missing_input, approval, unfinished_parent, unfinished_dependency, outcome) in cases {
        let parent = Some(if unfinished_parent { unfinished } else { completed });
        let dependency = if unfinished_dependency { unfinished } else { completed };
        let env = if missing_input { json!({}) } else { json!({"MODEL_KEY": "configured"}) };
        let params = json!({"requiredInputs": ["MODEL_KEY"], "env": env, "dependency_ids": [dependency]});
        let id = fixture
            .task(Task {
                status: "blocked",
                reason: Some("waiting_verification"),
                approval,
                retryable: false,
                parent,
                params,
            })
            .await;
        let (reason, metadata) = match outcome {
            Backlog => (None, Value::Null),
            Dependency => (Some("waiting_dependency"), json!({"dependency_ids": [unfinished]})),
            Parent => (Some("waiting_dependency"), json!({"pending": 1})),
            Approval => (Some("waiting_approval"), approval_metadata()),
            MissingInput => (Some("waiting_input"), json!({"missing": ["MODEL_KEY"]})),
        };
        let case = format!("input={missing_input}, approval={approval}, parent={parent:?}, dependency={dependency}");
        fixture.assert_reset(id, fixture.row(id).await, reason, metadata, &case).await;
    }
    fixture.assert_no_dispatch().await;
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retry_rejects_invalid_targets_and_stale_writes_without_losing_state(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let repo = OrchestrationTaskRepository::new(fixture.pool.clone());
    let scope = scope_for(fixture.org, fixture.user);
    let (other_org, other_user) = seed_org_user(&fixture.pool).await;
    let other_scope = scope_for(other_org, other_user);
    let other_jwt = mint_test_jwt(other_org, other_user, "owner");
    let id = fixture.task(Task { status: "blocked", reason: Some("waiting_verification"), ..Task::default() }).await;
    let before = fixture.row(id).await;

    for (target, jwt) in [(Uuid::new_v4(), fixture.jwt.as_str()), (id, other_jwt.as_str())] {
        let (http, payload) = fixture.retry(target, jwt).await;
        assert_eq!(http, StatusCode::NOT_FOUND, "{payload}");
        assert_eq!(payload["error"]["code"], "NOT_FOUND");
    }
    let version = before["row_version"].as_i64().unwrap();
    for (actor, expected) in [(&other_scope, TaskStatus::Blocked), (&scope, TaskStatus::Failed)] {
        let err = repo.retry(actor, id, expected, version, TaskStatus::Backlog, None, None).await.unwrap_err();
        assert!(matches!(err.kind, ErrorKind::Conflict(_)), "{err:?}");
        assert_eq!(fixture.row(id).await, before);
    }
    let invalid = repo.retry(&scope, id, TaskStatus::Blocked, version, TaskStatus::Failed, None, None).await;
    let err = invalid.unwrap_err();
    assert_eq!(fixture.row(id).await, before);
    assert!(
        matches!(&err.kind, ErrorKind::Internal(reason) if reason.to_string() == "task status write outside the transition table"),
        "{err}"
    );

    let foreign_parent = seed_working_task(&fixture.pool, other_org, other_user, None).await;
    for (parent, params, expected) in [
        (Some(foreign_parent), json!({}), format!("parent task {foreign_parent} not found")),
        (None, json!({"dependency_ids": vec![Uuid::nil(); 11]}), "wait for at most 10 prerequisite tasks".into()),
    ] {
        let id = fixture.task(Task { status: "failed", parent, params, ..Task::default() }).await;
        let before = fixture.row(id).await;
        let (http, payload) = fixture.retry(id, &fixture.jwt).await;
        assert_eq!(http, StatusCode::BAD_REQUEST, "{payload}");
        assert_eq!(payload["error"]["code"], "VALIDATION_ERROR");
        assert_eq!(payload["error"]["message"], format!("validation error: {expected}"));
        assert_eq!(fixture.row(id).await, before);
    }

    for status in ["completed", "failed", "canceled"] {
        let closed = fixture.task(Task { status, ..Task::default() }).await;
        let before = fixture.row(closed).await;
        let body = Body::from(r#"{"state":"backlog"}"#);
        let (http, payload) = fixture.request(Method::PATCH, &closed.to_string(), &fixture.jwt, body).await;
        assert_eq!(http, StatusCode::BAD_REQUEST, "{status}: {payload}");
        assert_eq!(payload["error"]["code"], "VALIDATION_ERROR");
        assert_eq!(fixture.row(closed).await, before);
    }

    let mut tx = fixture.pool.begin().await.unwrap();
    let concurrent: Value = sqlx::query_scalar(
        "UPDATE orchestration_tasks SET blocked_reason = 'waiting_approval', requires_approval = true,
         blocked_metadata = '{\"review\":\"newer\"}' WHERE id = $1 RETURNING to_jsonb(orchestration_tasks)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    let (http, payload) = fixture.retry_behind_writer(id, tx).await;
    assert_eq!(http, StatusCode::CONFLICT, "{payload}");
    assert_eq!(payload["error"]["code"], "CONFLICT");
    assert_eq!(fixture.row(id).await, concurrent);
    fixture.assert_no_dispatch().await;
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retry_rechecks_prerequisites_completed_during_reset(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let prerequisite = seed_working_task(&fixture.pool, fixture.org, fixture.user, None).await;
    let id = fixture
        .task(Task { status: "failed", params: json!({"dependency_ids": [prerequisite]}), ..Task::default() })
        .await;
    let mut tx = fixture.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM orchestration_tasks WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE orchestration_tasks SET status = 'completed' WHERE id = $1")
        .bind(prerequisite)
        .execute(&mut *tx)
        .await
        .unwrap();

    let (http, payload) = fixture.retry_behind_writer(id, tx).await;
    assert_eq!(http, StatusCode::OK, "{payload}");
    assert_eq!(payload["task"]["state"], "backlog");
    assert_eq!(payload["task"]["rowVersion"], 2);
    let after = fixture.row(id).await;
    assert_eq!(after["status"], "backlog");
    assert_eq!(after["blocked_reason"], Value::Null);
    assert_eq!(after["blocked_metadata"], Value::Null);
    assert_eq!(after["row_version"], 2);
    fixture.assert_no_dispatch().await;
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retry_discards_old_delivery_before_new_attempt_accepts_result(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let group = seed_group(&fixture.pool, fixture.org, fixture.user).await;
    let id = fixture.task(Task { status: "failed", retryable: true, ..Task::default() }).await;
    sqlx::query("UPDATE orchestration_tasks SET group_id = $1 WHERE id = $2")
        .bind(group)
        .bind(id)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let before = fixture.row(id).await;
    let old_delivery: Uuid = serde_json::from_value(before["last_assignment_id"].clone()).unwrap();
    fixture.assert_reset(id, before, None, Value::Null, "retry with a ready agent").await;
    fixture.assert_no_dispatch().await;
    let promote = Body::from(r#"{"state":"queued"}"#);
    let jwt = mint_test_jwt_with_axes(fixture.org, fixture.user, "owner", Some(fixture.org), None, None);
    let (http, payload) = fixture.request(Method::PATCH, &id.to_string(), &jwt, promote).await;
    assert_eq!(http, StatusCode::OK, "{payload}");
    assert_eq!(payload["task"]["state"], "working");
    let working = fixture.row(id).await;
    let new_delivery: Uuid = serde_json::from_value(working["last_assignment_id"].clone()).unwrap();
    assert_ne!(old_delivery, new_delivery);
    assert_eq!(working["attempt"], 4);

    let writer = SqlxTaskWriter::new(fixture.pool.clone());
    let result = |delivery_id, attempt| TaskResult {
        task_id: id,
        agent_id: fixture.agent,
        delivery_id: Some(delivery_id),
        attempt: Some(attempt),
        outcome: TaskOutcome::Completed { stdout: "completed".into() },
    };
    writer.apply(fixture.org, result(old_delivery, 4)).await.unwrap();
    assert_eq!(fixture.row(id).await, working, "current attempt number with an old delivery must leave the row intact");
    writer.apply(fixture.org, result(new_delivery, 4)).await.unwrap();
    let completed = fixture.row(id).await;
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["progress"], 100);
    assert_eq!(completed["result"]["stdout"], "completed");
    assert_eq!(completed["row_version"], working["row_version"].as_i64().unwrap() + 1);
}
