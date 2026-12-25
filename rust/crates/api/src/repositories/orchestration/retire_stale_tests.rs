//! Runtime tests for batch retirement of stale tasks.
#![cfg(test)]

use std::time::Duration;

use super::*;
use crate::test_support::tenant_scope_for_ids;

#[sqlx::test(migrations = "../db/migrations")]
async fn retire_stale_only_touches_untouched_stale_tasks_in_the_group(pool: sqlx::PgPool) {
    let org_id = Uuid::new_v4();
    let other_org = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    for (org, slug) in [(org_id, "retire-org"), (other_org, "retire-other")] {
        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Retire Org', $2)")
            .bind(org)
            .bind(slug)
            .execute(&pool)
            .await
            .expect("seed org");
    }
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind("retire@example.com")
        .execute(&pool)
        .await
        .expect("seed user");

    let group = Uuid::new_v4();
    let same_org_other_group = Uuid::new_v4();
    let other_org_group = Uuid::new_v4();
    for (id, org) in [(group, org_id), (same_org_other_group, org_id), (other_org_group, other_org)] {
        sqlx::query(
            "INSERT INTO groups (id, organization_id, name, description, created_by) VALUES ($1, $2, 'G', 'G', $3)",
        )
        .bind(id)
        .bind(org)
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("seed group");
    }

    let stale = Uuid::new_v4();
    let fresh = Uuid::new_v4();
    let working = Uuid::new_v4();
    let other_in_org = Uuid::new_v4();
    let other = Uuid::new_v4();
    for (id, status, progress, age_days, org, grp) in [
        (stale, "backlog", 0, 10, org_id, Some(group)),
        (fresh, "queued", 0, 0, org_id, Some(group)),
        (working, "working", 55, 10, org_id, Some(group)),
        (other_in_org, "backlog", 0, 10, org_id, Some(same_org_other_group)),
        (other, "backlog", 0, 10, other_org, Some(other_org_group)),
    ] {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, group_id, title, status, priority, \
             created_by, progress, created_at, updated_at) \
             VALUES ($1, $2, $3, 'T', $4, 'normal', $5, $6, \
                     NOW() - ($7 || ' days')::interval, NOW() - ($7 || ' days')::interval)",
        )
        .bind(id)
        .bind(org)
        .bind(grp)
        .bind(status)
        .bind(user_id)
        .bind(progress)
        .bind(age_days)
        .execute(&pool)
        .await
        .expect("seed task");
    }

    let repo = OrchestrationTaskRepository::new(pool.clone());
    let scope = tenant_scope_for_ids(org_id, user_id);
    let ids = repo.retire_stale_tasks(&scope, group, 7, 100).await.expect("retire");
    assert_eq!(ids, vec![stale], "only the untouched stale backlog task is retired");
    let foreign_ids = repo.retire_stale_tasks(&scope, other_org_group, 7, 100).await.expect("retire foreign group");
    assert!(foreign_ids.is_empty());

    async fn read_status(pool: &PgPool, id: Uuid) -> String {
        sqlx::query_scalar::<_, String>("SELECT status FROM orchestration_tasks WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("read status")
    }
    assert_eq!(read_status(&pool, stale).await, "canceled");
    assert_eq!(read_status(&pool, fresh).await, "queued", "fresh tasks are kept");
    assert_eq!(read_status(&pool, working).await, "working", "started tasks are kept");
    assert_eq!(read_status(&pool, other_in_org).await, "backlog", "other groups in the same org are untouched");
    assert_eq!(read_status(&pool, other).await, "backlog", "other-org tasks are untouched");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retire_stale_respects_batch_limit(pool: sqlx::PgPool) {
    let org_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Retire Org', $2)")
        .bind(org_id)
        .bind("retire-batch")
        .execute(&pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind("retire2@example.com")
        .execute(&pool)
        .await
        .expect("seed user");
    let group = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO groups (id, organization_id, name, description, created_by) VALUES ($1, $2, 'G', 'G', $3)",
    )
    .bind(group)
    .bind(org_id)
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("seed group");
    for _ in 0..5 {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, group_id, title, status, priority, \
             created_by, progress, created_at, updated_at) \
             VALUES ($1, $2, $3, 'T', 'backlog', 'normal', $4, 0, \
                     NOW() - interval '10 days', NOW() - interval '10 days')",
        )
        .bind(Uuid::new_v4())
        .bind(org_id)
        .bind(group)
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("seed backlog");
    }

    let repo = OrchestrationTaskRepository::new(pool.clone());
    let scope = tenant_scope_for_ids(org_id, user_id);
    let ids = repo.retire_stale_tasks(&scope, group, 7, 2).await.expect("retire capped");
    assert_eq!(ids.len(), 2, "batch limit caps the sweep");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retire_stale_rechecks_a_row_changed_while_it_waited(pool: sqlx::PgPool) {
    assert_retirement_recheck(
        pool,
        "UPDATE orchestration_tasks SET progress = 10, task_images_cleaned_at = NOW() WHERE id = $1",
        10,
        true,
    )
    .await;
}

#[sqlx::test(migrations = "../db/migrations")]
async fn retire_stale_rechecks_a_row_refreshed_while_it_waited(pool: sqlx::PgPool) {
    assert_retirement_recheck(pool, "UPDATE orchestration_tasks SET updated_at = NOW() WHERE id = $1", 0, false).await;
}

async fn assert_retirement_recheck(pool: PgPool, edit_sql: &str, expected_progress: i16, keeps_seed_timestamp: bool) {
    let org_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Retire Org', 'retire-race')")
        .bind(org_id)
        .execute(&pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'retire3@example.com')")
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("seed user");
    let group = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO groups (id, organization_id, name, description, created_by) VALUES ($1, $2, 'G', 'G', $3)",
    )
    .bind(group)
    .bind(org_id)
    .bind(user_id)
    .execute(&pool)
    .await
    .expect("seed group");
    let edited = Uuid::new_v4();
    let control = Uuid::new_v4();
    for id in [edited, control] {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id, organization_id, group_id, title, status, priority, \
             created_by, progress, created_at, updated_at) \
             VALUES ($1, $2, $3, 'T', 'queued', 'normal', $4, 0, \
                     NOW() - interval '10 days', NOW() - interval '10 days')",
        )
        .bind(id)
        .bind(org_id)
        .bind(group)
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("seed stale task");
    }

    let mut hold = pool.begin().await.expect("begin holder");
    let hold_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *hold).await.expect("pid");
    sqlx::query(edit_sql).bind(edited).execute(&mut *hold).await.expect("edit held row");
    let task_state = "SELECT status, progress, updated_at = created_at,
                             updated_at < NOW() - interval '7 days', canceled_at IS NULL
                      FROM orchestration_tasks WHERE id = $1 AND organization_id = $2 AND group_id = $3";
    let after_edit: (String, i16, bool, bool, bool) = sqlx::query_as(task_state)
        .bind(edited)
        .bind(org_id)
        .bind(group)
        .fetch_one(&mut *hold)
        .await
        .expect("read edited task in holder");
    assert_eq!(
        after_edit,
        ("queued".into(), expected_progress, keeps_seed_timestamp, keeps_seed_timestamp, true),
        "edit must change only the intended retirement predicate"
    );

    let repo = OrchestrationTaskRepository::new(pool.clone());
    let scope = tenant_scope_for_ids(org_id, user_id);
    let retiring = tokio::spawn(async move { repo.retire_stale_tasks(&scope, group, 7, 2).await });
    let blocked = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                   WHERE datname = current_database()
                                     AND query LIKE 'UPDATE orchestration_tasks%RETURNING id'
                                     AND $1 = ANY(pg_blocking_pids(pid)))";
    tokio::time::timeout(Duration::from_secs(20), async {
        while !sqlx::query_scalar::<_, bool>(blocked).bind(hold_pid).fetch_one(&pool).await.expect("lock probe") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("retirement must wait on the held row lock");
    hold.commit().await.expect("commit concurrent edit");

    let ids = retiring.await.expect("join retirement").expect("retire");
    assert_eq!(ids, vec![control], "only the still-eligible task should be retired");
    let after_retirement: (String, i16, bool, bool, bool) = sqlx::query_as(task_state)
        .bind(edited)
        .bind(org_id)
        .bind(group)
        .fetch_one(&pool)
        .await
        .expect("reread edited task after retirement");
    assert_eq!(after_retirement, after_edit);
}
