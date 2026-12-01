//! #1323: dependency error text is logged (redacted) and never shown to clients.
//!
//! This binary holds exactly ONE test and installs its subscriber as the global
//! default before any helper runs. tracing caches per-callsite interest
//! globally, so a log-capture assertion sharing a binary with other tests can
//! lose events when another test registers the callsite first.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agentforge_api::domain::project_clone::CLONE_INTERNAL_GENERIC_SUMMARY;
use agentforge_api::repositories::project::{CloneRequest, ProjectCreateTx, ProjectRepository};
use agentforge_api::services::git_credential::GitCredentialService;
use agentforge_api::services::project::ProjectService;
use agentforge_api::services::project_clone_worker::{CloneRunner, CloneWorkerConfig, ProjectCloneWorker};
use agentforge_api::test_support::{TEST_LLM_ENCRYPTION_KEY, dependency_error_client_messages, tenant_scope_for_ids};
use agentforge_core::{ProjectId, WorkspaceId};
use agentforge_platform::{CloneRunOutcome, CloneRunSpec};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("writer lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for BufWriter {
    type Writer = BufWriter;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// Docker runtime error carrying a host path marker and a token marker.
struct LeakyRunner {
    error: String,
}

#[async_trait::async_trait]
impl CloneRunner for LeakyRunner {
    async fn run(&self, _spec: CloneRunSpec) -> agentforge_core::AppResult<CloneRunOutcome> {
        Err(agentforge_core::ErrorKind::Internal(anyhow::anyhow!("{}", self.error)).into())
    }

    async fn sweep_orphans(&self) -> agentforge_core::AppResult<usize> {
        Ok(0)
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn dependency_errors_are_logged_redacted_and_never_shown(pool: PgPool) {
    // Global default first, before any helper registers the shared callsite.
    let logs = Arc::new(Mutex::new(Vec::new()));
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(BufWriter(logs.clone()))
            .with_ansi(false)
            .finish(),
    )
    .expect("this binary installs the only global subscriber");

    // Helper families: Docker, Stripe, credential store, OIDC provider.
    let host = "upstream-1323.example.com";
    let query_secret = Uuid::new_v4().simple().to_string();
    let key_secret = Uuid::new_v4().simple().to_string()[..24].to_string();
    let dependency_error = format!(
        "error sending request for url (https://{host}/v1/op?token={query_secret}): key sk_live_{key_secret} rejected"
    );
    for (label, client_text) in dependency_error_client_messages(&dependency_error) {
        assert!(!client_text.contains(host), "{label}: client text must not carry the host marker");
        assert!(!client_text.contains(&query_secret), "{label}: client text must not carry the query secret marker");
        assert!(!client_text.contains(&key_secret), "{label}: client text must not carry the key secret marker");
    }

    // Clone worker: a runtime error naming a host path and carrying a token.
    let seed = seed(&pool).await;
    let project_id = create_cloned_project(&pool, &seed).await;
    let host_path = "/srv/forge-host-1323/org-data/projects".to_string();
    let clone_token = Uuid::new_v4().simple().to_string();
    let runner = Arc::new(LeakyRunner {
        error: format!("docker create failed: bind source path does not exist: {host_path} (token={clone_token})"),
    });
    worker(&pool, &seed, runner).process_attempt_for_test(seed.org_id, project_id, 1).await.expect("process");
    let exposed = ProjectService::from_pool(pool.clone())
        .get(&tenant_scope_for_ids(seed.org_id, seed.user_id), ProjectId::from(project_id))
        .await
        .expect("get project")
        .clone
        .and_then(|summary| summary.error_message)
        .expect("exposed clone error_message");
    assert_eq!(exposed, CLONE_INTERNAL_GENERIC_SUMMARY, "clone summary is the fixed internal-class text");
    assert!(!exposed.contains(&host_path), "clone summary must not carry the host path marker");
    assert!(!exposed.contains(&clone_token), "clone summary must not carry the clone token marker");

    let logs = String::from_utf8(logs.lock().expect("logs lock").clone()).expect("utf8 logs");
    for dependency in ["docker", "stripe", "credential_store", "oidc_provider"] {
        assert!(
            logs.contains(&format!("dependency=\"{dependency}\"")),
            "log must record the {dependency} dependency failure"
        );
    }
    assert!(logs.contains(host), "log must keep the host marker");
    assert!(logs.contains(&host_path), "log must keep the clone host path marker");
    assert!(!logs.contains(&query_secret), "log must not carry the query secret marker");
    assert!(!logs.contains(&key_secret), "log must not carry the key secret marker");
    assert!(!logs.contains(&clone_token), "log must not carry the clone token marker");
}

// ---------------------------------------------------------------------------
// Seed helpers (minimal copy of tests/project_clone_worker.rs)
// ---------------------------------------------------------------------------

struct Seed {
    org_id: Uuid,
    workspace_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    workspace_root: PathBuf,
}

impl Drop for Seed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.workspace_root);
    }
}

async fn seed(pool: &PgPool) -> Seed {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(org_id)
        .bind(format!("Org {org_id}"))
        .bind(format!("org-{org_id}"))
        .execute(pool)
        .await
        .expect("seed org");
    let workspace_id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $2, 'Default')")
        .bind(workspace_id)
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed workspace");
    let team_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.teams (id, organization_id, name, slug) VALUES ($1, $2, 'Engineering', $3)")
        .bind(team_id)
        .bind(org_id)
        .bind(format!("team-{team_id}"))
        .execute(pool)
        .await
        .expect("seed team");
    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind(format!("u-{user_id}@example.com"))
        .execute(pool)
        .await
        .expect("seed user");
    sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'owner')")
        .bind(org_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed org membership");
    let workspace_root = std::env::temp_dir().join(format!("agentforge-dep-log-test-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace_root).expect("create temp workspace root");
    Seed { org_id, workspace_id, team_id, user_id, workspace_root }
}

async fn create_cloned_project(pool: &PgPool, seed: &Seed) -> Uuid {
    let mut tx = pool.begin().await.expect("begin");
    let project = ProjectRepository::create_with_clone_in_tx(
        &mut tx,
        &tenant_scope_for_ids(seed.org_id, seed.user_id),
        ProjectCreateTx {
            workspace_id: WorkspaceId::from(seed.workspace_id),
            team_id: seed.team_id,
            name: "LeakyDocker".to_string(),
            color: None,
            description: None,
            clone: Some(CloneRequest::parse("https://github.com/example/repo.git").expect("parse url")),
        },
    )
    .await
    .expect("create with clone");
    tx.commit().await.expect("commit");
    project.id.as_uuid()
}

fn worker<R: CloneRunner + 'static>(pool: &PgPool, seed: &Seed, runner: Arc<R>) -> ProjectCloneWorker<R> {
    let config = CloneWorkerConfig {
        image: "agentforge-clone:test".to_string(),
        workspace_root: seed.workspace_root.to_string_lossy().to_string(),
        secret_root: seed.workspace_root.join("clone-secrets"),
        timeout: Duration::from_secs(60),
        lease_ttl: Duration::from_secs(120),
        heartbeat_interval: Duration::from_secs(40),
        max_bytes: None,
        max_attempts: 1,
        retry_backoff: Duration::from_millis(1),
        poll_interval: Duration::from_millis(10),
        reconcile_interval: Duration::from_millis(10),
    };
    let credentials = Arc::new(GitCredentialService::from_pool(pool.clone(), Some(TEST_LLM_ENCRYPTION_KEY)));
    ProjectCloneWorker::new(pool.clone(), credentials, runner, config)
}
