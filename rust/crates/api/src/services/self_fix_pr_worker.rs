//! Self-fix PR-bridge worker. Dequeues `self_fix_pr` jobs (enqueued in-tx by
//! `complete_task`) and drives `SelfFixService::open_pr`. Mirrors the
//! dequeue/poll/shutdown shape of `ProjectCloneWorker`.

use std::sync::Arc;

use agentforge_core::{AppResult, OrgId, SELF_FIX_PR_QUEUE, TenantScope, UserId};
use agentforge_jobs::queue::{self, JobEntry};
use futures::future::{BoxFuture, FutureExt};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use crate::domain::self_fix::{BridgeFailure, SelfFixPolicy, decode_self_fix_pr_job_payload};
use crate::repositories::orchestration::OrchestrationTaskRepository;
use crate::services::orchestration::OrchestrationService;
use crate::services::self_fix::SelfFixService;
use crate::services::self_fix::bridge::BridgeResult;

const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
/// Upper bound on one announcement; the serial worker cannot dequeue until it returns.
const BROADCAST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Best-effort `orchestration:task_update` announcement of a committed task
/// change; failures are logged by the producer and never reach the job.
pub(crate) trait TaskUpdateBroadcast: Send + Sync {
    fn task_changed<'a>(&'a self, scope: &'a TenantScope, task_id: Uuid, action: &'a str) -> BoxFuture<'a, ()>;
}

impl TaskUpdateBroadcast for OrchestrationService {
    fn task_changed<'a>(&'a self, scope: &'a TenantScope, task_id: Uuid, action: &'a str) -> BoxFuture<'a, ()> {
        self.broadcast_task_update_by_id(scope, task_id, action).boxed()
    }
}

pub struct SelfFixPrWorker {
    pool: PgPool,
    service: Arc<SelfFixService>,
    broadcast: Arc<dyn TaskUpdateBroadcast>,
    worker_id: String,
}

impl SelfFixPrWorker {
    pub(crate) fn new(pool: PgPool, service: Arc<SelfFixService>, broadcast: Arc<dyn TaskUpdateBroadcast>) -> Self {
        Self { pool, service, broadcast, worker_id: format!("self-fix-pr-{}", Uuid::now_v7()) }
    }

    /// Dequeue loop until shutdown. pg_notify is wake-only; poll on the interval.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        tracing::info!(worker_id = %self.worker_id, "self_fix_pr worker starting");
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        tracing::info!(worker_id = %self.worker_id, "self_fix_pr worker shutting down");
                        return;
                    }
                }
                result = self.dequeue_and_process() => match result {
                    Ok(true) => {}
                    Ok(false) => tokio::time::sleep(POLL_INTERVAL).await,
                    Err(err) => {
                        tracing::warn!(error = %err, "self_fix_pr worker tick failed");
                        tokio::time::sleep(POLL_INTERVAL).await;
                    }
                },
            }
        }
    }

    /// Process at most one job. Returns `Ok(true)` if a job was claimed.
    pub(crate) async fn dequeue_and_process(&self) -> AppResult<bool> {
        let Some(job) = queue::dequeue(&self.pool, SELF_FIX_PR_QUEUE, &self.worker_id).await? else {
            return Ok(false);
        };

        let payload = match decode_self_fix_pr_job_payload(job.payload.clone()) {
            Ok(payload) if job.unique_key.as_deref().is_none_or(|key| key == payload.task_id.to_string()) => payload,
            _ => {
                tracing::error!(job_id = %job.id, "self-fix PR job has invalid task identity");
                queue::complete_claimed(&self.pool, &job).await?;
                return Ok(true);
            }
        };

        let scope = TenantScope::for_background(OrgId::from(payload.org_id), UserId::SYSTEM, None);
        let result = match self.service.open_pr(&scope, payload.task_id, &job).await {
            Ok(outcome) => Ok(outcome),
            Err(err) => match SelfFixPolicy::permanent_open_pr_failure(&err) {
                Some(failure) => Err(failure),
                None => {
                    if queue::fail_claimed(&self.pool, &job, "A temporary error prevented opening the pull request.")
                        .await?
                    {
                        metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "failed").increment(1);
                        tracing::warn!(task_id = %payload.task_id, "self-fix PR open failed temporarily");
                    }
                    return Ok(true);
                }
            },
        };
        if self.finish_claim(&scope, payload.task_id, &job, &result).await? {
            match result {
                Ok(Some(outcome)) => {
                    metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "opened").increment(1);
                    tracing::info!(task_id = %payload.task_id, pr = outcome.pr.number, "self-fix PR opened");
                }
                Err(failure) => {
                    metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "permanent_failed").increment(1);
                    tracing::warn!(task_id = %payload.task_id, code = %failure.code, "self-fix PR open failed permanently");
                }
                Ok(None) => {}
            }
        }
        Ok(true)
    }

    async fn finish_claim(
        &self,
        scope: &TenantScope,
        task_id: Uuid,
        job: &JobEntry,
        result: &Result<Option<BridgeResult>, BridgeFailure>,
    ) -> AppResult<bool> {
        let mut tx = self.pool.begin().await?;
        // Use the same task then queue lock order as task completion.
        let task = OrchestrationTaskRepository::lock_optional_by_id_in_tx(&mut tx, scope, task_id).await?;
        let acknowledged = queue::complete_claimed(&mut *tx, job).await?;
        let writes_delivery = acknowledged && task.is_some_and(|task| task.self_fix && task.pr_number.is_none());
        if writes_delivery {
            match result {
                Ok(Some(outcome)) => {
                    OrchestrationTaskRepository::set_pr_metadata_on(
                        &mut tx,
                        scope,
                        task_id,
                        outcome.pr.number,
                        &outcome.pr.html_url,
                        &outcome.pr.head_sha,
                        outcome.review_status,
                    )
                    .await?;
                }
                Err(failure) => {
                    OrchestrationTaskRepository::set_pr_bridge_failure_on(
                        &mut tx,
                        scope,
                        task_id,
                        failure,
                        job.attempts.saturating_add(1),
                        job.max_attempts,
                    )
                    .await?;
                }
                Ok(None) => {}
            }
        }
        tx.commit().await?;
        // Only after commit, so clients never see a PR or failure that could roll back.
        // A recorded failure is announced as a plain task update so an open delivery
        // panel reloads; the failure itself stays in the administrator-only delivery
        // read. The neutral action name reaches every member who can see the task.
        let action = match result {
            Ok(Some(_)) => Some("self_fix.pr_opened"),
            Err(_) => Some("self_fix.delivery_changed"),
            Ok(None) => None,
        };
        if let Some(action) = action.filter(|_| writes_delivery) {
            let announce = self.broadcast.task_changed(scope, task_id, action);
            if tokio::time::timeout(BROADCAST_TIMEOUT, announce).await.is_err() {
                tracing::warn!(%task_id, %action, "self-fix task update timed out; clients refresh on reload");
            }
        }
        Ok(writes_delivery)
    }
}

/// Describe metric series so they are present from the first scrape.
pub fn register_metrics() {
    metrics::describe_counter!(
        "agentforge_self_fix_pr_total",
        "Self-fix PR-bridge outcomes, labeled opened|failed|permanent_failed"
    );
    metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "opened").increment(0);
    metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "failed").increment(0);
    metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "permanent_failed").increment(0);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agentforge_core::SelfFixPrJob;
    use sqlx::PgPool;

    use super::*;
    use crate::repositories::orchestration::maintenance_delivery::MaintenanceDeliveryRepository;
    use crate::services::self_fix::bridge::OpenedDraftPr;

    fn build_service(pool: &PgPool) -> crate::services::self_fix::SelfFixService {
        let config = crate::test_support::test_app_config("postgres://localhost/agentforge_test");
        let container_control = crate::services::agent_container_control::AgentContainerControlService::from_runtime(
            pool.clone(),
            &config,
            crate::domain::context::ContextFeatureFlags::default(),
            None, // encryption_key
            None, // docker
            None, // auth_callout
        );
        crate::services::self_fix::SelfFixService::new(
            crate::repositories::orchestration::OrchestrationTaskRepository::new(pool.clone()),
            crate::repositories::agent::AgentRepository::new(pool.clone()),
            crate::repositories::user::UserRepository::new(pool.clone()),
            container_control,
            None, // github not configured -> open_pr returns github_not_configured BEFORE touching container_control
            crate::services::agent_workspace::workspace_root_from_env(),
            crate::services::self_fix::import::ImportLimits::default(),
            &config,
        )
    }

    async fn seed_task(pool: &PgPool) -> (SelfFixPrJob, TenantScope) {
        let org_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Maintenance', $2)")
            .bind(org_id)
            .bind(format!("org-{org_id}"))
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
            .bind(org_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'dev@example.com')")
            .bind(user_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, title, status, created_by, self_fix) \
             VALUES ($1, $2, 'Maintenance task', 'completed', $3, true)",
        )
        .bind(task_id)
        .bind(org_id)
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
        let scope = TenantScope::for_background(OrgId::from(org_id), UserId::SYSTEM, None);
        (SelfFixPrJob { org_id, task_id }, scope)
    }

    async fn enqueue(pool: &PgPool, payload: &SelfFixPrJob) -> Uuid {
        queue::enqueue(
            pool,
            SELF_FIX_PR_QUEUE,
            serde_json::to_value(payload).unwrap(),
            0,
            None,
            Some(&payload.task_id.to_string()),
            5,
        )
        .await
        .unwrap()
        .expect("the task's queue key should be available")
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_error_classification_self_fix_pr_queue_retries_only_temporary_failures(pool: PgPool) {
        let (payload, _) = seed_task(&pool).await;
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), Recorder::new(&pool));

        for self_fix in [false, true] {
            sqlx::query("UPDATE orchestration_tasks SET self_fix = $1 WHERE id = $2")
                .bind(self_fix)
                .bind(payload.task_id)
                .execute(&pool)
                .await
                .unwrap();
            let id = enqueue(&pool, &payload).await;
            assert!(worker.dequeue_and_process().await.unwrap());
            assert!(
                sqlx::query_scalar::<_, String>("SELECT status FROM job_queue WHERE id = $1")
                    .bind(id)
                    .fetch_optional(&pool)
                    .await
                    .unwrap()
                    .is_none(),
                "permanent preparation failure must acknowledge the job (self_fix = {self_fix})"
            );
        }

        let id = enqueue(&pool, &payload).await;
        sqlx::query("ALTER TABLE orchestration_tasks RENAME TO unavailable_tasks").execute(&pool).await.unwrap();
        let processed = worker.dequeue_and_process().await;
        sqlx::query("ALTER TABLE unavailable_tasks RENAME TO orchestration_tasks").execute(&pool).await.unwrap();
        assert!(processed.unwrap());
        let job: (String, i32, bool) =
            sqlx::query_as("SELECT status, attempts, run_at > updated_at FROM job_queue WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(job, ("pending".into(), 1, true));
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn worker_retains_permanent_failure_until_success(pool: PgPool) {
        let (payload, scope) = seed_task(&pool).await;
        let task_id = payload.task_id;
        let delivery = MaintenanceDeliveryRepository::new(pool.clone());
        let recorder = Recorder::new(&pool);
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), recorder.clone());

        let legacy_job = enqueue(&pool, &payload).await;
        sqlx::query("UPDATE job_queue SET unique_key = NULL WHERE id = $1")
            .bind(legacy_job)
            .execute(&pool)
            .await
            .unwrap();
        assert!(worker.dequeue_and_process().await.unwrap());
        assert!(!worker.dequeue_and_process().await.unwrap(), "permanent failure must acknowledge the job");
        let bridge = delivery.bridge(&scope, task_id).await.unwrap().unwrap();
        assert_eq!((bridge.status.as_str(), bridge.attempts, bridge.max_attempts), ("dead", 1, 5));
        assert!(bridge.run_at.is_none());
        let failure = bridge.failure.unwrap().0;
        assert_eq!(failure.code, "errors.self_fix.github_not_configured");
        assert_eq!(failure.message, "The GitHub App is not configured.");
        let task = OrchestrationTaskRepository::new(pool.clone()).find_by_id(&scope, task_id).await.unwrap();
        assert_eq!(task.status, "completed");
        assert!(task.failure_code.is_none());

        let foreign = TenantScope::for_background(OrgId::from(Uuid::new_v4()), UserId::SYSTEM, None);
        assert!(delivery.bridge(&foreign, task_id).await.unwrap().is_none());
        enqueue(&pool, &SelfFixPrJob { org_id: foreign.org_id().as_uuid(), task_id }).await;
        assert!(worker.dequeue_and_process().await.unwrap());
        assert_eq!(delivery.bridge(&scope, task_id).await.unwrap().unwrap().failure.unwrap().0, failure);

        let recovery_id = enqueue(&pool, &payload).await;
        let pending = delivery.bridge(&scope, task_id).await.unwrap().unwrap();
        assert_eq!(pending.status, "pending");
        assert_eq!(pending.failure.unwrap().0, failure);
        let claim = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        assert_eq!(claim.id, recovery_id);
        let outcome = BridgeResult {
            pr: OpenedDraftPr {
                number: 42,
                html_url: "https://github.com/example-org/example-repo/pull/42".into(),
                head_sha: "a".repeat(40),
            },
            review_status: "in_review",
        };
        assert!(worker.finish_claim(&scope, task_id, &claim, &Ok(Some(outcome))).await.unwrap());
        assert!(delivery.bridge(&scope, task_id).await.unwrap().is_none());
        let task = OrchestrationTaskRepository::new(pool.clone()).find_by_id(&scope, task_id).await.unwrap();
        assert_eq!(task.pr_number, Some(42));
        assert_eq!(task.status, "completed");

        enqueue(&pool, &payload).await;
        let replay = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        // With GitHub still unconfigured, replay can succeed only by skipping all provider work.
        let outcome = worker.service.open_pr(&scope, task_id, &replay).await.unwrap();
        assert!(outcome.is_none());
        worker.finish_claim(&scope, task_id, &replay, &Ok(outcome)).await.unwrap();
        assert!(delivery.bridge(&scope, task_id).await.unwrap().is_none());
        assert_eq!(
            recorder.seen(),
            vec![
                (task_id, "self_fix.delivery_changed".to_owned(), None),
                (task_id, "self_fix.pr_opened".to_owned(), Some(42)),
            ],
            "the recorded failure and the PR save are announced once each; the foreign job and replay are not"
        );
        assert_eq!(recorder.failure_visible(), vec![true, false], "each announcement follows its commit");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn pr_opened_is_announced_only_after_commit(pool: PgPool) {
        let (payload, scope) = seed_task(&pool).await;
        let task_id = payload.task_id;
        let recorder = Recorder::new(&pool);
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), recorder.clone());
        enqueue(&pool, &payload).await;
        let claim = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        let outcome = |review_status| BridgeResult {
            pr: OpenedDraftPr {
                number: 7,
                html_url: "https://github.com/example-org/example-repo/pull/7".into(),
                head_sha: "b".repeat(40),
            },
            review_status,
        };

        // The review_status CHECK rejects the save, so the transaction rolls back.
        assert!(worker.finish_claim(&scope, task_id, &claim, &Ok(Some(outcome("not_a_status")))).await.is_err());
        assert!(recorder.seen().is_empty(), "a rolled-back save must not be announced");

        assert!(worker.finish_claim(&scope, task_id, &claim, &Ok(Some(outcome("in_review")))).await.unwrap());
        assert_eq!(recorder.seen(), vec![(task_id, "self_fix.pr_opened".to_owned(), Some(7))]);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn a_stalled_announcement_does_not_block_later_jobs(pool: PgPool) {
        const EXPECTED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
        const STALL_DURATION: std::time::Duration = std::time::Duration::from_secs(5);

        struct ResumeTime;
        impl Drop for ResumeTime {
            fn drop(&mut self) {
                tokio::time::resume();
            }
        }

        struct Stalled;
        impl TaskUpdateBroadcast for Stalled {
            fn task_changed<'a>(&'a self, _: &'a TenantScope, _: Uuid, _: &'a str) -> BoxFuture<'a, ()> {
                async {
                    tokio::time::pause();
                    let _resume_time = ResumeTime;
                    tokio::time::sleep(STALL_DURATION).await;
                    panic!("the worker did not cancel the stalled announcement");
                }
                .boxed()
            }
        }
        let (payload, scope) = seed_task(&pool).await;
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), Arc::new(Stalled));
        enqueue(&pool, &payload).await;
        let claim = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        let outcome = BridgeResult {
            pr: OpenedDraftPr {
                number: 9,
                html_url: "https://github.com/example-org/example-repo/pull/9".into(),
                head_sha: "c".repeat(40),
            },
            review_status: "in_review",
        };

        let started = std::time::Instant::now();
        let virtual_started = tokio::time::Instant::now();
        assert!(worker.finish_claim(&scope, payload.task_id, &claim, &Ok(Some(outcome))).await.unwrap());
        assert!(started.elapsed() < BROADCAST_TIMEOUT + std::time::Duration::from_secs(2));
        let elapsed = virtual_started.elapsed();
        assert!((EXPECTED_TIMEOUT..STALL_DURATION).contains(&elapsed), "opened PR announcement took {elapsed:?}");
        let delivery = MaintenanceDeliveryRepository::new(pool.clone());
        assert!(delivery.bridge(&scope, payload.task_id).await.unwrap().is_none(), "acknowledged, not retried");
        assert!(!worker.dequeue_and_process().await.unwrap(), "no job is left to retry");

        let next = SelfFixPrJob { task_id: Uuid::new_v4(), ..payload };
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, title, status, created_by, self_fix) \
             SELECT $1, organization_id, title, status, created_by, true FROM orchestration_tasks WHERE id = $2",
        )
        .bind(next.task_id)
        .bind(payload.task_id)
        .execute(&pool)
        .await
        .unwrap();
        enqueue(&pool, &next).await;
        // Its recorded failure is announced through the same stalled broadcast.
        let started = std::time::Instant::now();
        let virtual_started = tokio::time::Instant::now();
        assert!(worker.dequeue_and_process().await.unwrap(), "the next job is processed");
        assert!(started.elapsed() < BROADCAST_TIMEOUT + std::time::Duration::from_secs(2));
        let elapsed = virtual_started.elapsed();
        assert!((EXPECTED_TIMEOUT..STALL_DURATION).contains(&elapsed), "failure announcement took {elapsed:?}");
        assert_eq!(delivery.bridge(&scope, next.task_id).await.unwrap().unwrap().status, "dead");
    }

    /// Records each announcement with the PR number and whether a recorded bridge
    /// failure exists, both as a separate connection sees them at that moment:
    /// they are visible only if the write already committed.
    struct Recorder {
        pool: PgPool,
        seen: std::sync::Mutex<Vec<Announced>>,
    }

    /// Task, action, PR number and whether a recorded bridge failure was visible.
    type Announced = (Uuid, String, Option<i32>, bool);

    impl Recorder {
        fn new(pool: &PgPool) -> Arc<Self> {
            Arc::new(Self { pool: pool.clone(), seen: Default::default() })
        }

        fn seen(&self) -> Vec<(Uuid, String, Option<i32>)> {
            self.seen.lock().unwrap().iter().map(|(id, action, pr, _)| (*id, action.clone(), *pr)).collect()
        }

        /// Per announcement: was the persisted bridge failure already visible?
        fn failure_visible(&self) -> Vec<bool> {
            self.seen.lock().unwrap().iter().map(|seen| seen.3).collect()
        }
    }

    impl TaskUpdateBroadcast for Recorder {
        fn task_changed<'a>(&'a self, scope: &'a TenantScope, task_id: Uuid, action: &'a str) -> BoxFuture<'a, ()> {
            async move {
                let task =
                    OrchestrationTaskRepository::new(self.pool.clone()).find_by_id(scope, task_id).await.unwrap();
                let failure = MaintenanceDeliveryRepository::new(self.pool.clone())
                    .bridge(scope, task_id)
                    .await
                    .unwrap()
                    .is_some_and(|bridge| bridge.failure.is_some());
                self.seen.lock().unwrap().push((task_id, action.to_owned(), task.pr_number, failure));
            }
            .boxed()
        }
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn expired_claim_and_failed_persistence_leave_the_job_available(pool: PgPool) {
        let (payload, scope) = seed_task(&pool).await;
        let recorder = Recorder::new(&pool);
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), recorder.clone());
        let job_id = enqueue(&pool, &payload).await;
        let stale = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        sqlx::query("UPDATE job_queue SET locked_at = now() - interval '1 hour', attempts = 2 WHERE id = $1")
            .bind(job_id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(queue::release_stale_locks(&pool, 60).await.unwrap(), 1);
        let current = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        let failure = SelfFixPolicy::permanent_open_pr_failure(&SelfFixPolicy::github_not_configured()).unwrap();
        let delivery = MaintenanceDeliveryRepository::new(pool.clone());

        assert!(!worker.finish_claim(&scope, payload.task_id, &stale, &Err(failure.clone())).await.unwrap());
        assert!(!queue::fail_claimed(&pool, &stale, "stale claim").await.unwrap());
        let bridge = delivery.bridge(&scope, payload.task_id).await.unwrap().unwrap();
        assert_eq!(bridge.status, "running");
        assert!(bridge.failure.is_none());

        let oversized = BridgeFailure { message: "x".repeat(241), ..failure.clone() };
        assert!(worker.finish_claim(&scope, payload.task_id, &current, &Err(oversized)).await.is_err());
        let bridge = delivery.bridge(&scope, payload.task_id).await.unwrap().unwrap();
        assert_eq!(bridge.status, "running", "the earlier queue deletion must roll back");
        assert!(bridge.failure.is_none());
        assert!(recorder.seen().is_empty(), "a stale claim or rolled-back failure must not be announced");

        assert!(worker.finish_claim(&scope, payload.task_id, &current, &Err(failure)).await.unwrap());
        let bridge = delivery.bridge(&scope, payload.task_id).await.unwrap().unwrap();
        assert_eq!((bridge.status.as_str(), bridge.attempts), ("dead", 3));
        assert!(bridge.failure.is_some());
        assert_eq!(recorder.seen(), vec![(payload.task_id, "self_fix.delivery_changed".to_owned(), None)]);
        assert_eq!(recorder.failure_visible(), vec![true], "the failure is announced only after it commits");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_error_classification_pr_preparation_reason_survives_acknowledgment(pool: PgPool) {
        use agentforge_core::ErrorKind;

        let (payload, scope) = seed_task(&pool).await;
        let task_id = payload.task_id;
        let delivery = MaintenanceDeliveryRepository::new(pool.clone());
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), Recorder::new(&pool));

        let id = enqueue(&pool, &payload).await;
        assert!(worker.dequeue_and_process().await.unwrap());
        assert!(
            !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM job_queue WHERE id = $1)")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        let bridge = delivery.bridge(&scope, task_id).await.unwrap().expect("reason must remain after acknowledgment");
        let mut previous = bridge.failure.expect("acknowledged failure must have a reason").0;
        assert_eq!(previous.code, "errors.self_fix.github_not_configured");

        for (code, message) in [
            ("errors.self_fix.empty_change", "The task's changes match the base revision."),
            ("errors.self_fix.repository_access", "The GitHub App cannot read the repository or its default branch."),
        ] {
            let error = ErrorKind::ValidationWithCode { code, message: "Synthetic provider detail".into() }.into();
            let result = Err(SelfFixPolicy::permanent_open_pr_failure(&error).unwrap());

            let id = enqueue(&pool, &payload).await;
            let stale = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
            sqlx::query("UPDATE job_queue SET locked_at = now() - interval '1 hour' WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(queue::release_stale_locks(&pool, 60).await.unwrap(), 1);
            let current = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
            assert_eq!(current.id, id);

            assert!(!worker.finish_claim(&scope, task_id, &stale, &result).await.unwrap());
            let running = delivery.bridge(&scope, task_id).await.unwrap().unwrap();
            assert_eq!(running.status, "running");
            assert!(running.failure.unwrap().0 == previous, "stale claim changed the retained reason");

            assert!(worker.finish_claim(&scope, task_id, &current, &result).await.unwrap());
            let retained = delivery.bridge(&scope, task_id).await.unwrap().unwrap();
            assert_eq!((retained.status.as_str(), retained.attempts, retained.max_attempts), ("dead", 1, 5));
            assert!(retained.run_at.is_none());
            previous = retained.failure.unwrap().0;
            assert_eq!(previous.code, code);
            assert!(previous.message == message, "retained reason must use the fixed operator message for {code}");
        }
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn recorded_failure_announces_a_plain_task_update(pool: PgPool) {
        let (payload, scope) = seed_task(&pool).await;
        let task_id = payload.task_id;
        let recorder = Recorder::new(&pool);
        let worker = SelfFixPrWorker::new(pool.clone(), Arc::new(build_service(&pool)), recorder.clone());
        let failure = SelfFixPolicy::permanent_open_pr_failure(&SelfFixPolicy::github_not_configured()).unwrap();
        let repo = OrchestrationTaskRepository::new(pool.clone());
        let before = repo.find_by_id(&scope, task_id).await.unwrap().row_version;

        enqueue(&pool, &payload).await;
        let claim = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
        assert!(worker.finish_claim(&scope, task_id, &claim, &Err(failure.clone())).await.unwrap());
        assert_eq!(recorder.seen(), vec![(task_id, "self_fix.delivery_changed".to_owned(), None)]);
        assert_eq!(recorder.failure_visible(), vec![true], "the failure is announced only after it commits");
        // Browsers reload on a rowVersion change; the failure changes no other task field.
        let task = repo.find_by_id(&scope, task_id).await.unwrap();
        assert!(task.row_version > before, "the recorded failure must bump the task's row version");
        let frame = crate::domain::orchestration::task_update_broadcast_payload(
            "self_fix.delivery_changed",
            &crate::services::orchestration::task_summary(task, None),
        )
        .to_string();
        assert!(!frame.contains(&failure.message), "the task frame must not carry the failure message");
        assert!(!frame.contains(&failure.code), "the task frame must not carry the failure code");

        // A task that already has a PR, or is not a self-fix task, records and announces nothing.
        for setup in [
            "UPDATE orchestration_tasks SET pr_number = 5 WHERE id = $1",
            "UPDATE orchestration_tasks SET pr_number = NULL, self_fix = false WHERE id = $1",
        ] {
            sqlx::query(setup).bind(task_id).execute(&pool).await.unwrap();
            enqueue(&pool, &payload).await;
            let claim = queue::dequeue(&pool, SELF_FIX_PR_QUEUE, &worker.worker_id).await.unwrap().unwrap();
            assert!(!worker.finish_claim(&scope, task_id, &claim, &Err(failure.clone())).await.unwrap());
        }
        assert_eq!(recorder.seen().len(), 1, "only the recorded failure is announced");
    }
}
