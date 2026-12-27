//! Self-fix review reaper — backstop that flips `in_review` self-fix tasks to
//! `changes_requested` when the PR has been open longer than the configured
//! review deadline.
//!
//! The happy path is a human reviewer (or an automated review bot) updating
//! `review_status` via the review API before the deadline expires. This worker
//! handles the unhappy path: PRs that are never reviewed, where the reviewer
//! disappears, or where the GitHub webhook delivery that would have updated the
//! status was dropped.
//!
//! When a task is reaped, its `review_status` moves from `in_review` to
//! `changes_requested`. The self-fix loop's dispatch logic treats
//! `changes_requested` as a signal to re-queue the task for another fix
//! attempt, so a reaped task is not permanently dead — it re-enters the queue
//! for a fresh pass.

use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::watch;

/// Describe + prime self-fix review reaper metrics at zero so Prometheus scrape
/// returns the metric even before any event fires. `describe_*` sets help
/// text only; an explicit `increment(0)` primes the sample so dashboards
/// render from t=0 instead of "metric not found".
pub fn register_metrics() {
    metrics::describe_counter!(
        "agentforge_self_fix_review_reaped_total",
        "Self-fix tasks whose in_review status was reaped past the review deadline (rate>0 means PRs are not being reviewed in time)."
    );
    metrics::describe_counter!(
        "agentforge_self_fix_review_reaper_tick_errors_total",
        "Self-fix review reaper tick failures (DB errors during the reap pass)."
    );
    // Prime so the metric exists on /metrics before first event.
    metrics::counter!("agentforge_self_fix_review_reaped_total").increment(0);
    metrics::counter!("agentforge_self_fix_review_reaper_tick_errors_total").increment(0);
}

/// Reaper SQL — kept as a `pub(crate) const` so the query-shape unit test can
/// pin the filter conditions. The `make_interval(secs => $1)` form takes a
/// `FLOAT8` binding; callers pass the bounded deadline in whole seconds
/// (default 604800 = 7 days, range 1 hour to 30 days).
///
/// Only `in_review` tasks are touched — `approved` and `merged` tasks must
/// never be regressed, and `changes_requested` tasks are already in the
/// re-queue pipeline.
pub(crate) const REAP_STUCK_REVIEWS_SQL: &str = "UPDATE orchestration_tasks \
    SET review_status = 'changes_requested', updated_at = NOW() \
    WHERE self_fix = TRUE \
    AND review_status = 'in_review' \
    AND review_opened_at IS NOT NULL \
    AND review_opened_at < NOW() - make_interval(secs => $1)";

/// Default reaper cadence. 5 minutes matches `dependency_reconcile` — slow
/// enough not to add measurable load (<1 query/5 min per server) and fast
/// enough to detect expired reviews within a reasonable operator reaction
/// window. The actual deadline is driven by `AppConfig::self_fix_review_deadline_secs`
/// (default 7 days), so the check cadence is irrelevant to correctness.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(300);

/// Bounds of the review deadline. They live here, in a protected file, so
/// configuration alone cannot keep an unreviewed task approvable (`in_review`)
/// indefinitely, nor expire reviews almost immediately.
pub const MIN_REVIEW_DEADLINE_SECS: u64 = 60 * 60; // 1 hour
pub const MAX_REVIEW_DEADLINE_SECS: u64 = 30 * 24 * 60 * 60; // 30 days

/// Clamp the configured deadline into the bounds above, warning once per
/// process when the configured value is out of range.
fn bounded_deadline_secs(configured: u64) -> u64 {
    static WARNED: std::sync::Once = std::sync::Once::new();
    let used = configured.clamp(MIN_REVIEW_DEADLINE_SECS, MAX_REVIEW_DEADLINE_SECS);
    if used != configured {
        WARNED.call_once(|| {
            tracing::warn!(
                setting = "SELF_FIX_REVIEW_DEADLINE_SECS",
                configured,
                used,
                "self-fix: review deadline is outside {MIN_REVIEW_DEADLINE_SECS}..={MAX_REVIEW_DEADLINE_SECS} seconds; using the nearest bound"
            );
        });
    }
    used
}

pub struct SelfFixReviewReaperWorker {
    pool: PgPool,
    deadline_secs: u64,
    interval: Duration,
}

impl SelfFixReviewReaperWorker {
    pub fn new(pool: PgPool, deadline_secs: u64) -> Self {
        Self { pool, deadline_secs: bounded_deadline_secs(deadline_secs), interval: DEFAULT_INTERVAL }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Run the reaper loop until shutdown is signalled. Each tick scans once
    /// and logs how many tasks it reaped.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        tracing::info!(
            interval_secs = self.interval.as_secs(),
            deadline_secs = self.deadline_secs,
            "self-fix review reaper worker started"
        );
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() { break; }
                }
                _ = ticker.tick() => {
                    match Self::tick(&self.pool, self.deadline_secs).await {
                        Ok(0) => {}
                        Ok(n) => {
                            tracing::warn!(
                                reaped = n,
                                deadline_secs = self.deadline_secs,
                                "self-fix review reaper flipped stuck in_review tasks to changes_requested"
                            );
                            metrics::counter!("agentforge_self_fix_review_reaped_total").increment(n);
                        }
                        Err(err) => {
                            tracing::error!(error = ?err, "self-fix review reaper tick failed");
                            metrics::counter!("agentforge_self_fix_review_reaper_tick_errors_total").increment(1);
                        }
                    }
                }
            }
        }
        tracing::info!("self-fix review reaper worker shut down");
    }

    /// Single-shot reaper pass. Exposed for tests and one-off backfill.
    /// The deadline is bounded here too, so every caller gets the same range.
    /// Returns the number of tasks reaped.
    pub async fn tick(pool: &PgPool, deadline_secs: u64) -> sqlx::Result<u64> {
        let deadline_secs = bounded_deadline_secs(deadline_secs);
        let result = sqlx::query(REAP_STUCK_REVIEWS_SQL).bind(deadline_secs as f64).execute(pool).await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use sqlx::types::Uuid;

    use super::{REAP_STUCK_REVIEWS_SQL, register_metrics};

    /// Verify that `register_metrics` can be called without panicking.
    #[test]
    fn register_metrics_primes_series() {
        register_metrics();
    }

    /// Pin the SQL shape so a future "simplification" cannot accidentally
    /// include approved/merged tasks or drop the self_fix guard.
    #[test]
    fn reap_sql_pins_filter_conditions() {
        assert!(
            REAP_STUCK_REVIEWS_SQL.contains("review_status = 'in_review'"),
            "reaper must only touch in_review rows"
        );
        assert!(REAP_STUCK_REVIEWS_SQL.contains("self_fix = TRUE"), "reaper must only touch self_fix tasks");
        assert!(
            REAP_STUCK_REVIEWS_SQL.contains("review_opened_at"),
            "reaper must use review_opened_at as the age predicate"
        );
        assert!(!REAP_STUCK_REVIEWS_SQL.contains("'approved'"), "reaper must NOT touch approved tasks");
        assert!(!REAP_STUCK_REVIEWS_SQL.contains("'merged'"), "reaper must NOT touch merged tasks");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_state_machine_review_reaper_expires_only_stale_self_fix_reviews(pool: sqlx::PgPool) {
        use chrono::{Duration, Utc};
        use serde_json::Value;
        use std::collections::{BTreeMap, BTreeSet};

        let org_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();

        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
            .bind(org_id)
            .bind(format!("Reaper Test Org {org_id}"))
            .bind(format!("reaper-test-{org_id}"))
            .execute(&pool)
            .await
            .expect("seed org");

        sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
            .bind(user_id)
            .bind(format!("reaper-{user_id}@example.com"))
            .execute(&pool)
            .await
            .expect("seed user");

        let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT NOW()").fetch_one(&pool).await.unwrap();
        let old_update = now - Duration::days(2);
        let mut expired = BTreeSet::new();
        for self_fix in [false, true] {
            for status in [
                None,
                Some("in_review"),
                Some("approved"),
                Some("changes_requested"),
                Some("merged"),
                Some("pending"),
                Some("rejected"),
                Some("sensitive_blocked"),
            ] {
                for (opened, is_expired) in [
                    (Some(now - Duration::hours(3)), true),
                    (Some(now - Duration::hours(1)), false),
                    (Some(now + Duration::days(1)), false),
                    (None, false),
                ] {
                    let id = Uuid::new_v4();
                    sqlx::query(
                        "INSERT INTO orchestration_tasks
                         (id, organization_id, title, status, created_by, self_fix, review_status, review_opened_at, updated_at)
                         VALUES ($1, $2, 'review reaper property', 'completed', $3, $4, $5, $6, $7)",
                    )
                    .bind(id)
                    .bind(org_id)
                    .bind(user_id)
                    .bind(self_fix)
                    .bind(status)
                    .bind(opened)
                    .bind(old_update)
                    .execute(&pool)
                    .await
                    .unwrap();
                    if self_fix && status == Some("in_review") && is_expired {
                        expired.insert(id);
                    }
                }
            }
        }

        async fn rows(pool: &sqlx::PgPool) -> BTreeMap<Uuid, Value> {
            sqlx::query_as::<_, (Uuid, Value)>("SELECT id, to_jsonb(t) FROM orchestration_tasks t")
                .fetch_all(pool)
                .await
                .unwrap()
                .into_iter()
                .collect()
        }

        let mut expected = rows(&pool).await;
        assert_eq!(expected.len(), 64);
        let reaped = super::SelfFixReviewReaperWorker::tick(&pool, 7200).await.unwrap();
        assert_eq!(reaped, expired.len() as u64);
        let after = rows(&pool).await;
        for id in expired {
            let row = expected.get_mut(&id).unwrap();
            let updated: chrono::DateTime<Utc> = serde_json::from_value(after[&id]["updated_at"].clone()).unwrap();
            assert!(updated >= now, "reaped row {id} must update its timestamp");
            row["row_version"] = Value::from(row["row_version"].as_i64().unwrap() + 1);
            row["updated_at"] = after[&id]["updated_at"].clone();
            row["review_status"] = Value::String("changes_requested".into());
        }
        assert_eq!(after, expected);
        assert_eq!(super::SelfFixReviewReaperWorker::tick(&pool, 7200).await.unwrap(), 0);
        assert_eq!(rows(&pool).await, after);
    }

    /// Seed one org, user and self-fix task `in_review` since `opened_at`.
    async fn seed_review(pool: &sqlx::PgPool, opened_at: chrono::DateTime<chrono::Utc>) -> sqlx::types::Uuid {
        let (org_id, user_id, task_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
            .bind(org_id)
            .bind(format!("Reaper Bound Org {org_id}"))
            .bind(format!("reaper-bound-{org_id}"))
            .execute(pool)
            .await
            .expect("seed org");
        sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
            .bind(user_id)
            .bind(format!("reaper-{user_id}@example.com"))
            .execute(pool)
            .await
            .expect("seed user");
        sqlx::query(
            "INSERT INTO orchestration_tasks \
             (id, organization_id, title, status, created_by, self_fix, review_status, review_opened_at) \
             VALUES ($1, $2, 'bound', 'completed', $3, TRUE, 'in_review', $4)",
        )
        .bind(task_id)
        .bind(org_id)
        .bind(user_id)
        .bind(opened_at)
        .execute(pool)
        .await
        .expect("seed task");
        task_id
    }

    async fn review_status(pool: &sqlx::PgPool, id: Uuid) -> String {
        sqlx::query_scalar("SELECT review_status FROM orchestration_tasks WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The configured deadline is bounded to 1 hour..=30 days inside the reaper.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn tick_bounds_the_configured_deadline(pool: sqlx::PgPool) {
        use super::SelfFixReviewReaperWorker as Reaper;
        let now = chrono::Utc::now();
        let month_old = seed_review(&pool, now - chrono::Duration::days(31)).await;
        let half_hour_old = seed_review(&pool, now - chrono::Duration::minutes(30)).await;

        // A one-year setting still expires a review older than the 30-day maximum.
        assert_eq!(Reaper::tick(&pool, 365 * 24 * 60 * 60).await.unwrap(), 1, "the 30-day maximum applies");
        assert_eq!(review_status(&pool, month_old).await, "changes_requested");

        // A one-second setting uses the 1-hour minimum: a 30-minute-old review stays open ...
        assert_eq!(Reaper::tick(&pool, 1).await.unwrap(), 0, "the 1-hour minimum applies");
        assert_eq!(review_status(&pool, half_hour_old).await, "in_review");
        // ... and a review older than an hour expires.
        let two_hours_old = seed_review(&pool, now - chrono::Duration::hours(2)).await;
        assert_eq!(Reaper::tick(&pool, 1).await.unwrap(), 1);
        assert_eq!(review_status(&pool, two_hours_old).await, "changes_requested");
    }
}
