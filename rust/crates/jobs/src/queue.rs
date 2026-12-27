//! Queue operations: enqueue, dequeue, complete, fail, release stale locks.
//!
//! Uses the `FOR UPDATE SKIP LOCKED` pattern for safe concurrent job processing
//! across multiple worker instances without contention.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// A job entry fetched from the `job_queue` table.
///
/// Re-exported from `agentforge_db::entities::JobQueueEntry` would also work,
/// but we define a local type to keep the jobs crate self-contained for its API.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize, serde::Deserialize)]
pub struct JobEntry {
    pub id: Uuid,
    pub queue: String,
    pub payload: Value,
    pub status: String,
    pub priority: i32,
    pub run_at: DateTime<Utc>,
    pub attempts: i32,
    pub max_attempts: i32,
    pub locked_by: Option<String>,
    pub locked_at: Option<DateTime<Utc>>,
    pub unique_key: Option<String>,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Enqueue a new job into the specified queue.
///
/// If `unique_key` is provided and a job with that key already exists, the insert
/// is silently skipped (ON CONFLICT DO NOTHING). Returns `None` in that case.
///
/// NOTE: The `unique_key` ON CONFLICT clause requires a partial unique index,
/// added in migration 068 (`idx_job_queue_unique_key`):
/// ```sql
/// CREATE UNIQUE INDEX idx_job_queue_unique_key
///     ON job_queue(unique_key) WHERE unique_key IS NOT NULL;
/// ```
pub async fn enqueue(
    pool: &PgPool,
    queue: &str,
    payload: Value,
    priority: i32,
    run_at: Option<DateTime<Utc>>,
    unique_key: Option<&str>,
    max_attempts: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    let run_at = run_at.unwrap_or_else(Utc::now);
    let id = sqlx::query_scalar::<_, Uuid>(
        r#"INSERT INTO job_queue (queue, payload, priority, run_at, unique_key, max_attempts)
           VALUES ($1, $2, $3, $4, $5, $6)
           ON CONFLICT (unique_key) WHERE unique_key IS NOT NULL DO NOTHING
           RETURNING id"#,
    )
    .bind(queue)
    .bind(&payload)
    .bind(priority)
    .bind(run_at)
    .bind(unique_key)
    .bind(max_attempts)
    .fetch_optional(pool)
    .await?;
    Ok(id)
}

/// Transactional sibling of [`enqueue`]. Inserts the job using the caller's
/// transaction so the enqueue commits atomically with the surrounding write
/// (e.g. a task completion). The job row itself is the durable trigger record —
/// no separate outbox/relay is needed for in-process workers.
pub async fn enqueue_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    queue: &str,
    payload: Value,
    priority: i32,
    run_at: Option<DateTime<Utc>>,
    unique_key: Option<&str>,
    max_attempts: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    let run_at = run_at.unwrap_or_else(Utc::now);
    let id = sqlx::query_scalar::<_, Uuid>(
        r#"INSERT INTO job_queue (queue, payload, priority, run_at, unique_key, max_attempts)
           VALUES ($1, $2, $3, $4, $5, $6)
           ON CONFLICT (unique_key) WHERE unique_key IS NOT NULL DO NOTHING
           RETURNING id"#,
    )
    .bind(queue)
    .bind(&payload)
    .bind(priority)
    .bind(run_at)
    .bind(unique_key)
    .bind(max_attempts)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(id)
}

/// Dequeue and lock the next available job from the specified queue.
///
/// Uses `FOR UPDATE SKIP LOCKED` to avoid contention between concurrent workers.
/// Jobs are ordered by priority (descending) then creation time (ascending).
/// Only jobs with `status = 'pending'` and `run_at <= now()` are considered.
pub async fn dequeue(pool: &PgPool, queue: &str, worker_id: &str) -> Result<Option<JobEntry>, sqlx::Error> {
    let job = sqlx::query_as::<_, JobEntry>(
        r#"UPDATE job_queue
           SET status = 'running', locked_by = $2, locked_at = now()
           WHERE id = (
               SELECT id FROM job_queue
               WHERE queue = $1 AND status = 'pending' AND run_at <= now()
               ORDER BY priority DESC, created_at ASC
               FOR UPDATE SKIP LOCKED
               LIMIT 1
           )
           RETURNING *"#,
    )
    .bind(queue)
    .bind(worker_id)
    .fetch_optional(pool)
    .await?;
    Ok(job)
}

/// Mark a job as completed by deleting it from the queue.
pub async fn complete(pool: &PgPool, job_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM job_queue WHERE id = $1").bind(job_id).execute(pool).await?;
    Ok(())
}

/// Lock the current claim for a transaction that writes related state.
pub async fn lock_claimed_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job: &JobEntry,
) -> Result<bool, sqlx::Error> {
    let id = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM job_queue WHERE id = $1 AND queue = $2 AND status = 'running' AND locked_by = $3 \
         AND locked_at = $4 AND payload = $5 AND unique_key IS NOT DISTINCT FROM $6 FOR UPDATE",
    )
    .bind(job.id)
    .bind(&job.queue)
    .bind(job.locked_by.as_deref())
    .bind(job.locked_at)
    .bind(&job.payload)
    .bind(job.unique_key.as_deref())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(id.is_some())
}

/// Acknowledge a particular claim, optionally inside the caller's transaction.
pub async fn complete_claimed<'e>(executor: impl sqlx::PgExecutor<'e>, job: &JobEntry) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM job_queue WHERE id = $1 AND queue = $2 AND status = 'running' AND locked_by = $3 \
         AND locked_at = $4 AND payload = $5 AND unique_key IS NOT DISTINCT FROM $6",
    )
    .bind(job.id)
    .bind(&job.queue)
    .bind(job.locked_by.as_deref())
    .bind(job.locked_at)
    .bind(&job.payload)
    .bind(job.unique_key.as_deref())
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Mark a job as failed after a real handler error. This is the single place
/// that consumes a retry attempt (claiming via [`dequeue`] does not), so a
/// worker crash before `fail` does not burn one of the job's retries.
///
/// `attempts` is incremented; if the new count reaches `max_attempts` the job
/// moves to `dead`, otherwise it is rescheduled with exponential backoff
/// (2^attempts seconds, measured against the post-increment count).
pub async fn fail(pool: &PgPool, job_id: Uuid, error_message: &str) -> Result<(), sqlx::Error> {
    fail_job(pool, job_id, error_message, None).await?;
    Ok(())
}

/// Retry only if this claim still owns the job.
pub async fn fail_claimed(pool: &PgPool, job: &JobEntry, error_message: &str) -> Result<bool, sqlx::Error> {
    let (Some(owner), Some(claimed_at)) = (job.locked_by.as_deref(), job.locked_at) else {
        return Ok(false);
    };
    fail_job(pool, job.id, error_message, Some((owner, claimed_at))).await
}

async fn fail_job(
    pool: &PgPool,
    job_id: Uuid,
    error_message: &str,
    claim: Option<(&str, DateTime<Utc>)>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        r#"UPDATE job_queue SET
            attempts = attempts + 1,
            status = CASE
                WHEN attempts + 1 >= max_attempts THEN 'dead'
                ELSE 'pending'
            END,
            error_message = $2,
            locked_by = NULL,
            locked_at = NULL,
            run_at = CASE
                WHEN attempts + 1 >= max_attempts THEN run_at
                ELSE now() + make_interval(secs => power(2, attempts + 1))
            END
           WHERE id = $1 AND ($3::text IS NULL OR (status = 'running' AND locked_by = $3 AND locked_at = $4))"#,
    )
    .bind(job_id)
    .bind(error_message)
    .bind(claim.map(|(owner, _)| owner))
    .bind(claim.map(|(_, claimed_at)| claimed_at))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Release stale locks where a worker has held a job longer than the timeout.
///
/// Returns the number of jobs that were released back to `pending` status.
/// This is a safety mechanism for workers that crash without completing or
/// failing. Crucially it does NOT touch `attempts`: a worker that died before
/// reaching [`fail`] was not a real handler failure, so the job keeps its full
/// retry budget when it is re-claimed.
///
/// `timeout_secs` is the minimum lock age (seconds) before a `running` row is
/// considered abandoned. It must exceed the longest legitimate job runtime.
pub async fn release_stale_locks(pool: &PgPool, timeout_secs: u64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        r#"UPDATE job_queue SET
            status = 'pending', locked_by = NULL, locked_at = NULL
           WHERE status = 'running'
             AND locked_at < now() - make_interval(secs => $1)"#,
    )
    .bind(timeout_secs as f64)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_entry_serialization_roundtrip() {
        let job = JobEntry {
            id: Uuid::now_v7(),
            queue: "email".to_string(),
            payload: serde_json::json!({"to": "dev@example.com", "subject": "test"}),
            status: "pending".to_string(),
            priority: 5,
            run_at: Utc::now(),
            attempts: 0,
            max_attempts: 3,
            locked_by: None,
            locked_at: None,
            unique_key: Some("email-123".to_string()),
            error_message: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        let json = serde_json::to_string(&job).unwrap();
        let deserialized: JobEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.id, job.id);
        assert_eq!(deserialized.queue, "email");
        assert_eq!(deserialized.priority, 5);
        assert_eq!(deserialized.payload["to"], "dev@example.com");
    }

    #[test]
    fn job_entry_with_failure_state() {
        let job = JobEntry {
            id: Uuid::now_v7(),
            queue: "webhook".to_string(),
            payload: serde_json::json!({"url": "https://example.com/hook"}),
            status: "dead".to_string(),
            priority: 0,
            run_at: Utc::now(),
            attempts: 3,
            max_attempts: 3,
            locked_by: None,
            locked_at: None,
            unique_key: None,
            error_message: Some("Connection refused".to_string()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        assert_eq!(job.status, "dead");
        assert_eq!(job.attempts, job.max_attempts);
        assert!(job.error_message.is_some());
    }

    #[test]
    fn job_entry_running_state() {
        let now = Utc::now();
        let job = JobEntry {
            id: Uuid::now_v7(),
            queue: "cleanup".to_string(),
            payload: serde_json::json!({}),
            status: "running".to_string(),
            priority: 10,
            run_at: now,
            attempts: 1,
            max_attempts: 5,
            locked_by: Some("worker-01".to_string()),
            locked_at: Some(now),
            unique_key: None,
            error_message: None,
            created_at: now,
            updated_at: now,
        };

        assert_eq!(job.status, "running");
        assert_eq!(job.locked_by.as_deref(), Some("worker-01"));
        assert!(job.locked_at.is_some());
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn enqueue_in_tx_commits_and_is_dequeueable(pool: PgPool) {
        let mut tx = pool.begin().await.unwrap();
        let id = enqueue_in_tx(&mut tx, "self_fix_pr", serde_json::json!({"task_id": "t1"}), 0, None, Some("uk-1"), 5)
            .await
            .unwrap();
        assert!(id.is_some());
        tx.commit().await.unwrap();

        let job = dequeue(&pool, "self_fix_pr", "worker-test").await.unwrap();
        assert!(job.is_some(), "committed job must be dequeueable");
        assert_eq!(job.unwrap().queue, "self_fix_pr");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn enqueue_in_tx_rolls_back_with_the_outer_tx(pool: PgPool) {
        let mut tx = pool.begin().await.unwrap();
        enqueue_in_tx(&mut tx, "self_fix_pr", serde_json::json!({}), 0, None, Some("uk-2"), 5).await.unwrap();
        tx.rollback().await.unwrap();

        let job = dequeue(&pool, "self_fix_pr", "worker-test").await.unwrap();
        assert!(job.is_none(), "rolled-back job must not exist");
    }

    /// F045: the unused `job_queue_notify` NOTIFY trigger (and its
    /// `notify_new_job` function) must be dropped by migration 073 — nothing
    /// ever listened on the channel, so it was pure per-insert overhead.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn job_queue_notify_trigger_is_dropped(pool: PgPool) {
        let trigger_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_trigger WHERE tgname = 'job_queue_notify')")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!trigger_exists, "job_queue_notify trigger must be dropped by migration 073");

        let fn_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_proc WHERE proname = 'notify_new_job')")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!fn_exists, "notify_new_job function must be dropped by migration 073");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_migration_schema_jobs_poll_without_new_job_notifications(pool: PgPool) {
        use sqlx::postgres::PgListener;
        use std::time::Duration;

        let fence = "job_queue_test_fence";
        let due = Some(DateTime::<Utc>::UNIX_EPOCH);
        let mut listener = PgListener::connect_with(&pool).await.unwrap();
        listener.listen("new_job").await.unwrap();
        listener.listen(fence).await.unwrap();

        for (commit, direct_priority) in [(false, 1), (false, 3), (true, 1), (true, 3)] {
            let queue = format!("poll_contract_{commit}_{direct_priority}");
            let direct_payload = serde_json::json!({"origin": "direct"});
            let direct =
                enqueue(&pool, &queue, direct_payload.clone(), direct_priority, due, None, 3).await.unwrap().unwrap();

            let transactional_payload = serde_json::json!({"origin": "transaction"});
            let mut tx = pool.begin().await.unwrap();
            let transactional =
                enqueue_in_tx(&mut tx, &queue, transactional_payload.clone(), 2, due, None, 3).await.unwrap().unwrap();
            let mut expected = vec![(direct_priority, direct, direct_payload)];
            if commit {
                tx.commit().await.unwrap();
                expected.push((2, transactional, transactional_payload));
            } else {
                tx.rollback().await.unwrap();
            }
            expected.sort_by_key(|(priority, _, _)| std::cmp::Reverse(*priority));

            for (_, id, payload) in expected {
                let job = dequeue(&pool, &queue, "worker-test").await.unwrap().expect("committed job is pollable");
                assert_eq!(job.id, id, "{queue}");
                assert_eq!(job.payload, payload, "{queue}");
            }
            assert!(dequeue(&pool, &queue, "worker-test").await.unwrap().is_none(), "{queue}");

            // PostgreSQL delivers notifications in commit order, so this marker follows either enqueue.
            sqlx::query("SELECT pg_notify($1, $2)").bind(fence).bind(&queue).execute(&pool).await.unwrap();
            let notification = tokio::time::timeout(Duration::from_secs(5), listener.recv())
                .await
                .expect("committed fence must arrive")
                .unwrap();
            assert_eq!(notification.channel(), fence, "unexpected notification before committed fence for {queue}");
            assert_eq!(notification.payload(), queue);
        }
    }

    /// Helper: read the live `attempts`/`status` of a job row.
    async fn attempts_and_status(pool: &PgPool, id: Uuid) -> (i32, String) {
        sqlx::query_as("SELECT attempts, status FROM job_queue WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("fetch job row")
    }

    /// F046: claiming a job must NOT consume a retry attempt. Only a real
    /// handler failure (`fail`) counts against `max_attempts`. Before this fix
    /// `dequeue` bumped `attempts`, so a worker crash between claim and `fail`
    /// silently burned one of the job's retries.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn dequeue_does_not_consume_attempt(pool: PgPool) {
        enqueue(&pool, "q", serde_json::json!({}), 0, None, None, 3).await.unwrap().unwrap();

        let job = dequeue(&pool, "q", "worker-1").await.unwrap().expect("job should be claimable");
        assert_eq!(job.attempts, 0, "claiming a job must not increment attempts");
        assert_eq!(job.status, "running");
    }

    /// F046: `fail` is the single place that increments `attempts`. The first
    /// failure of a `max_attempts=2` job reschedules it (attempts=1, pending);
    /// the second dead-letters it (attempts=2, dead).
    #[sqlx::test(migrations = "../db/migrations")]
    async fn fail_increments_attempt_then_dead_letters_at_max(pool: PgPool) {
        let id = enqueue(&pool, "q", serde_json::json!({}), 0, None, None, 2).await.unwrap().unwrap();

        dequeue(&pool, "q", "worker-1").await.unwrap().expect("first claim");
        fail(&pool, id, "boom 1").await.unwrap();
        let (attempts, status) = attempts_and_status(&pool, id).await;
        assert_eq!(attempts, 1, "first fail consumes one attempt");
        assert_eq!(status, "pending", "below max -> rescheduled for retry");

        // Make the retry due immediately, then claim + fail again.
        sqlx::query("UPDATE job_queue SET run_at = now() WHERE id = $1").bind(id).execute(&pool).await.unwrap();
        dequeue(&pool, "q", "worker-1").await.unwrap().expect("second claim");
        fail(&pool, id, "boom 2").await.unwrap();
        let (attempts, status) = attempts_and_status(&pool, id).await;
        assert_eq!(attempts, 2, "second fail reaches max");
        assert_eq!(status, "dead", "at max -> dead-lettered");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_concurrency_timing_abandoned_claims_preserve_retry_budget(pool: PgPool) {
        let queue = "self_fix_pr";
        for max_attempts in 1..=3 {
            for abandonments in 0..=2 {
                let id =
                    enqueue(&pool, queue, serde_json::json!({"task_id": Uuid::now_v7()}), 0, None, None, max_attempts)
                        .await
                        .unwrap()
                        .unwrap();
                for failures in 0..max_attempts {
                    sqlx::query("UPDATE job_queue SET run_at = now() - interval '1 minute' WHERE id = $1")
                        .bind(id)
                        .execute(&pool)
                        .await
                        .unwrap();

                    for _ in 0..abandonments {
                        let job =
                            dequeue(&pool, queue, "stopped-worker").await.unwrap().expect("claim before abandonment");
                        assert_eq!((job.id, job.attempts), (id, failures));
                        assert_eq!(release_stale_locks(&pool, 60).await.unwrap(), 0, "fresh claim survives");
                        sqlx::query("UPDATE job_queue SET locked_at = now() - interval '1 hour' WHERE id = $1")
                            .bind(id)
                            .execute(&pool)
                            .await
                            .unwrap();
                        assert_eq!(release_stale_locks(&pool, 60).await.unwrap(), 1);
                        let row: (i32, String, bool) = sqlx::query_as(
                            "SELECT attempts, status, locked_by IS NULL AND locked_at IS NULL FROM job_queue WHERE id = $1",
                        ).bind(id).fetch_one(&pool).await.unwrap();
                        assert_eq!(row, (failures, "pending".to_string(), true));
                        assert_eq!(release_stale_locks(&pool, 60).await.unwrap(), 0, "already released");
                    }

                    let live = dequeue(&pool, queue, "live-worker").await.unwrap().expect("claim for handler");
                    assert_eq!((live.id, live.attempts), (id, failures));
                    let error = format!("handler failure {}", failures + 1);
                    assert!(fail_claimed(&pool, &live, &error).await.unwrap());
                    let row: (i32, String, Option<String>, bool) = sqlx::query_as(
                        "SELECT attempts, status, error_message, locked_by IS NULL AND locked_at IS NULL FROM job_queue WHERE id = $1",
                    ).bind(id).fetch_one(&pool).await.unwrap();
                    let expected = if failures + 1 == max_attempts { "dead" } else { "pending" };
                    assert_eq!(row, (failures + 1, expected.to_string(), Some(error), true));
                }
                assert!(dequeue(&pool, queue, "live-worker").await.unwrap().is_none(), "dead job cannot be claimed");
            }
        }
    }
}
