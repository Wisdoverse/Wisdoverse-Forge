//! Database pool setup and health checking.
//!
//! Provides functions to create a configured PostgreSQL connection pool
//! and check database connectivity.

use crate::manifest::{ManifestError, verify_manifest};
use agentforge_core::AppConfig;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

/// Create a PostgreSQL connection pool from the application configuration.
///
/// Pool settings:
/// - Max 20 connections (matches typical PostgreSQL `max_connections / workers` ratio)
/// - Min 2 connections kept alive (reduces cold-start latency)
/// - 5s acquire timeout (fail fast on pool exhaustion)
/// - 5min idle timeout (release unused connections)
pub async fn create_pool(config: &AppConfig) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(20)
        .min_connections(2)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(300))
        .connect(&config.database_url)
        .await
}

/// Check database health by executing a simple query.
///
/// Returns `true` if the database is reachable and responsive.
/// Logs a warning with the error reason when the check fails.
pub async fn check_health(pool: &PgPool) -> bool {
    match sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool).await {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(error = %err, "database health check failed");
            false
        }
    }
}

/// Embedded `MANIFEST.sha256` for this crate's migrations.
///
/// Embedded alongside the migration SQL and checked against
/// [`MIGRATION_SOURCES`] at startup to catch manifest/source drift. See
/// [`crate::manifest`] for the exact (and explicitly limited) guarantee.
const MIGRATION_MANIFEST: &str = include_str!("../migrations/MANIFEST.sha256");

/// Embedded migration SQL sources used for manifest verification.
///
/// Each tuple is `(filename, sql_content)`. The list is populated at compile
/// time from the same `migrations/` directory used by `sqlx::migrate!()`, so
/// the two sources are always in sync.
const MIGRATION_SOURCES: &[(&str, &str)] = &[
    ("000_legacy_prepare.sql", include_str!("../migrations/000_legacy_prepare.sql")),
    ("001_init.sql", include_str!("../migrations/001_init.sql")),
    ("002_credentials.sql", include_str!("../migrations/002_credentials.sql")),
    ("003_billing.sql", include_str!("../migrations/003_billing.sql")),
    ("004_orchestration.sql", include_str!("../migrations/004_orchestration.sql")),
    ("005_misc.sql", include_str!("../migrations/005_misc.sql")),
    ("006_groups_admin.sql", include_str!("../migrations/006_groups_admin.sql")),
    ("007_prompts_attachments.sql", include_str!("../migrations/007_prompts_attachments.sql")),
    ("008_plugins_analytics.sql", include_str!("../migrations/008_plugins_analytics.sql")),
    ("009_legacy_backfill.sql", include_str!("../migrations/009_legacy_backfill.sql")),
    ("010_orchestration_kanban.sql", include_str!("../migrations/010_orchestration_kanban.sql")),
    ("011_email_domain_orgs.sql", include_str!("../migrations/011_email_domain_orgs.sql")),
    ("012_agents_cli_tool.sql", include_str!("../migrations/012_agents_cli_tool.sql")),
    ("013_agents_runtime_fields.sql", include_str!("../migrations/013_agents_runtime_fields.sql")),
    ("014_agent_plugins.sql", include_str!("../migrations/014_agent_plugins.sql")),
    ("015_agent_fk_policy.sql", include_str!("../migrations/015_agent_fk_policy.sql")),
    ("016_legacy_nav_canonical_columns.sql", include_str!("../migrations/016_legacy_nav_canonical_columns.sql")),
    ("017_legacy_nav_backfill.sql", include_str!("../migrations/017_legacy_nav_backfill.sql")),
    (
        "018_legacy_nav_validate_projects_team_fk.sql",
        include_str!("../migrations/018_legacy_nav_validate_projects_team_fk.sql"),
    ),
    (
        "019_legacy_nav_validate_groups_project_fk.sql",
        include_str!("../migrations/019_legacy_nav_validate_groups_project_fk.sql"),
    ),
    ("020_legacy_nav_idx_projects_team.sql", include_str!("../migrations/020_legacy_nav_idx_projects_team.sql")),
    ("021_legacy_nav_idx_groups_project.sql", include_str!("../migrations/021_legacy_nav_idx_groups_project.sql")),
    ("022_legacy_nav_idx_teams_org_slug.sql", include_str!("../migrations/022_legacy_nav_idx_teams_org_slug.sql")),
    (
        "023_legacy_nav_idx_projects_team_slug.sql",
        include_str!("../migrations/023_legacy_nav_idx_projects_team_slug.sql"),
    ),
    ("024_legacy_nav_reconcile_function.sql", include_str!("../migrations/024_legacy_nav_reconcile_function.sql")),
    ("025_agents_hmac_secret.sql", include_str!("../migrations/025_agents_hmac_secret.sql")),
    ("026_legacy_nav_canonical_not_null.sql", include_str!("../migrations/026_legacy_nav_canonical_not_null.sql")),
    ("027_drop_legacy_nav.sql", include_str!("../migrations/027_drop_legacy_nav.sql")),
    ("028_agents_nats_connect_password.sql", include_str!("../migrations/028_agents_nats_connect_password.sql")),
    ("029_cli_credentials_revoked.sql", include_str!("../migrations/029_cli_credentials_revoked.sql")),
    ("030_user_llm_configs_adopt.sql", include_str!("../migrations/030_user_llm_configs_adopt.sql")),
    ("031_agent_messages.sql", include_str!("../migrations/031_agent_messages.sql")),
    ("032_agents_system_prompt.sql", include_str!("../migrations/032_agents_system_prompt.sql")),
    ("033_orchestration_durable_delivery.sql", include_str!("../migrations/033_orchestration_durable_delivery.sql")),
    ("034_password_reset_tokens.sql", include_str!("../migrations/034_password_reset_tokens.sql")),
    (
        "035_orchestration_blocked_reason_triggers.sql",
        include_str!("../migrations/035_orchestration_blocked_reason_triggers.sql"),
    ),
    (
        "036_user_credential_schema_ownership.sql",
        include_str!("../migrations/036_user_credential_schema_ownership.sql"),
    ),
    ("037_events_org_agent_created_idx.sql", include_str!("../migrations/037_events_org_agent_created_idx.sql")),
    ("038_billing_stripe_reconciliation.sql", include_str!("../migrations/038_billing_stripe_reconciliation.sql")),
    ("039_agents_workspace_scope.sql", include_str!("../migrations/039_agents_workspace_scope.sql")),
    ("040_team_project_permissions.sql", include_str!("../migrations/040_team_project_permissions.sql")),
    (
        "041_team_project_member_role_constraints.sql",
        include_str!("../migrations/041_team_project_member_role_constraints.sql"),
    ),
    ("042_task_runs_evidence.sql", include_str!("../migrations/042_task_runs_evidence.sql")),
    ("043_events_run_id_index.sql", include_str!("../migrations/043_events_run_id_index.sql")),
    ("044_agent_messages_run_id_index.sql", include_str!("../migrations/044_agent_messages_run_id_index.sql")),
    ("045_attachments_run_id_index.sql", include_str!("../migrations/045_attachments_run_id_index.sql")),
    ("046_memory_items.sql", include_str!("../migrations/046_memory_items.sql")),
    ("047_skills_governance_extension.sql", include_str!("../migrations/047_skills_governance_extension.sql")),
    ("048_skill_versions.sql", include_str!("../migrations/048_skill_versions.sql")),
    ("049_context_candidates_approvals.sql", include_str!("../migrations/049_context_candidates_approvals.sql")),
    ("050_context_links_feedback.sql", include_str!("../migrations/050_context_links_feedback.sql")),
    ("051_runtime_capabilities.sql", include_str!("../migrations/051_runtime_capabilities.sql")),
    ("052_context_resolver_indexes.sql", include_str!("../migrations/052_context_resolver_indexes.sql")),
    ("053_run_context_injections.sql", include_str!("../migrations/053_run_context_injections.sql")),
    ("054_run_context_injections_run_idx.sql", include_str!("../migrations/054_run_context_injections_run_idx.sql")),
    ("055_run_context_injections_item_idx.sql", include_str!("../migrations/055_run_context_injections_item_idx.sql")),
    (
        "056_run_context_injections_applied_at_idx.sql",
        include_str!("../migrations/056_run_context_injections_applied_at_idx.sql"),
    ),
    ("057_context_previews.sql", include_str!("../migrations/057_context_previews.sql")),
    ("058_context_usage_analytics.sql", include_str!("../migrations/058_context_usage_analytics.sql")),
    ("059_governance_audit_projection.sql", include_str!("../migrations/059_governance_audit_projection.sql")),
    ("060_inbox_notifications.sql", include_str!("../migrations/060_inbox_notifications.sql")),
    ("062_agents_runtime_kind.sql", include_str!("../migrations/062_agents_runtime_kind.sql")),
    ("063_agents_runtime_kind_check.sql", include_str!("../migrations/063_agents_runtime_kind_check.sql")),
    ("064_agents_runtime_kind_index.sql", include_str!("../migrations/064_agents_runtime_kind_index.sql")),
    ("065_enrollment_idempotency.sql", include_str!("../migrations/065_enrollment_idempotency.sql")),
    ("066_agent_join_codes.sql", include_str!("../migrations/066_agent_join_codes.sql")),
    ("067_user_preferences.sql", include_str!("../migrations/067_user_preferences.sql")),
    ("068_project_clone.sql", include_str!("../migrations/068_project_clone.sql")),
    ("069_orchestration_pr_tracking.sql", include_str!("../migrations/069_orchestration_pr_tracking.sql")),
    ("070_self_fix_loop_bounds.sql", include_str!("../migrations/070_self_fix_loop_bounds.sql")),
    ("071_dead_events.sql", include_str!("../migrations/071_dead_events.sql")),
    ("072_bootstrap_platform_admin.sql", include_str!("../migrations/072_bootstrap_platform_admin.sql")),
    ("073_drop_unused_job_notify.sql", include_str!("../migrations/073_drop_unused_job_notify.sql")),
    ("074_add_sessions_invalid_before.sql", include_str!("../migrations/074_add_sessions_invalid_before.sql")),
    ("075_schema_hardening_constraints.sql", include_str!("../migrations/075_schema_hardening_constraints.sql")),
    ("076_outbox_event_type_index.sql", include_str!("../migrations/076_outbox_event_type_index.sql")),
    ("077_outbox_aggregate_type_index.sql", include_str!("../migrations/077_outbox_aggregate_type_index.sql")),
    ("078_validate_review_status_check.sql", include_str!("../migrations/078_validate_review_status_check.sql")),
    ("079_validate_enrollment_org_fk.sql", include_str!("../migrations/079_validate_enrollment_org_fk.sql")),
    ("080_validate_enrollment_user_fk.sql", include_str!("../migrations/080_validate_enrollment_user_fk.sql")),
    ("081_validate_join_codes_org_fk.sql", include_str!("../migrations/081_validate_join_codes_org_fk.sql")),
    ("082_runtime_capabilities_image.sql", include_str!("../migrations/082_runtime_capabilities_image.sql")),
    ("083_attachment_image_metadata.sql", include_str!("../migrations/083_attachment_image_metadata.sql")),
    ("084_task_images_cleanup_state.sql", include_str!("../migrations/084_task_images_cleanup_state.sql")),
    ("085_task_comments.sql", include_str!("../migrations/085_task_comments.sql")),
    ("086_skill_agent_links.sql", include_str!("../migrations/086_skill_agent_links.sql")),
    ("087_task_review_checks.sql", include_str!("../migrations/087_task_review_checks.sql")),
    ("088_organizations_plan.sql", include_str!("../migrations/088_organizations_plan.sql")),
    ("089_team_invites.sql", include_str!("../migrations/089_team_invites.sql")),
    ("090_task_templates.sql", include_str!("../migrations/090_task_templates.sql")),
    ("091_recurring_tasks.sql", include_str!("../migrations/091_recurring_tasks.sql")),
    ("092_task_templates_project.sql", include_str!("../migrations/092_task_templates_project.sql")),
    ("093_orchestration_task_row_version.sql", include_str!("../migrations/093_orchestration_task_row_version.sql")),
    ("094_agent_container_image_identity.sql", include_str!("../migrations/094_agent_container_image_identity.sql")),
    ("095_agent_lifecycle_event_receipts.sql", include_str!("../migrations/095_agent_lifecycle_event_receipts.sql")),
    (
        "096_agent_lifecycle_event_receipts_index.sql",
        include_str!("../migrations/096_agent_lifecycle_event_receipts_index.sql"),
    ),
    (
        "097_validate_agent_lifecycle_event_receipts.sql",
        include_str!("../migrations/097_validate_agent_lifecycle_event_receipts.sql"),
    ),
    (
        "098_require_event_receipt_generation.sql",
        include_str!("../migrations/098_require_event_receipt_generation.sql"),
    ),
    (
        "099_validate_event_receipt_generation.sql",
        include_str!("../migrations/099_validate_event_receipt_generation.sql"),
    ),
    ("100_maintenance_task_tenant_key.sql", include_str!("../migrations/100_maintenance_task_tenant_key.sql")),
    ("101_maintenance_requests.sql", include_str!("../migrations/101_maintenance_requests.sql")),
    ("102_task_run_ownership_key.sql", include_str!("../migrations/102_task_run_ownership_key.sql")),
    ("103_maintenance_delivery.sql", include_str!("../migrations/103_maintenance_delivery.sql")),
    ("104_maintenance_source_deletion.sql", include_str!("../migrations/104_maintenance_source_deletion.sql")),
    ("105_project_clone_requester.sql", include_str!("../migrations/105_project_clone_requester.sql")),
    ("106_task_start_cohorts.sql", include_str!("../migrations/106_task_start_cohorts.sql")),
    ("107_self_fix_pr_bridge_failure.sql", include_str!("../migrations/107_self_fix_pr_bridge_failure.sql")),
    ("108_waiting_dependency_lookup_index.sql", include_str!("../migrations/108_waiting_dependency_lookup_index.sql")),
    ("109_rotate_derived_license_keys.sql", include_str!("../migrations/109_rotate_derived_license_keys.sql")),
    ("110_task_status_check.sql", include_str!("../migrations/110_task_status_check.sql")),
    ("111_participant_status_check.sql", include_str!("../migrations/111_participant_status_check.sql")),
    ("112_job_queue_status_check.sql", include_str!("../migrations/112_job_queue_status_check.sql")),
    ("113_validate_status_checks.sql", include_str!("../migrations/113_validate_status_checks.sql")),
    (
        "114_orchestration_task_status_transitions.sql",
        include_str!("../migrations/114_orchestration_task_status_transitions.sql"),
    ),
];

/// Run pending SQLx migrations against the database.
///
/// Verifies the SHA-256 manifest before applying any migration. If the manifest
/// check fails the process should not proceed — the caller receives a
/// [`ManifestError`] wrapped in a [`MigrateError`]-compatible error path.
/// Before migrating, legacy-shaped tables that would collide with a pending
/// migration are moved out of `public` to `legacy_pre_<version>` (see `LEGACY_TABLE_COLLISIONS`).
///
/// This is safe to call on every startup — already-applied migrations are skipped.
pub async fn run_migrations(pool: &PgPool) -> Result<(), RunMigrationsError> {
    verify_manifest(MIGRATION_MANIFEST, MIGRATION_SOURCES)?;
    reconcile_legacy_collisions(pool).await?;
    sqlx::migrate!("./migrations").run(pool).await?;
    Ok(())
}

/// A table that a database first created by the legacy backend can still hold
/// in `public`, under the same name a later migration creates with
/// `CREATE TABLE IF NOT EXISTS`. Without reconciliation that migration skips
/// the table and then fails on the first statement that needs the current
/// shape. See ADR 0006 for when an entry may be added.
struct LegacyCollision {
    /// Migration that creates the current table.
    migration_version: i64,
    table: &'static str,
    /// A column only the current shape has.
    current_shape_column: &'static str,
}

const LEGACY_TABLE_COLLISIONS: &[LegacyCollision] =
    &[LegacyCollision { migration_version: 89, table: "team_invites", current_shape_column: "token_hash" }];

/// Serializes reconciliation between servers that start at the same time.
const LEGACY_RECONCILE_LOCK_KEY: i64 = 0x0af0_1e9a_c011_1de5;

/// Schema a collision's legacy table is moved to, e.g. `legacy_pre_089`.
/// Not `legacy`: migration 027 drops that schema with CASCADE.
fn legacy_target_schema(collision: &LegacyCollision) -> String {
    format!("legacy_pre_{:03}", collision.migration_version)
}

/// Move each legacy-shaped table in [`LEGACY_TABLE_COLLISIONS`] from `public`
/// to `legacy_pre_<version>` before the migrator runs, so its migration
/// creates the current table. Rows, indexes, constraints and owned sequences
/// move with the table; foreign keys that point at it keep pointing at it.
/// Nothing is dropped. If the target schema already holds a table of that
/// name, it refuses with [`RunMigrationsError::LegacyTargetExists`] before
/// changing anything.
async fn reconcile_legacy_collisions(pool: &PgPool) -> Result<(), RunMigrationsError> {
    for collision in LEGACY_TABLE_COLLISIONS {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(LEGACY_RECONCILE_LOCK_KEY).execute(&mut *tx).await?;

        let table = collision.table;
        let target_schema = legacy_target_schema(collision);
        let (has_ledger, public_exists, target_exists, has_current_column): (bool, bool, bool, bool) = sqlx::query_as(
            "SELECT to_regclass('_sqlx_migrations') IS NOT NULL,
                        to_regclass(format('public.%I', $1::text)) IS NOT NULL,
                        to_regclass(format('%I.%I', $3::text, $1::text)) IS NOT NULL,
                        EXISTS (SELECT 1 FROM information_schema.columns
                                WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
        )
        .bind(table)
        .bind(collision.current_shape_column)
        .bind(&target_schema)
        .fetch_one(&mut *tx)
        .await?;
        if !public_exists || has_current_column {
            continue;
        }
        // Separate query: `_sqlx_migrations` cannot be named before it exists.
        if has_ledger {
            let applied: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = $1)")
                .bind(collision.migration_version)
                .fetch_one(&mut *tx)
                .await?;
            if applied {
                continue;
            }
        }
        if target_exists {
            return Err(RunMigrationsError::LegacyTargetExists {
                schema: target_schema,
                table,
                migration_version: collision.migration_version,
            });
        }

        let (schema, ident) = (quote_ident(&target_schema), quote_ident(table));
        sqlx::raw_sql(&format!("CREATE SCHEMA IF NOT EXISTS {schema}; ALTER TABLE public.{ident} SET SCHEMA {schema}"))
            .execute(&mut *tx)
            .await?;
        let rows: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM {schema}.{ident}")).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        tracing::info!(
            table,
            target_schema = %target_schema,
            rows,
            migration_version = collision.migration_version,
            "moved legacy table out of public before its migration"
        );
    }
    Ok(())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Unified error type for [`run_migrations`].
///
/// Callers that previously handled `sqlx::migrate::MigrateError` directly
/// should now match this type or propagate with `?` into `anyhow::Error`.
#[derive(Debug, thiserror::Error)]
pub enum RunMigrationsError {
    /// Migration manifest verification failed — possible supply-chain tampering.
    #[error("migration manifest verification failed: {0}")]
    Manifest(#[from] ManifestError),

    /// Moving a legacy-shaped table out of the way of its migration failed.
    #[error("legacy table reconciliation failed: {0}")]
    LegacyReconcile(#[from] sqlx::Error),

    /// The schema a legacy-shaped table must move to already holds a table of
    /// that name. Nothing was changed.
    #[error(
        "legacy table reconciliation refused: public.{table} has the legacy shape and must move to \
         {schema}.{table} before migration {migration_version:03}, but {schema}.{table} already exists. \
         Nothing was changed. Check whether {schema}.{table} still holds data you need, back it up, \
         rename or drop it, then start the server again"
    )]
    LegacyTargetExists { schema: String, table: &'static str, migration_version: i64 },

    /// SQLx migration execution failed.
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

#[cfg(test)]
mod migration_sources_tests {
    use super::{MIGRATION_MANIFEST, MIGRATION_SOURCES};
    use crate::manifest::verify_manifest;

    /// `MIGRATION_SOURCES` is a hand-maintained `include_str!` list. A new
    /// migration that lands in `migrations/` + `MANIFEST.sha256` but not here
    /// passes every sqlx test (they read the directory) and then crashes the
    /// server at boot with "listed in MANIFEST.sha256 but not found". This
    /// runs the exact startup verification at test time so CI catches the
    /// missing entry instead of the deployment (regression: 066).
    #[test]
    fn embedded_sources_match_manifest_exactly() {
        verify_manifest(MIGRATION_MANIFEST, MIGRATION_SOURCES)
            .expect("MIGRATION_SOURCES must list every migration in MANIFEST.sha256 — add the new include_str! entry");
    }

    /// F004: migration 074 must be ADDITIVE — it adds the session-invalidation
    /// floor column and must never rewrite a password hash (a destructive deploy
    /// could lock out legacy users with no reset path). The force-reset is an
    /// operator-gated startup step, not a migration.
    #[test]
    fn migration_074_adds_session_floor_and_is_non_destructive() {
        let (_, sql) = MIGRATION_SOURCES
            .iter()
            .find(|(name, _)| *name == "074_add_sessions_invalid_before.sql")
            .expect("migration 074 must be embedded");
        assert!(sql.contains("sessions_invalid_before"), "migration 074 must add the session floor column");
        assert!(
            !sql.contains("UPDATE users") && !sql.contains("LEGACY_SHA256_RESET_REQUIRED"),
            "migration 074 must not rewrite password hashes — the force-reset is operator-gated at startup"
        );
    }

    /// Every .sql file in the migrations directory must be embedded. Catches
    /// the inverse drift (file on disk, missing from BOTH manifest and list)
    /// that `verify_manifest` alone cannot see.
    #[test]
    fn every_migration_file_on_disk_is_embedded() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(dir).expect("read migrations dir") {
            let name = entry.expect("dir entry").file_name().to_string_lossy().into_owned();
            if name.ends_with(".sql") && !MIGRATION_SOURCES.iter().any(|(listed, _)| *listed == name) {
                missing.push(name);
            }
        }
        assert!(missing.is_empty(), "migrations on disk missing from MIGRATION_SOURCES: {missing:?}");
    }

    #[test]
    fn prop_migration_schema_embedded_api_sources_match_disk() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut embedded = std::collections::BTreeMap::new();
        for &(name, sql) in MIGRATION_SOURCES {
            assert!(embedded.insert(name, sql.as_bytes()).is_none(), "duplicate embedded migration: {name}");
        }
        for entry in std::fs::read_dir(dir).expect("read migrations dir") {
            let entry = entry.expect("migration directory entry");
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".sql") {
                continue;
            }
            let body = embedded.remove(name.as_ref()).unwrap_or_else(|| panic!("missing embedded migration: {name}"));
            let on_disk = std::fs::read(entry.path()).unwrap_or_else(|error| panic!("read migration {name}: {error}"));
            assert!(body == on_disk, "embedded migration differs from disk: {name}");
        }
        assert!(embedded.is_empty(), "embedded migrations absent from disk: {:?}", embedded.keys());

        verify_manifest(MIGRATION_MANIFEST, MIGRATION_SOURCES)
            .expect("verify the same migration inputs used at startup");
    }
}
