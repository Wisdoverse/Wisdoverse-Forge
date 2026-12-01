use std::time::Instant;

use agentforge_jobs::release_task_dependents_in_tx;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

// Use the same fixture on both revisions. Each SQLx test gets its own database.
#[sqlx::test(migrations = "../db/migrations")]
#[ignore = "reference workload; run explicitly on an idle PostgreSQL instance"]
async fn measure_dependency_release(pool: PgPool) {
    let (version, indexed): (i64, bool) = sqlx::query_as(
        "SELECT max(version), EXISTS (
           SELECT 1 FROM pg_index WHERE indexrelid=to_regclass('public.idx_orch_tasks_waiting_dependency_ids') AND indisvalid
         ) FROM _sqlx_migrations",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    println!("migration={version} waiting_dependency_index={indexed}");
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (name,slug) VALUES ('Example','example') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let user: Uuid = sqlx::query_scalar("INSERT INTO users (email) VALUES ('dev@example.com') RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let still_working: Uuid = sqlx::query_scalar(
        "INSERT INTO orchestration_tasks (organization_id,created_by,title,status) VALUES ($1,$2,'Waiting for work','working') RETURNING id",
    ).bind(org).bind(user).fetch_one(&pool).await.unwrap();
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT md5(i::text)::uuid FROM generate_series(1,20) i ORDER BY i")
        .fetch_all(&pool)
        .await
        .unwrap();
    let mut previous = 0;
    println!("history,other_waiting,dependencies,match,p50_us,p95_us");
    for history in [1_000_i32, 10_000, 100_000] {
        sqlx::query(
            "INSERT INTO orchestration_tasks (id,organization_id,created_by,title,status)
             SELECT md5(i::text)::uuid,$1,$2,'History','completed' FROM generate_series($3::int,$4::int) i",
        )
        .bind(org)
        .bind(user)
        .bind(previous + 1)
        .bind(history)
        .execute(&pool)
        .await
        .unwrap();
        previous = history;
        for other_waiting in [0, history / 100] {
            let mut unrelated = ids[11..20].to_vec();
            unrelated.push(still_working);
            sqlx::query(
                "INSERT INTO orchestration_tasks (organization_id,created_by,title,status,blocked_reason,params)
                 SELECT $1,$2,'Other wait','blocked','waiting_dependency',$3 FROM generate_series(1,$4::int)",
            )
            .bind(org)
            .bind(user)
            .bind(json!({"dependency_ids": unrelated}))
            .bind(other_waiting)
            .execute(&pool)
            .await
            .unwrap();
            for (width, matches) in [(1, true), (10, true), (10, false)] {
                let child: Uuid = sqlx::query_scalar(
                    "INSERT INTO orchestration_tasks (organization_id,created_by,title,status,blocked_reason,params)
                     VALUES ($1,$2,'Dependent','blocked','waiting_dependency',$3) RETURNING id",
                )
                .bind(org)
                .bind(user)
                .bind(json!({"dependency_ids": &ids[..width]}))
                .fetch_one(&pool)
                .await
                .unwrap();
                sqlx::query("ANALYZE orchestration_tasks").execute(&pool).await.unwrap();
                let completed = if matches { ids[0] } else { ids[10] };
                let mut samples = Vec::new();
                for iteration in 0..35 {
                    let mut tx = pool.begin().await.unwrap();
                    let start = Instant::now();
                    let released = release_task_dependents_in_tx(&mut tx, org, completed).await.unwrap();
                    let elapsed = start.elapsed().as_micros();
                    assert_eq!(released.len(), usize::from(matches));
                    if let Some(task) = released.first() {
                        assert_eq!(task.id, child);
                        assert_eq!(task.status, "queued");
                    }
                    tx.rollback().await.unwrap();
                    if iteration >= 5 {
                        samples.push(elapsed);
                    }
                }
                samples.sort_unstable();
                println!("{history},{other_waiting},{width},{matches},{},{}", samples[14], samples[28]);
                sqlx::query("DELETE FROM orchestration_tasks WHERE id=$1").bind(child).execute(&pool).await.unwrap();
            }
            sqlx::query("DELETE FROM orchestration_tasks WHERE organization_id=$1 AND status='blocked'")
                .bind(org)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
}
