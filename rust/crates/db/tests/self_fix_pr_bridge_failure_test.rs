//! Upgrade a database with an existing task and a pending PR Bridge job.

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrations = false)]
async fn upgrade_preserves_existing_task_and_bridge_job(pool: PgPool) {
    let mut previous = sqlx::migrate!("./migrations");
    previous.migrations.to_mut().retain(|migration| migration.version <= 106);
    previous.run(&pool).await.unwrap();

    let org = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Example', 'example')")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'dev@example.com')")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let task: Uuid = sqlx::query_scalar(
        "INSERT INTO orchestration_tasks (organization_id, title, created_by, status, self_fix)
         VALUES ($1, 'Example task', $2, 'completed', true) RETURNING id",
    )
    .bind(org)
    .bind(user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let job_payload = json!({"org_id": org, "task_id": task});
    sqlx::query("INSERT INTO job_queue (queue, payload, unique_key, attempts) VALUES ('self_fix_pr', $1, $2, 2)")
        .bind(&job_payload)
        .bind(task.to_string())
        .execute(&pool)
        .await
        .unwrap();

    agentforge_db::run_migrations(&pool).await.unwrap();

    let state: (String, Option<Value>) =
        sqlx::query_as("SELECT status, pr_bridge_failure FROM orchestration_tasks WHERE id = $1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, ("completed".into(), None));
    let job: (String, i32, Value) =
        sqlx::query_as("SELECT status, attempts, payload FROM job_queue WHERE unique_key = $1")
            .bind(task.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(job, ("pending".into(), 2, job_payload));
}
