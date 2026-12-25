//! `run_migrations` moves a legacy-shaped `public.team_invites` out of the way
//! of migration 089 (#1356) and leaves every other database untouched.

use sqlx::PgPool;
use sqlx::migrate::Migrator;
use uuid::Uuid;

/// Apply only the migrations up to and including `version`.
async fn migrate_up_to(pool: &PgPool, version: i64) {
    let all = sqlx::migrate!("./migrations");
    let subset: Vec<_> = all.migrations.iter().filter(|m| m.version <= version).cloned().collect();
    Migrator { migrations: subset.into(), ..sqlx::migrate!("./migrations") }.run(pool).await.unwrap();
}

fn latest_version() -> i64 {
    sqlx::migrate!("./migrations").migrations.iter().map(|m| m.version).max().unwrap()
}

/// Legacy backend shape: no `token_hash`; `serial` id creates
/// `team_invites_id_seq`, and the PK index uses the name 089 also creates.
async fn create_legacy_table(pool: &PgPool, schema: &str, rows: usize) {
    sqlx::raw_sql(&format!(
        "CREATE TABLE {schema}.team_invites (
             id serial PRIMARY KEY,
             team_id text NOT NULL,
             email varchar(255) NOT NULL,
             role varchar(10) NOT NULL DEFAULT 'member',
             token varchar(64) NOT NULL UNIQUE,
             invited_by text,
             created_at timestamptz NOT NULL DEFAULT now()
         )"
    ))
    .execute(pool)
    .await
    .unwrap();
    for i in 0..rows {
        sqlx::query(&format!("INSERT INTO {schema}.team_invites (team_id, email, token) VALUES ('t1', $1, $2)"))
            .bind(format!("user{i}@example.com"))
            .bind(Uuid::new_v4().simple().to_string())
            .execute(pool)
            .await
            .unwrap();
    }
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}")).fetch_one(pool).await.unwrap()
}

async fn has_column(pool: &PgPool, schema: &str, column: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns
                         WHERE table_schema = $1 AND table_name = 'team_invites' AND column_name = $2)",
    )
    .bind(schema)
    .bind(column)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ledger_has(pool: &PgPool, version: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = $1)")
        .bind(version)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Tables in the schemas reconciliation can write to.
async fn reconciled_tables(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT schemaname || '.' || tablename FROM pg_tables
          WHERE schemaname = 'legacy' OR schemaname LIKE 'legacy\\_pre\\_%' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn legacy_table_at_ledger_88_is_moved_and_migrations_apply(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    create_legacy_table(&pool, "public", 2).await;
    // A table referencing the legacy one keeps its foreign key to the moved table.
    sqlx::raw_sql(
        "CREATE TABLE public.legacy_invite_notes (invite_id int NOT NULL REFERENCES team_invites(id));
         INSERT INTO public.legacy_invite_notes SELECT min(id) FROM team_invites;",
    )
    .execute(&pool)
    .await
    .unwrap();

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert_eq!(count(&pool, "legacy_pre_089.team_invites").await, 2, "legacy rows are preserved");
    assert!(has_column(&pool, "legacy_pre_089", "token").await);
    assert!(has_column(&pool, "public", "token_hash").await, "089 created the current shape");
    assert_eq!(count(&pool, "public.team_invites").await, 0);
    assert!(ledger_has(&pool, 89).await);
    assert!(ledger_has(&pool, latest_version()).await);
    let owners: Vec<(String, String)> = sqlx::query_as(
        "SELECT conname::text, conrelid::regclass::text FROM pg_constraint
          WHERE conname IN ('team_invites_pkey', 'team_invites_team_id_email_key') ORDER BY 1, 2",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        owners,
        [
            ("team_invites_pkey".to_owned(), "legacy_pre_089.team_invites".to_owned()),
            ("team_invites_pkey".to_owned(), "team_invites".to_owned()),
            ("team_invites_team_id_email_key".to_owned(), "team_invites".to_owned()),
        ],
        "089 constraint names are free in public once the legacy table moved"
    );
    let fk_target: String = sqlx::query_scalar(
        "SELECT confrelid::regclass::text FROM pg_constraint
          WHERE conrelid = 'public.legacy_invite_notes'::regclass AND contype = 'f'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fk_target, "legacy_pre_089.team_invites", "foreign keys follow the moved table");
    assert_eq!(count(&pool, "public.legacy_invite_notes").await, 1);

    // Second run is a no-op.
    agentforge_db::run_migrations(&pool).await.unwrap();
    assert_eq!(reconciled_tables(&pool).await, ["legacy_pre_089.team_invites"]);
    assert_eq!(count(&pool, "legacy_pre_089.team_invites").await, 2);
    assert_eq!(count(&pool, "public.team_invites").await, 0);
}

#[sqlx::test(migrations = false)]
async fn unrelated_legacy_schema_copy_is_left_alone(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    // Migration 027 dropped `legacy`; an operator may have recreated it.
    sqlx::raw_sql("CREATE SCHEMA legacy").execute(&pool).await.unwrap();
    create_legacy_table(&pool, "legacy", 1).await;
    create_legacy_table(&pool, "public", 2).await;

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert_eq!(reconciled_tables(&pool).await, ["legacy.team_invites", "legacy_pre_089.team_invites"]);
    assert_eq!(count(&pool, "legacy.team_invites").await, 1);
    assert_eq!(count(&pool, "legacy_pre_089.team_invites").await, 2);
    assert!(has_column(&pool, "public", "token_hash").await);
    assert!(ledger_has(&pool, latest_version()).await);
}

#[sqlx::test(migrations = false)]
async fn taken_target_is_refused_without_changes(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    sqlx::raw_sql("CREATE SCHEMA legacy_pre_089").execute(&pool).await.unwrap();
    create_legacy_table(&pool, "legacy_pre_089", 1).await;
    create_legacy_table(&pool, "public", 2).await;

    let err = agentforge_db::run_migrations(&pool).await.unwrap_err();

    assert!(matches!(err, agentforge_db::RunMigrationsError::LegacyTargetExists { .. }), "{err}");
    assert!(err.to_string().contains("legacy_pre_089.team_invites already exists"), "{err}");
    assert_eq!(count(&pool, "legacy_pre_089.team_invites").await, 1);
    assert_eq!(count(&pool, "public.team_invites").await, 2);
    assert!(has_column(&pool, "public", "token").await, "public table untouched");
    assert!(!ledger_has(&pool, 89).await, "migrator did not run");
}

/// No ledger yet: reconciliation runs before 000..027; 027 drops `legacy`
/// with CASCADE but never touches `legacy_pre_089`.
#[sqlx::test(migrations = false)]
async fn legacy_table_without_ledger_survives_migration_027(pool: PgPool) {
    create_legacy_table(&pool, "public", 2).await;

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert_eq!(reconciled_tables(&pool).await, ["legacy_pre_089.team_invites"]);
    assert_eq!(count(&pool, "legacy_pre_089.team_invites").await, 2);
    assert!(has_column(&pool, "public", "token_hash").await);
    assert!(ledger_has(&pool, latest_version()).await);
}

#[sqlx::test(migrations = false)]
async fn fresh_database_has_no_reconciliation_side_effects(pool: PgPool) {
    agentforge_db::run_migrations(&pool).await.unwrap();

    assert!(reconciled_tables(&pool).await.is_empty());
    let extra_schema: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'legacy\\_pre\\_%')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!extra_schema);
    assert!(has_column(&pool, "public", "token_hash").await);
}

#[sqlx::test(migrations = "./migrations")]
async fn current_table_past_089_is_untouched(pool: PgPool) {
    let (org, team, user) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Invite Org', $2)")
        .bind(org)
        .bind(org.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'dev@example.com')")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO teams (id, organization_id, name, slug) VALUES ($1, $2, 'Team', $3)")
        .bind(team)
        .bind(org)
        .bind(team.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO team_invites (organization_id, team_id, email, token_hash, created_by, expires_at)
         VALUES ($1, $2, 'invitee@example.com', 'hash', $3, now() + interval '1 day')",
    )
    .bind(org)
    .bind(team)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    let oid_before: i64 =
        sqlx::query_scalar("SELECT 'public.team_invites'::regclass::oid::bigint").fetch_one(&pool).await.unwrap();

    agentforge_db::run_migrations(&pool).await.unwrap();

    let oid_after: i64 =
        sqlx::query_scalar("SELECT 'public.team_invites'::regclass::oid::bigint").fetch_one(&pool).await.unwrap();
    assert_eq!(oid_before, oid_after, "same table, not moved or recreated");
    assert_eq!(count(&pool, "public.team_invites").await, 1);
    assert!(reconciled_tables(&pool).await.is_empty());
}

#[sqlx::test(migrations = false)]
async fn hand_created_current_shape_without_ledger_entry_is_not_moved(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    sqlx::raw_sql(include_str!("../migrations/089_team_invites.sql")).execute(&pool).await.unwrap();
    let oid_before: i64 =
        sqlx::query_scalar("SELECT 'public.team_invites'::regclass::oid::bigint").fetch_one(&pool).await.unwrap();
    assert!(!ledger_has(&pool, 89).await);

    agentforge_db::run_migrations(&pool).await.unwrap();

    let oid_after: i64 =
        sqlx::query_scalar("SELECT 'public.team_invites'::regclass::oid::bigint").fetch_one(&pool).await.unwrap();
    assert_eq!(oid_before, oid_after);
    assert!(reconciled_tables(&pool).await.is_empty());
    assert!(ledger_has(&pool, 89).await);
}

async fn tokens(pool: &PgPool, table: &str) -> Vec<String> {
    sqlx::query_scalar(&format!("SELECT token::text FROM {table} ORDER BY id")).fetch_all(pool).await.unwrap()
}

/// Crash after the move committed but before migration 089: the next start
/// finds nothing in `public` to move and 089 applies; the archive is intact.
#[sqlx::test(migrations = false)]
async fn restart_after_crash_between_move_and_089_completes(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    sqlx::raw_sql("CREATE SCHEMA legacy_pre_089").execute(&pool).await.unwrap();
    create_legacy_table(&pool, "legacy_pre_089", 2).await;
    let archived = tokens(&pool, "legacy_pre_089.team_invites").await;

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert!(has_column(&pool, "public", "token_hash").await, "089 created the current shape");
    assert!(ledger_has(&pool, 89).await);
    assert_eq!(tokens(&pool, "legacy_pre_089.team_invites").await, archived, "archived rows unchanged");
    assert_eq!(reconciled_tables(&pool).await, ["legacy_pre_089.team_invites"]);
}

/// The ledger guard, not the shape check, keeps a recorded migration's table
/// in place: with a dirty 089 row SQLx refuses to start and nothing moves.
#[sqlx::test(migrations = false)]
async fn ledger_entry_for_089_blocks_the_move(pool: PgPool) {
    migrate_up_to(&pool, 88).await;
    create_legacy_table(&pool, "public", 2).await;
    sqlx::raw_sql(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (89, 'team invites', false, '\\x00', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let err = agentforge_db::run_migrations(&pool).await.unwrap_err();

    assert!(matches!(err, agentforge_db::RunMigrationsError::Migrate(sqlx::migrate::MigrateError::Dirty(89))), "{err}");
    assert!(reconciled_tables(&pool).await.is_empty(), "public table must not be moved");
    assert!(has_column(&pool, "public", "token").await);
    assert_eq!(count(&pool, "public.team_invites").await, 2);
}

struct LegacyInviteSnapshot {
    rows_and_notes: Vec<(String, Option<String>)>,
    sequence: (i64, bool, i64),
    foreign_key_target: i64,
}

async fn legacy_invite_snapshot(pool: &PgPool, schema: &str) -> LegacyInviteSnapshot {
    let rows_and_notes = sqlx::query_as(&format!(
        "SELECT row_to_json(invite)::text, note.body FROM {schema}.team_invites AS invite
         LEFT JOIN public.legacy_invite_notes AS note ON note.invite_id = invite.id
         ORDER BY invite.id"
    ))
    .fetch_all(pool)
    .await
    .unwrap();
    let sequence = sqlx::query_as(&format!(
        "SELECT last_value, is_called, pg_get_serial_sequence($1, 'id')::regclass::oid::bigint
         FROM {schema}.team_invites_id_seq"
    ))
    .bind(format!("{schema}.team_invites"))
    .fetch_one(pool)
    .await
    .unwrap();
    let foreign_key_target = sqlx::query_scalar(
        "SELECT confrelid::bigint FROM pg_constraint
         WHERE conrelid = 'public.legacy_invite_notes'::regclass AND contype = 'f'",
    )
    .fetch_one(pool)
    .await
    .unwrap();

    LegacyInviteSnapshot { rows_and_notes, sequence, foreign_key_target }
}

/// Rehearsal database version: 85..88 are still pending when the step runs.
#[sqlx::test(migrations = false)]
async fn prop_migration_schema_legacy_team_invites_survive_089_from_84(pool: PgPool) {
    migrate_up_to(&pool, 84).await;
    create_legacy_table(&pool, "public", 0).await;
    sqlx::raw_sql(
        "CREATE TABLE public.legacy_invite_notes (
           invite_id integer PRIMARY KEY REFERENCES public.team_invites(id),
           body text NOT NULL
         );",
    )
    .execute(&pool)
    .await
    .unwrap();

    for (team_index, team) in ["team-a", "team-b"].into_iter().enumerate().rev() {
        for (role_index, role) in ["member", "admin"].into_iter().enumerate() {
            for (note_index, with_note) in [false, true].into_iter().enumerate().rev() {
                let id = (team_index * 4 + role_index * 2 + note_index + 1) as i32;
                sqlx::query(
                    "INSERT INTO public.team_invites (id, team_id, email, role, token)
                     VALUES ($1, $2, 'dev@example.com', $3, $4)",
                )
                .bind(id)
                .bind(team)
                .bind(role)
                .bind(format!("fixture-{id}"))
                .execute(&pool)
                .await
                .unwrap();
                if with_note {
                    sqlx::query("INSERT INTO public.legacy_invite_notes (invite_id, body) VALUES ($1, $2)")
                        .bind(id)
                        .bind(format!("note-{id}"))
                        .execute(&pool)
                        .await
                        .unwrap();
                }
            }
        }
    }

    sqlx::query("SELECT setval('public.team_invites_id_seq', 42)").execute(&pool).await.unwrap();
    let before = legacy_invite_snapshot(&pool, "public").await;
    assert_eq!(before.rows_and_notes.len(), 8);
    assert_eq!(before.rows_and_notes.iter().filter(|(_, note)| note.is_some()).count(), 4);

    for startup in 1..=2 {
        agentforge_db::run_migrations(&pool).await.unwrap();
        let after = legacy_invite_snapshot(&pool, "legacy_pre_089").await;
        assert!(
            after.rows_and_notes.iter().map(|(row, _)| row).eq(before.rows_and_notes.iter().map(|(row, _)| row)),
            "archived invite values changed on startup {startup}",
        );
        assert!(
            after.rows_and_notes.iter().map(|(_, note)| note).eq(before.rows_and_notes.iter().map(|(_, note)| note)),
            "legacy note associations changed on startup {startup}",
        );
        assert_eq!(after.sequence, before.sequence);
        assert_eq!(after.foreign_key_target, before.foreign_key_target);
        assert_eq!(reconciled_tables(&pool).await, ["legacy_pre_089.team_invites"]);
        assert!(has_column(&pool, "public", "token_hash").await);
        assert_eq!(count(&pool, "public.team_invites").await, 0);
        assert!(ledger_has(&pool, latest_version()).await);
    }
}
