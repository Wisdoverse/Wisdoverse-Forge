//! Migration 109 replaces license keys derived from the license id (#1430).
//!
//! Assertions compare keys as booleans with fixed messages, so a failure never
//! prints a key.

use sqlx::PgPool;
use uuid::Uuid;

async fn seed_license(pool: &PgPool, org: Uuid, id: Uuid, license_key: &str) {
    sqlx::query("INSERT INTO licenses (id, organization_id, license_key, plan_name) VALUES ($1, $2, $3, 'team')")
        .bind(id)
        .bind(org)
        .bind(license_key)
        .execute(pool)
        .await
        .expect("seed license");
}

async fn key_of(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT license_key FROM licenses WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read license key")
}

#[sqlx::test(migrations = false)]
async fn upgrade_replaces_derived_license_keys(pool: PgPool) {
    let mut previous = sqlx::migrate!("./migrations");
    previous.migrations.to_mut().retain(|migration| migration.version <= 108);
    previous.run(&pool).await.unwrap();

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Example', 'example')")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    let (first, second, kept) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let first_derived = format!("legacy-{first}");
    let second_derived = format!("legacy-{second}");
    let kept_key = format!("LIC-TEST-{}", Uuid::new_v4());
    seed_license(&pool, org, first, &first_derived).await;
    seed_license(&pool, org, second, &second_derived).await;
    seed_license(&pool, org, kept, &kept_key).await;

    agentforge_db::run_migrations(&pool).await.unwrap();

    let first_key = key_of(&pool, first).await;
    let second_key = key_of(&pool, second).await;
    assert!(first_key != first_derived, "a key derived from the license id must be replaced");
    assert!(second_key != second_derived, "every derived key must be replaced");
    assert!(
        first_key.starts_with("lic-") && first_key.len() == 68,
        "a replaced key must be 'lic-' plus 64 hex characters"
    );
    assert!(first_key != second_key, "replaced keys must differ between rows");
    assert!(key_of(&pool, kept).await == kept_key, "a key not derived from the id must be untouched");
    let derived_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM licenses WHERE license_key = 'legacy-' || id::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(derived_left, 0, "no derived key may remain");
}
