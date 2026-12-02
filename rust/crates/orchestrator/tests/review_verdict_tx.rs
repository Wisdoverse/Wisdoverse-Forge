use sqlx::PgPool;

use agentforge_orchestrator::review::{
    PgReviewStore, ReviewComment, ReviewError, ReviewState, Store as ReviewStore, VerdictError, apply_review_verdict,
};
use agentforge_orchestrator::task::TaskState;

async fn seed_human(pool: &PgPool, org_id: &str, user_id: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO participants (type, display_name, casdoor_user_id, org_id)
         VALUES ('human', 'test-user', $1, $2)
         RETURNING id::text",
    )
    .bind(user_id)
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed participant")
}

/// Seed a minimal participant, task, and code_review row.
/// Returns (task_id, review_id) as UUID strings.
async fn seed_review_and_task(pool: &PgPool, org_id: &str) -> (String, String) {
    let participant_id = seed_human(pool, org_id, "casdoor-test").await;

    // tasks: state must be 'review' (legal state when a review exists)
    let task_id: String = sqlx::query_scalar(
        "INSERT INTO tasks (title, state, created_by, org_id)
         VALUES ('verdict-tx-task', 'review', CAST($1 AS uuid), $2)
         RETURNING id::text",
    )
    .bind(&participant_id)
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed task");

    // code_reviews: state 'pending'
    let review_id: String = sqlx::query_scalar(
        "INSERT INTO code_reviews (task_id, session_id, diff_ref, state, org_id, created_by)
         VALUES (CAST($1 AS uuid), 'session-tx-test', 'HEAD', 'pending', $2, CAST($3 AS uuid))
         RETURNING id::text",
    )
    .bind(&task_id)
    .bind(org_id)
    .bind(&participant_id)
    .fetch_one(pool)
    .await
    .expect("seed code_review");

    (task_id, review_id)
}

/// Both `code_reviews.state` and `tasks.state` must be updated when apply_verdict
/// succeeds — proving the transaction commits both writes.
#[sqlx::test(migrations = "./migrations")]
async fn apply_verdict_commits_both_review_and_task(pool: PgPool) {
    let org_id = "org-verdict-tx";
    let (task_id, review_id) = seed_review_and_task(&pool, org_id).await;

    let store = PgReviewStore::new(pool.clone());
    store
        .apply_verdict(&review_id, org_id, ReviewState::Approved, &task_id, TaskState::Completed, None)
        .await
        .expect("apply_verdict should succeed");

    let review_state: String = sqlx::query_scalar("SELECT state FROM code_reviews WHERE id = CAST($1 AS uuid)")
        .bind(&review_id)
        .fetch_one(&pool)
        .await
        .expect("fetch review state");
    assert_eq!(review_state, "approved", "code_reviews.state should be 'approved'");

    let task_state: String = sqlx::query_scalar("SELECT state FROM tasks WHERE id = CAST($1 AS uuid)")
        .bind(&task_id)
        .fetch_one(&pool)
        .await
        .expect("fetch task state");
    assert_eq!(task_state, "completed", "tasks.state should be 'completed'");
}

/// When the task_id does not exist, apply_verdict must return Err and the
/// code_reviews row must remain unchanged — proving the transaction rolls back.
#[sqlx::test(migrations = "./migrations")]
async fn apply_verdict_rolls_back_when_task_missing(pool: PgPool) {
    let org_id = "org-verdict-rollback";
    let (_task_id, review_id) = seed_review_and_task(&pool, org_id).await;

    let nonexistent_task_id = "00000000-0000-0000-0000-000000000000";

    let store = PgReviewStore::new(pool.clone());
    let result = store
        .apply_verdict(&review_id, org_id, ReviewState::Approved, nonexistent_task_id, TaskState::Completed, None)
        .await;

    assert!(result.is_err(), "apply_verdict should return Err when task is missing");

    // The review UPDATE must have been rolled back: state still 'pending'.
    let review_state: String = sqlx::query_scalar("SELECT state FROM code_reviews WHERE id = CAST($1 AS uuid)")
        .bind(&review_id)
        .fetch_one(&pool)
        .await
        .expect("fetch review state after rollback");
    assert_eq!(review_state, "pending", "code_reviews.state must still be 'pending' after rollback (atomicity)");
}

/// Helper: read the `created_by` participant uuid of a review (valid FK for
/// `review_comments.author_id`).
async fn review_author(pool: &PgPool, review_id: &str) -> String {
    sqlx::query_scalar("SELECT created_by::text FROM code_reviews WHERE id = CAST($1 AS uuid)")
        .bind(review_id)
        .fetch_one(pool)
        .await
        .expect("fetch review author")
}

fn feedback_comment(review_id: &str, author_id: String, body: &str) -> ReviewComment {
    ReviewComment {
        id: String::new(),
        review_id: review_id.to_string(),
        author_id,
        body: body.to_string(),
        file_path: None,
        line: None,
        created_at: chrono::Utc::now(),
    }
}

/// Reject path: the feedback comment is written inside the verdict transaction,
/// so a successful verdict commits review state, task state, AND the comment.
#[sqlx::test(migrations = "./migrations")]
async fn apply_verdict_with_feedback_commits_comment(pool: PgPool) {
    let org_id = "org-verdict-feedback";
    let (task_id, review_id) = seed_review_and_task(&pool, org_id).await;
    let author = review_author(&pool, &review_id).await;
    let feedback = feedback_comment(&review_id, author, "please fix the failing test");

    let store = PgReviewStore::new(pool.clone());
    store
        .apply_verdict(
            &review_id,
            org_id,
            ReviewState::ChangesRequested,
            &task_id,
            TaskState::ChangesRequested,
            Some(&feedback),
        )
        .await
        .expect("apply_verdict with feedback should succeed");

    let review_state: String = sqlx::query_scalar("SELECT state FROM code_reviews WHERE id = CAST($1 AS uuid)")
        .bind(&review_id)
        .fetch_one(&pool)
        .await
        .expect("fetch review state");
    assert_eq!(review_state, "changes_requested");

    let (count, body): (i64, Option<String>) =
        sqlx::query_as("SELECT COUNT(*), MAX(body) FROM review_comments WHERE review_id = CAST($1 AS uuid)")
            .bind(&review_id)
            .fetch_one(&pool)
            .await
            .expect("fetch comments");
    assert_eq!(count, 1, "exactly one feedback comment committed with the verdict");
    assert_eq!(body.as_deref(), Some("please fix the failing test"));
}

/// Reject path atomicity: when the task UPDATE matches no row the whole tx rolls
/// back — the review stays pending AND no orphan feedback comment is left behind.
#[sqlx::test(migrations = "./migrations")]
async fn apply_verdict_with_feedback_rolls_back_comment_when_task_missing(pool: PgPool) {
    let org_id = "org-verdict-feedback-rollback";
    let (_task_id, review_id) = seed_review_and_task(&pool, org_id).await;
    let author = review_author(&pool, &review_id).await;
    let feedback = feedback_comment(&review_id, author, "orphan-if-not-atomic");
    let nonexistent_task_id = "00000000-0000-0000-0000-000000000000";

    let store = PgReviewStore::new(pool.clone());
    let result = store
        .apply_verdict(
            &review_id,
            org_id,
            ReviewState::ChangesRequested,
            nonexistent_task_id,
            TaskState::ChangesRequested,
            Some(&feedback),
        )
        .await;
    assert!(result.is_err(), "apply_verdict should fail when task is missing");

    let review_state: String = sqlx::query_scalar("SELECT state FROM code_reviews WHERE id = CAST($1 AS uuid)")
        .bind(&review_id)
        .fetch_one(&pool)
        .await
        .expect("fetch review state");
    assert_eq!(review_state, "pending", "review must roll back to pending");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_comments WHERE review_id = CAST($1 AS uuid)")
        .bind(&review_id)
        .fetch_one(&pool)
        .await
        .expect("count comments");
    assert_eq!(count, 0, "no orphan feedback comment after rollback");
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_review_verdict_is_atomic(pool: PgPool) {
    const FEEDBACK: &str = "please fix the failing test";
    // Only the failure cases' existing tasks reject the second UPDATE.
    sqlx::query(
        "ALTER TABLE tasks ADD CONSTRAINT property_fail_verdict_task_update
         CHECK (org_id NOT LIKE 'verdict-property-fail-%' OR state = 'review')",
    )
    .execute(&pool)
    .await
    .expect("install the task failure fixture");

    let store = PgReviewStore::new(pool.clone());
    for initial in [ReviewState::Pending, ReviewState::InReview] {
        for (verdict, next_task, feedback) in [
            (ReviewState::Approved, TaskState::Completed, None),
            (ReviewState::ChangesRequested, TaskState::ChangesRequested, Some(FEEDBACK)),
        ] {
            for fail_task_update in [false, true] {
                let mode = if fail_task_update { "fail" } else { "commit" };
                let case = format!("{mode}-{}-{}", initial.as_str(), verdict.as_str());
                let org_id = format!("verdict-property-{case}");
                let (task_id, review_id) = seed_review_and_task(&pool, &org_id).await;
                let actor_id = seed_human(&pool, &org_id, "property-reviewer").await;
                sqlx::query("UPDATE code_reviews SET state = $1 WHERE id = CAST($2 AS uuid)")
                    .bind(initial.as_str())
                    .bind(&review_id)
                    .execute(&pool)
                    .await
                    .expect("set the initial review state");

                let result = apply_review_verdict(
                    &store, None, &org_id, &actor_id, "human", &review_id, verdict, next_task, feedback,
                )
                .await;
                if fail_task_update {
                    let Err(VerdictError::Review(ReviewError::Internal(message))) = result else {
                        panic!("{case}: expected the task constraint error, got {result:?}");
                    };
                    assert!(message.contains("property_fail_verdict_task_update"), "{case}: {message}");
                } else {
                    assert_eq!(result.expect("apply a valid verdict"), verdict, "{case}");
                }

                let (review_state, task_state): (String, String) = sqlx::query_as(
                    "SELECT review.state, task.state FROM code_reviews review
                     JOIN tasks task ON task.id = review.task_id AND task.org_id = review.org_id
                     WHERE review.id = CAST($1 AS uuid) AND task.id = CAST($2 AS uuid)",
                )
                .bind(&review_id)
                .bind(&task_id)
                .fetch_one(&pool)
                .await
                .expect("read both states after the verdict");
                let (expected_review, expected_task) =
                    if fail_task_update { (initial, TaskState::Review) } else { (verdict, next_task) };
                assert_eq!(review_state, expected_review.as_str(), "{case}: review state");
                assert_eq!(task_state, expected_task.as_str(), "{case}: task state");

                let comments: Vec<(String, String, Option<String>, Option<i32>)> = sqlx::query_as(
                    "SELECT author_id::text, body, file_path, line FROM review_comments
                     WHERE review_id = CAST($1 AS uuid)",
                )
                .bind(&review_id)
                .fetch_all(&pool)
                .await
                .expect("read feedback after the verdict");
                let expected_comments: Vec<_> = feedback
                    .filter(|_| !fail_task_update)
                    .map(|body| (actor_id, body.to_owned(), None, None))
                    .into_iter()
                    .collect();
                assert_eq!(comments, expected_comments, "{case}: exact reject feedback");
            }
        }
    }
}
