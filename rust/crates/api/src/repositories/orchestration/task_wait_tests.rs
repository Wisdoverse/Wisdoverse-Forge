//! Runtime tests for the queued-time prediction queries on
//! [`OrchestrationTaskRepository`] (queue snapshot + median duration).
//!
//! `sqlx::test` creates a fresh database per test from the crate migrations,
//! so these are the authoritative checks for the exact SQL the service runs.
#![cfg(test)]

use super::*;
use crate::test_support::tenant_scope_for_ids;

/// The queue snapshot must match the auto-dispatcher drain order (urgent
/// first, then age) and the median must ignore zero-duration edge rows and
/// other-tenant rows.
#[sqlx::test(migrations = "../db/migrations")]
async fn queue_positions_and_typical_duration_are_tenant_scoped(pool: sqlx::PgPool) {
    let org_id = Uuid::new_v4();
    let other_org = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let other_user = Uuid::new_v4();
    for (org, user, slug) in [(org_id, user_id, "wait-org"), (other_org, other_user, "wait-other")] {
        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Wait Org', $2)")
            .bind(org)
            .bind(slug)
            .execute(&pool)
            .await
            .expect("seed org");
        sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
            .bind(user)
            .bind(format!("u-{org}@example.com"))
            .execute(&pool)
            .await
            .expect("seed user");
    }

    // Completed history: 60s + 120s + 180s -> median 120s. A zero-duration
    // edge row (same org) and the other org's fast task must not skew it.
    let completed = Uuid::new_v4();
    for (id, secs) in [(completed, 60), (Uuid::new_v4(), 120), (Uuid::new_v4(), 180), (Uuid::new_v4(), 0)] {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, title, status, priority, \
            created_by, started_at, completed_at, created_at, updated_at) \
            VALUES ($1, $2, 'Done', 'completed', 'normal', $3, \
            NOW() - ($4 || ' seconds')::interval, NOW(), NOW() - interval '3 days', NOW())",
        )
        .bind(id)
        .bind(org_id)
        .bind(user_id)
        .bind(secs)
        .execute(&pool)
        .await
        .expect("seed completed");
    }
    sqlx::query(
        "INSERT INTO orchestration_tasks (id, organization_id, title, status, priority, \
        created_by, started_at, completed_at, created_at, updated_at) \
        VALUES ($1, $2, 'Other fast', 'completed', 'normal', $3, \
        NOW() - interval '1 second', NOW(), NOW(), NOW())",
    )
    .bind(Uuid::new_v4())
    .bind(other_org)
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("seed other org completed");

    let repo = OrchestrationTaskRepository::new(pool.clone());
    let scope = tenant_scope_for_ids(org_id, user_id);
    let typical = repo.typical_wait_seconds(&scope).await.expect("median");
    assert_eq!(typical, Some(120), "median of 60/120/180 plus a 0s edge row");

    // Queued order: urgent (oldest) first, then normals by age; the other
    // org's urgent task is excluded entirely.
    let urgent = Uuid::new_v4();
    let normal_older = Uuid::new_v4();
    let normal_newer = Uuid::new_v4();
    for (id, priority, age) in [(urgent, "urgent", 2), (normal_older, "normal", 1), (normal_newer, "normal", 0)] {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, title, status, priority, \
            created_by, created_at, updated_at) \
            VALUES ($1, $2, 'Waiting', 'queued', $3, $4, NOW() - ($5 || ' hours')::interval, NOW())",
        )
        .bind(id)
        .bind(org_id)
        .bind(priority)
        .bind(user_id)
        .bind(age)
        .execute(&pool)
        .await
        .expect("seed queued");
    }
    let foreign_queued = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO orchestration_tasks (id, organization_id, title, status, priority, \
        created_by, created_at, updated_at) \
        VALUES ($1, $2, 'Other queued', 'queued', 'urgent', $3, NOW() - interval '10 hours', NOW())",
    )
    .bind(foreign_queued)
    .bind(other_org)
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("seed other queued");

    let mut positions = repo
        .queued_task_positions(&scope, &[normal_newer, normal_newer, normal_older, completed, foreign_queued])
        .await
        .expect("queue positions");
    positions.sort_unstable_by_key(|(_, position)| *position);
    assert_eq!(positions, vec![(normal_older, 2), (normal_newer, 3)]);

    sqlx::query("UPDATE orchestration_tasks SET status = 'working' WHERE id = $1")
        .bind(normal_older)
        .execute(&pool)
        .await
        .expect("start older task after snapshot");
    let positions =
        repo.queued_task_positions(&scope, &[normal_newer, normal_older]).await.expect("current queue positions");
    assert_eq!(positions, vec![(normal_newer, 2)]);
}
