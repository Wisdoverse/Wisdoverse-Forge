//! Orchestrator database migrations + supply-chain manifest verification.
//!
//! Mirrors the database crate's manifest check: before any orchestrator
//! migration runs, every embedded `.sql` file is verified against the
//! committed `MANIFEST.sha256`. See [`agentforge_db::manifest`] for the exact
//! guarantees (PR-time + startup staleness detection, not post-build crypto
//! integrity).
//!
//! When this check fails the process must not migrate. To recover, regenerate
//! the manifest and commit it:
//!
//! ```text
//! cd rust/crates/orchestrator/migrations
//! sha256sum *.sql > MANIFEST.sha256
//! git add MANIFEST.sha256 && git commit -m "chore(orchestrator): update migration manifest"
//! ```

use agentforge_db::{ManifestError, verify_manifest};
use sqlx::PgPool;

/// Embedded `MANIFEST.sha256` for the orchestrator's migrations.
///
/// Lives next to the migration files so it travels with the binary and is
/// checked against [`MIGRATION_SOURCES`] on startup.
const MIGRATION_MANIFEST: &str = include_str!("../migrations/MANIFEST.sha256");

/// Embedded migration SQL sources used for manifest verification.
///
/// Each tuple is `(filename, sql_content)`. Populated at compile time from the
/// same `migrations/` directory used by `sqlx::migrate!()`, so the two sources
/// stay in sync. Keep this list aligned with the `.sql` files on disk; the
/// `manifest_integrity_test` and CI `migration-manifest.yml` enforce that.
const MIGRATION_SOURCES: &[(&str, &str)] = &[
    ("001_initial.sql", include_str!("../migrations/001_initial.sql")),
    ("002_handler_mcp_fields.sql", include_str!("../migrations/002_handler_mcp_fields.sql")),
    ("004_temporal_workflow.sql", include_str!("../migrations/004_temporal_workflow.sql")),
    ("005_knowledge_expansion.sql", include_str!("../migrations/005_knowledge_expansion.sql")),
    ("006_audit_logs.sql", include_str!("../migrations/006_audit_logs.sql")),
    ("007_teams_multitenant.sql", include_str!("../migrations/007_teams_multitenant.sql")),
    ("008_adopt_legacy_integer_schema.sql", include_str!("../migrations/008_adopt_legacy_integer_schema.sql")),
    ("009_task_dispatches.sql", include_str!("../migrations/009_task_dispatches.sql")),
    ("010_review_sla.sql", include_str!("../migrations/010_review_sla.sql")),
    ("011_task_dispatches_reap_index.sql", include_str!("../migrations/011_task_dispatches_reap_index.sql")),
    ("012_review_escalation.sql", include_str!("../migrations/012_review_escalation.sql")),
    ("013_task_dispatches_active_unique.sql", include_str!("../migrations/013_task_dispatches_active_unique.sql")),
    ("014_workflow_execution_reconcile.sql", include_str!("../migrations/014_workflow_execution_reconcile.sql")),
];

/// Run pending orchestrator migrations against the database.
///
/// Verifies the SHA-256 manifest before applying any migration. If the manifest
/// check fails the process should not proceed — the caller receives a
/// [`RunMigrationsError::Manifest`] before any SQL is executed.
///
/// Safe to call on every startup — already-applied migrations are skipped.
pub async fn run_migrations(pool: &PgPool) -> Result<(), RunMigrationsError> {
    verify_manifest(MIGRATION_MANIFEST, MIGRATION_SOURCES)?;
    sqlx::migrate!("./migrations").run(pool).await?;
    Ok(())
}

/// Unified error type for [`run_migrations`].
#[derive(Debug, thiserror::Error)]
pub enum RunMigrationsError {
    /// Migration manifest verification failed — possible drift or tampering.
    #[error("orchestrator migration manifest verification failed: {0}")]
    Manifest(#[from] ManifestError),

    /// SQLx migration execution failed.
    #[error("orchestrator migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prop_migration_schema_orchestrator_embedded_sources_match_disk() {
        let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut disk: Vec<_> = std::fs::read_dir(migrations)
            .expect("read orchestrator migration directory")
            .map(|entry| entry.expect("read migration directory entry").path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
            .map(|path| {
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                let sql =
                    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
                (name, sql)
            })
            .collect();
        disk.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        let mut embedded = MIGRATION_SOURCES.to_vec();
        embedded.sort_unstable_by_key(|(name, _)| *name);
        let disk: Vec<_> = disk.iter().map(|(name, sql)| (name.as_str(), sql.as_str())).collect();
        assert_eq!(
            disk.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            embedded.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            "SQL filenames on disk and in the embedded migration list must agree"
        );
        for ((name, disk_sql), (_, embedded_sql)) in disk.into_iter().zip(embedded) {
            assert!(disk_sql == embedded_sql, "SQL on disk differs from embedded source for {name}");
        }
    }

    #[test]
    fn manifest_matches_embedded_sources() {
        // The committed manifest must verify cleanly against the embedded
        // migration set. Catches a forgotten manifest regen or a source-list /
        // on-disk drift at build time, before any deployment.
        verify_manifest(MIGRATION_MANIFEST, MIGRATION_SOURCES)
            .expect("orchestrator MANIFEST.sha256 must match embedded migration sources");
    }
}
