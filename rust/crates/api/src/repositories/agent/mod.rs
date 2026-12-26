//! Agent aggregate — tenant-scoped queries for the agents table plus the
//! agent's chat messages and event stream.

pub mod event;
pub mod join_code;
pub mod mcp;
pub mod message;
pub mod workspace;

pub use event::EventRepository;
pub(crate) use join_code::AgentJoinCodeRepository;
pub(crate) use mcp::{McpAgentInsertRecord, McpAgentRepository};
pub use message::MessageRepository;
pub use workspace::AgentWorkspaceRepository;

use agentforge_core::{AgentId, AgentStatus, AppError, AppResult, RuntimeKind, TenantScope};
use agentforge_db::entities::{Agent, AgentCollaborator};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::domain::agent::{AgentAggregate, AgentRepositoryPolicy, NewAgent};

/// SQLx `query_as` target for the agent write-side aggregate. The repository
/// owns this row shape and converts it into the domain [`AgentAggregate`], so
/// the aggregate root in `domain/` carries no `FromRow` coupling.
#[derive(Debug, Clone, FromRow)]
struct AgentAggregateRow {
    id: Uuid,
    runtime_kind: RuntimeKind,
    cli_tool: Option<String>,
    container_id: Option<String>,
    runtime_id: Option<String>,
    workspace_id: Uuid,
    organization_id: Uuid,
    user_id: Uuid,
    status: AgentStatus,
}

impl From<AgentAggregateRow> for AgentAggregate {
    fn from(row: AgentAggregateRow) -> Self {
        Self {
            id: row.id,
            runtime_kind: row.runtime_kind,
            cli_tool: row.cli_tool,
            container_id: row.container_id,
            runtime_id: row.runtime_id,
            workspace_id: row.workspace_id,
            organization_id: row.organization_id,
            user_id: row.user_id,
            status: row.status,
        }
    }
}

/// Enriched agent row with owner and project info joined in.
///
/// Used by user-facing list/get endpoints so the frontend can display
/// `ownerUsername` / `ownerEmail` / `projectName` without extra round trips.
/// Timestamps serialize as epoch milliseconds to match the frontend
/// `ManagedAgent` TypeScript contract.
///
#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AgentListItem {
    pub id: Uuid,
    pub name: Option<String>,
    pub status: AgentStatus,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub cli_tool: Option<String>,
    pub runtime_kind: RuntimeKind,
    pub system_prompt: Option<String>,
    pub container_id: Option<String>,
    pub cli_session_id: Option<String>,
    pub cwd: Option<String>,
    pub current_tool: Option<String>,
    pub tokens_current: i64,
    pub tokens_cumulative: i64,
    pub git_status: Option<String>,
    pub runtime_id: Option<String>,
    pub organization_id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    pub user_id: Uuid,
    pub owner_username: Option<String>,
    pub owner_email: Option<String>,
    pub workspace_name: Option<String>,
    pub project_name: Option<String>,
    #[serde(serialize_with = "serialize_optional_ts_millis")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "serialize_optional_ts_millis")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "serialize_optional_ts_millis")]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "serialize_ts_millis")]
    pub created_at: DateTime<Utc>,
    #[serde(serialize_with = "serialize_ts_millis")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CreateAgentParams<'a> {
    pub name: Option<&'a str>,
    pub model: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub cli_tool: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub workspace_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub system_prompt: Option<&'a str>,
}

/// Serialize `DateTime<Utc>` as epoch milliseconds (matches frontend numeric contract).
fn serialize_ts_millis<S>(ts: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_i64(ts.timestamp_millis())
}

/// Serialize `Option<DateTime<Utc>>` as epoch milliseconds or null.
fn serialize_optional_ts_millis<S>(ts: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match ts {
        Some(t) => serializer.serialize_i64(t.timestamp_millis()),
        None => serializer.serialize_none(),
    }
}

/// SELECT fragment used by every enriched agent query. Joins users + projects
/// so the frontend can display owner and project names without extra queries.
const AGENT_ENRICHED_SELECT: &str = r#"SELECT
    a.id,
    a.name,
    a.status,
    a.model,
    a.provider,
    a.cli_tool,
    a.runtime_kind,
    a.system_prompt,
    a.container_id,
    a.cli_session_id,
    a.cwd,
    a.current_tool,
    a.tokens_current,
    a.tokens_cumulative,
    a.git_status,
    a.runtime_id,
    a.organization_id,
    a.workspace_id,
    a.project_id,
    a.user_id,
    u.display_name AS owner_username,
    u.email        AS owner_email,
    w.name         AS workspace_name,
    p.name         AS project_name,
    a.started_at,
    a.ended_at,
    a.last_activity_at,
    a.created_at,
    a.updated_at
FROM agents a
LEFT JOIN users u    ON a.user_id    = u.id
LEFT JOIN workspaces w ON a.workspace_id = w.id
LEFT JOIN projects p ON a.project_id = p.id"#;

/// Database access layer for agents. All queries enforce tenant isolation
/// via `WHERE organization_id = $N`.
pub struct AgentRepository {
    pool: PgPool,
}

impl AgentRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List agents for the current tenant, ordered by most recent first.
    pub async fn list(&self, scope: &TenantScope, limit: i64, offset: i64) -> AppResult<Vec<Agent>> {
        let agents = sqlx::query_as::<_, Agent>(
            r#"SELECT * FROM agents
               WHERE organization_id = $1
               ORDER BY created_at DESC
               LIMIT $2 OFFSET $3"#,
        )
        .bind(scope.org_id().as_uuid())
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        Ok(agents)
    }

    /// List agents with owner + project names joined in. Used by user-facing
    /// `/api/v1/agents` so the UI can render owner info.
    pub async fn list_with_owner(&self, scope: &TenantScope, limit: i64, offset: i64) -> AppResult<Vec<AgentListItem>> {
        let query = format!(
            "{AGENT_ENRICHED_SELECT}\n\
             WHERE a.organization_id = $1\n\
             ORDER BY a.created_at DESC\n\
             LIMIT $2 OFFSET $3"
        );
        let rows = sqlx::query_as::<_, AgentListItem>(&query)
            .bind(scope.org_id().as_uuid())
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// List agents with owner + project names joined in, optionally filtered by
    /// `runtime_kind`. When `kind` is `None` this delegates to `list_with_owner`.
    ///
    /// Used by the CQRS read-side `AgentQueryService::find_by_runtime_kind`.
    pub async fn list_with_owner_filtered(
        &self,
        scope: &TenantScope,
        kind: Option<RuntimeKind>,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<AgentListItem>> {
        match kind {
            Some(k) => {
                let query = format!(
                    "{AGENT_ENRICHED_SELECT}\n\
                     WHERE a.organization_id = $1 AND a.runtime_kind = $2\n\
                     ORDER BY a.created_at DESC\n\
                     LIMIT $3 OFFSET $4"
                );
                let rows = sqlx::query_as::<_, AgentListItem>(&query)
                    .bind(scope.org_id().as_uuid())
                    .bind(k)
                    .bind(limit)
                    .bind(offset)
                    .fetch_all(&self.pool)
                    .await?;
                Ok(rows)
            }
            None => self.list_with_owner(scope, limit, offset).await,
        }
    }

    /// Get a single agent by ID (tenant-scoped).
    pub async fn find_by_id(&self, scope: &TenantScope, id: AgentId) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>("SELECT * FROM agents WHERE id = $1 AND organization_id = $2")
            .bind(id.as_uuid())
            .bind(scope.org_id().as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Transaction-bound variant used by assignment enqueue after acquiring the
    /// agent lifecycle lock. Reading the runtime kind and HMAC secret on the
    /// caller's transaction keeps the generation fingerprint atomic with the
    /// assignment outbox insert.
    pub async fn find_by_id_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &TenantScope,
        id: AgentId,
    ) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>("SELECT * FROM agents WHERE id = $1 AND organization_id = $2")
            .bind(id.as_uuid())
            .bind(scope.org_id().as_uuid())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Cross-tenant lookup for the platform-admin lifecycle coordinator.
    /// The caller must already have passed the platform-admin gate and hold
    /// this Agent's lifecycle advisory lock.
    pub(crate) async fn find_by_id_as_platform_admin_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        id: AgentId,
    ) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>("SELECT * FROM agents WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Final expected-container CAS for platform-admin deletion. This stays
    /// transaction-bound so no unscoped deletion primitive is exposed.
    pub(crate) async fn delete_as_platform_admin_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        id: AgentId,
        expected_container_id: Option<&str>,
    ) -> AppResult<bool> {
        let result = sqlx::query("DELETE FROM agents WHERE id = $1 AND container_id IS NOT DISTINCT FROM $2")
            .bind(id.as_uuid())
            .bind(expected_container_id)
            .execute(&mut **tx)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn clear_container_as_platform_admin_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        id: AgentId,
        organization_id: Uuid,
        expected_container_id: &str,
    ) -> AppResult<bool> {
        let result = sqlx::query(
            r#"UPDATE agents
                  SET nats_connect_password = NULL,
                      hmac_secret = NULL,
                      container_id = NULL,
                      container_image_identity = NULL,
                      interactive_lease_expires_at = NULL,
                      interactive_owner_session_id = NULL,
                      status = 'offline',
                      ended_at = NOW(),
                      updated_at = NOW()
                WHERE id = $1
                  AND organization_id = $2
                  AND container_id = $3"#,
        )
        .bind(id.as_uuid())
        .bind(organization_id)
        .bind(expected_container_id)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn set_container_as_platform_admin_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        id: AgentId,
        organization_id: Uuid,
        container_id: &str,
        hmac_secret: &str,
        nats_connect_password: &str,
        image_identity: &serde_json::Value,
    ) -> AppResult<bool> {
        let result = sqlx::query(
            r#"UPDATE agents
                  SET container_id = $3,
                      hmac_secret = $4,
                      nats_connect_password = $5,
                      container_image_identity = $6,
                      interactive_lease_expires_at = NULL,
                      interactive_owner_session_id = NULL,
                      status = 'idle',
                      started_at = COALESCE(started_at, NOW()),
                      updated_at = NOW()
                WHERE id = $1
                  AND organization_id = $2
                  AND container_id IS NULL"#,
        )
        .bind(id.as_uuid())
        .bind(organization_id)
        .bind(container_id)
        .bind(hmac_secret)
        .bind(nats_connect_password)
        .bind(image_identity)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Get a single agent by ID with owner + project joined in (tenant-scoped).
    pub async fn find_with_owner_by_id(&self, scope: &TenantScope, id: AgentId) -> AppResult<AgentListItem> {
        let query = format!(
            "{AGENT_ENRICHED_SELECT}\n\
             WHERE a.id = $1 AND a.organization_id = $2"
        );
        sqlx::query_as::<_, AgentListItem>(&query)
            .bind(id.as_uuid())
            .bind(scope.org_id().as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Create provider agents ready for chat and Container CLI agents offline
    /// until their container has actually started.
    ///
    /// `runtime_kind` must be derived via
    /// [`crate::domain::agent::AgentCreateRuntimePolicy`] so the row satisfies
    /// the `agents_runtime_kind_invariants` CHECK; relying on the column
    /// DEFAULT (`'api'`) violates it for any row with a `cli_tool`.
    pub async fn create(
        &self,
        scope: &TenantScope,
        params: CreateAgentParams<'_>,
        runtime_kind: RuntimeKind,
    ) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>(
            r#"INSERT INTO agents (organization_id, workspace_id, user_id, name, model, provider, cli_tool, cwd, project_id, status, system_prompt, runtime_kind)
               VALUES (
                   $1,
                   COALESCE(
                       $2::uuid,
                       (SELECT id
                          FROM workspaces
                         WHERE organization_id = $1
                           AND deleted_at IS NULL
                         ORDER BY created_at ASC
                         LIMIT 1)
                   ),
                   $3, $4, $5, $6, $7, $8, $9,
                   CASE WHEN $11 = 'container' THEN 'offline'::agent_status ELSE 'idle'::agent_status END,
                   $10, $11
               )
               RETURNING *"#,
        )
        .bind(scope.org_id().as_uuid())
        .bind(params.workspace_id)
        .bind(scope.user_id().as_uuid())
        .bind(params.name)
        .bind(params.model)
        .bind(params.provider)
        .bind(params.cli_tool)
        .bind(params.cwd)
        .bind(params.project_id)
        .bind(params.system_prompt)
        .bind(runtime_kind.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Create a new agent from a typed [`NewAgent`] aggregate factory, atomically
    /// writing the `agent.enrolled` audit event for host CLI agents.
    ///
    /// Returns the UUID that was assigned to the new agent row.
    ///
    /// The INSERT and (for `RuntimeKind::Cli`) the events INSERT run inside a
    /// single database transaction so that either both succeed or neither does.
    /// Container and API agents produce no audit event from this path.
    ///
    /// This is a thin wrapper around [`create_aggregate_in_tx`] that manages its
    /// own transaction. When the caller needs to compose this INSERT with other
    /// writes in the same transaction (e.g. enrollment idempotency record), use
    /// `create_aggregate_in_tx` directly and commit the outer transaction.
    pub async fn create_aggregate(&self, scope: &TenantScope, new: NewAgent) -> AppResult<Uuid> {
        let runtime_kind = new.runtime_kind();
        let mut tx = self.pool.begin().await.map_err(AppError::from)?;
        let id = self.create_aggregate_in_tx(&mut tx, scope, new).await?;
        tx.commit().await.map_err(AppError::from)?;
        metrics::counter!(
            "agents_created_total",
            "runtime_kind" => runtime_kind.as_str()
        )
        .increment(1);
        Ok(id)
    }

    /// Variant of [`create_aggregate`] that participates in the caller's
    /// transaction. The caller is responsible for committing or rolling back
    /// the transaction.
    ///
    /// For host-cli agents the PK is derived from the UUIDv7 embedded in
    /// `runtime_id` ("host-<uuid>"). For all other runtime kinds a fresh
    /// UUIDv7 is generated so the caller has a stable ID immediately.
    pub async fn create_aggregate_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &TenantScope,
        new: NewAgent,
    ) -> AppResult<Uuid> {
        let id = new
            .runtime_id()
            .and_then(|rid| rid.strip_prefix("host-"))
            .and_then(|tail| Uuid::parse_str(tail).ok())
            .unwrap_or_else(Uuid::now_v7);

        let status_str = new.initial_status().to_string();

        sqlx::query(
            r#"INSERT INTO agents (
                   id, organization_id, workspace_id, user_id,
                   name, model, provider, cli_tool, cwd, project_id,
                   status, system_prompt,
                   runtime_kind, runtime_id, hmac_secret, nats_connect_password
               ) VALUES (
                   $1, $2, $3, $4,
                   $5, $6, $7, $8, $9, $10,
                   $11::agent_status, $12,
                   $13, $14, $15, $16
               )"#,
        )
        .bind(id)
        .bind(scope.org_id().as_uuid())
        .bind(new.workspace_id())
        .bind(scope.user_id().as_uuid())
        .bind(new.name())
        .bind(new.model())
        .bind(new.provider())
        .bind(new.cli_tool())
        .bind(new.cwd())
        .bind(new.project_id())
        .bind(&status_str)
        .bind(new.system_prompt())
        .bind(new.runtime_kind().to_string())
        .bind(new.runtime_id())
        .bind(new.hmac_secret())
        .bind(new.nats_connect_password())
        .execute(&mut **tx)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(ref db_err) = e {
                let msg = db_err.message();
                if msg.contains("agents_runtime_kind_check") || msg.contains("agents_runtime_kind_invariants") {
                    metrics::counter!("agents_check_constraint_violations_total").increment(1);
                }
            }
            AppError::from(e)
        })?;

        if new.runtime_kind() == RuntimeKind::Cli {
            let payload = json!({
                "runtime_kind": "cli",
                "cli_tool": new.cli_tool(),
                "project_id": new.project_id(),
                "actor_user_id": scope.user_id().as_uuid(),
            });
            sqlx::query(
                r#"INSERT INTO events (organization_id, agent_id, event_type, payload)
                   VALUES ($1, $2, 'agent.enrolled', $3)"#,
            )
            .bind(scope.org_id().as_uuid())
            .bind(id)
            .bind(payload)
            .execute(&mut **tx)
            .await
            .map_err(AppError::from)?;
        }

        Ok(id)
    }

    /// Fetch the `hmac_secret` and `nats_connect_password` stored on a Host CLI
    /// agent row. These columns are excluded from [`AgentListItem`] via
    /// `#[serde(skip_serializing)]` so they are never returned in list/get
    /// responses; use this method when the enrollment service needs to rebuild
    /// the env block for an idempotent replay.
    ///
    /// Returns `(hmac_secret, nats_connect_password)`.
    pub async fn fetch_host_cli_credentials(&self, scope: &TenantScope, id: Uuid) -> AppResult<(String, String)> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT hmac_secret, nats_connect_password FROM agents
             WHERE id = $1 AND organization_id = $2",
        )
        .bind(id)
        .bind(scope.org_id().as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::from)?;

        match row {
            Some((Some(h), Some(p))) => Ok((h, p)),
            Some(_) => Err(AgentRepositoryPolicy::missing_host_cli_credentials()),
            None => Err(AgentRepositoryPolicy::agent_uuid_not_found(id)),
        }
    }

    /// Fetch just the `user_id` (owner) of an agent without loading the full row.
    ///
    /// The query is scoped by `organization_id` so a cross-org lookup returns
    /// `NotFound` (404) rather than leaking whether the UUID exists.
    pub async fn fetch_owner_id(&self, scope: &TenantScope, id: Uuid) -> AppResult<Uuid> {
        let row: Option<(Uuid,)> = sqlx::query_as("SELECT user_id FROM agents WHERE id = $1 AND organization_id = $2")
            .bind(id)
            .bind(scope.org_id().as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::from)?;

        row.map(|(uid,)| uid).ok_or_else(|| AgentRepositoryPolicy::agent_uuid_not_found(id))
    }

    /// Load the write-side aggregate root for a single agent (tenant-scoped).
    ///
    /// Returns typed `runtime_kind`, `cli_tool`, `container_id`, `runtime_id`,
    /// and identity columns so lifecycle and enrollment services can operate on
    /// a fully typed aggregate instead of the raw `Agent` DB entity.
    pub async fn find_aggregate(&self, scope: &TenantScope, id: Uuid) -> AppResult<AgentAggregate> {
        sqlx::query_as::<_, AgentAggregateRow>(
            "SELECT id, runtime_kind, cli_tool, container_id, runtime_id,
                    workspace_id, organization_id, user_id, status
             FROM agents
             WHERE id = $1 AND organization_id = $2",
        )
        .bind(id)
        .bind(scope.org_id().as_uuid())
        .fetch_optional(&self.pool)
        .await?
        .map(AgentAggregate::from)
        .ok_or_else(|| AgentRepositoryPolicy::agent_uuid_not_found(id))
    }

    /// Recheck lifecycle admission after the caller acquires the per-Agent
    /// advisory lock. A true result remains idle until that lock is released
    /// because every task claim takes the same lock first.
    pub(crate) async fn lifecycle_is_idle_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        scope: &TenantScope,
        id: AgentId,
    ) -> AppResult<bool> {
        agentforge_db::agent_work_admission_is_idle_in_tx(tx, scope.org_id().as_uuid(), id.as_uuid())
            .await?
            .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Renew the short browser-terminal input lease while the expected
    /// container is still current. An existing terminal lease permits follow-up
    /// keystrokes after hooks mark the Agent working; unrelated working Agents
    /// remain fenced.
    pub(crate) async fn renew_interactive_lease_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        scope: &TenantScope,
        id: AgentId,
        expected_container_id: &str,
    ) -> AppResult<bool> {
        Ok(sqlx::query_scalar(
            r#"UPDATE agents agent
                   SET interactive_owner_session_id = CASE
                           WHEN interactive_lease_expires_at IS NULL
                             OR interactive_lease_expires_at <= NOW()
                           THEN NULL
                           ELSE interactive_owner_session_id
                       END,
                       interactive_lease_expires_at = GREATEST(
                           COALESCE(interactive_lease_expires_at, NOW()),
                           NOW() + INTERVAL '60 seconds'
                       ),
                       updated_at = NOW()
                 WHERE agent.id = $1
                   AND agent.organization_id = $2
                   AND agent.container_id = $3
                   AND agent.container_image_identity IS NOT NULL
                   AND (agent.status <> 'working' OR agent.interactive_lease_expires_at IS NOT NULL)
                   AND NOT EXISTS (
                         SELECT 1 FROM participants participant
                          WHERE participant.organization_id = agent.organization_id
                            AND participant.agent_id = agent.id
                            AND participant.status = 'busy'
                       )
                   AND NOT EXISTS (
                         SELECT 1 FROM orchestration_tasks task
                          WHERE task.organization_id = agent.organization_id
                            AND task.assigned_agent_id = agent.id
                            AND task.status = 'working'
                       )
             RETURNING TRUE"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(expected_container_id)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false))
    }

    /// Update agent fields (name, model, provider, system_prompt). Only non-None values are updated.
    pub async fn update(
        &self,
        scope: &TenantScope,
        id: AgentId,
        name: Option<&str>,
        model: Option<&str>,
        provider: Option<&str>,
        system_prompt: Option<&str>,
    ) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents SET
                   name = COALESCE($3, name),
                   model = COALESCE($4, model),
                   provider = COALESCE($5, provider),
                   system_prompt = CASE
                       WHEN $6::text IS NULL THEN system_prompt
                       WHEN $6 = '' THEN NULL
                       ELSE $6
                   END,
                   updated_at = NOW()
               WHERE id = $1 AND organization_id = $2
               RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(name)
        .bind(model)
        .bind(provider)
        .bind(system_prompt)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Update an agent's status (tenant-scoped).
    pub async fn update_status(&self, scope: &TenantScope, id: AgentId, status: AgentStatus) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents SET status = $3, updated_at = NOW()
               WHERE id = $1 AND organization_id = $2
               RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(status)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Record the docker container backing this agent, the sidecar's HMAC
    /// envelope key, and the per-agent NATS connect password. Flips status to
    /// `idle` in one statement so the frontend tab logic (which reads
    /// `containerId`) stays consistent with the actual lifecycle.
    ///
    /// `hmac_secret` is injected into the container env as `HMAC_SECRET`; the
    /// backend result consumer (issue #39) fetches it back to verify
    /// `SignedEnvelope` signatures. `nats_connect_password` is embedded in the
    /// container's `NATS_URL` user-info and validated by the auth callout
    /// service (issue #38 phase 2). Both are per-container random UUIDs — the
    /// two are stored in separate columns so a DB read that leaks one does
    /// not also yield the other attacker surface (subject authorization vs.
    /// envelope forgery). Callers MUST treat both strings as secrets — do not
    /// log them.
    pub async fn set_container(
        &self,
        scope: &TenantScope,
        id: AgentId,
        container_id: &str,
        hmac_secret: &str,
        nats_connect_password: &str,
        image_identity: &serde_json::Value,
    ) -> AppResult<Agent> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents
                  SET container_id          = $3,
                      hmac_secret           = $4,
                      nats_connect_password = $5,
                      container_image_identity = $6,
                      interactive_lease_expires_at = NULL,
                      interactive_owner_session_id = NULL,
                      status = 'idle',
                      started_at = COALESCE(started_at, NOW()),
                      updated_at = NOW()
                WHERE id = $1 AND organization_id = $2
                  AND container_id IS NULL
                RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(container_id)
        .bind(hmac_secret)
        .bind(nats_connect_password)
        .bind(image_identity)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AgentRepositoryPolicy::agent_not_found(id))
    }

    /// Attach verified image evidence only while the same container is still
    /// current. The container-id CAS prevents a late reconcile from stamping a
    /// replacement container with stale evidence.
    pub async fn set_container_image_identity(
        &self,
        scope: &TenantScope,
        id: AgentId,
        container_id: &str,
        image_identity: &serde_json::Value,
    ) -> AppResult<bool> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents
                  SET container_image_identity = $4,
                      updated_at = NOW()
                WHERE id = $1
                  AND organization_id = $2
                  AND container_id = $3
                RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(container_id)
        .bind(image_identity)
        .fetch_optional(&self.pool)
        .await
        .map(|agent| agent.is_some())
        .map_err(Into::into)
    }

    /// Clear container + HMAC + NATS password references and flip status to
    /// `offline` after a stop. Column-order note: `nats_connect_password` is
    /// nulled FIRST, then `hmac_secret` — so an interruption mid-statement
    /// (unlikely but nonzero) still disables NATS auth before envelope
    /// verification. Dropping both secrets is deliberate — keeping stale
    /// keys after the container dies only widens the window in which leaked
    /// material stays verifiable. A fresh `start_agent` writes fresh UUIDs.
    pub async fn clear_container(
        &self,
        scope: &TenantScope,
        id: AgentId,
        expected_container_id: &str,
    ) -> AppResult<bool> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents
                  SET nats_connect_password = NULL,
                      hmac_secret           = NULL,
                      container_id          = NULL,
                      container_image_identity = NULL,
                      interactive_lease_expires_at = NULL,
                      interactive_owner_session_id = NULL,
                      status = 'offline',
                      ended_at = NOW(),
                      updated_at = NOW()
                WHERE id = $1
                  AND organization_id = $2
                  AND container_id = $3
                RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(expected_container_id)
        .fetch_optional(&self.pool)
        .await
        .map(|agent| agent.is_some())
        .map_err(Into::into)
    }

    /// Revoke a container's persisted credentials without losing its Docker
    /// reference when removal could not be confirmed. A later reconcile can
    /// still find and remove it, but it can no longer authenticate or submit
    /// signed results through the current Agent row.
    pub async fn quarantine_container(
        &self,
        scope: &TenantScope,
        id: AgentId,
        expected_container_id: &str,
    ) -> AppResult<bool> {
        sqlx::query_as::<_, Agent>(
            r#"UPDATE agents
                  SET nats_connect_password = NULL,
                      hmac_secret = NULL,
                      container_image_identity = NULL,
                      interactive_lease_expires_at = NULL,
                      interactive_owner_session_id = NULL,
                      status = 'offline',
                      ended_at = NOW(),
                      updated_at = NOW()
                WHERE id = $1
                  AND organization_id = $2
                  AND container_id = $3
                RETURNING *"#,
        )
        .bind(id.as_uuid())
        .bind(scope.org_id().as_uuid())
        .bind(expected_container_id)
        .fetch_optional(&self.pool)
        .await
        .map(|agent| agent.is_some())
        .map_err(Into::into)
    }

    /// Hard-delete an agent (tenant-scoped).
    pub async fn delete(&self, scope: &TenantScope, id: AgentId) -> AppResult<()> {
        let result = sqlx::query("DELETE FROM agents WHERE id = $1 AND organization_id = $2")
            .bind(id.as_uuid())
            .bind(scope.org_id().as_uuid())
            .execute(&self.pool)
            .await?;

        if result.rows_affected() == 0 {
            return Err(AgentRepositoryPolicy::agent_not_found(id));
        }
        Ok(())
    }

    /// Count agents for the current tenant.
    pub async fn count(&self, scope: &TenantScope) -> AppResult<i64> {
        let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM agents WHERE organization_id = $1")
            .bind(scope.org_id().as_uuid())
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    // --- Collaborator operations ---

    /// List collaborators for an agent (after verifying tenant ownership).
    pub async fn list_collaborators(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
    ) -> AppResult<Vec<AgentCollaborator>> {
        // Verify agent belongs to tenant
        self.find_by_id(scope, agent_id).await?;

        let collabs = sqlx::query_as::<_, AgentCollaborator>(
            r#"SELECT * FROM agent_collaborators
               WHERE agent_id = $1
               ORDER BY created_at ASC"#,
        )
        .bind(agent_id.as_uuid())
        .fetch_all(&self.pool)
        .await?;
        Ok(collabs)
    }

    /// Add a collaborator to an agent.
    pub async fn add_collaborator(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        user_id: Uuid,
        permission: &str,
    ) -> AppResult<AgentCollaborator> {
        // Verify agent belongs to tenant
        self.find_by_id(scope, agent_id).await?;

        // F013: the target user must be a member of the agent's org. The raw FK
        // only proves the user exists globally, so `INSERT ... SELECT ... WHERE
        // EXISTS(membership)` rejects adding a foreign-org user as a collaborator
        // atomically (no insert when the membership is absent).
        let result = sqlx::query_as::<_, AgentCollaborator>(
            r#"INSERT INTO agent_collaborators (agent_id, user_id, permission)
               SELECT $1, $2, $3
               WHERE EXISTS (SELECT 1 FROM organization_members WHERE organization_id = $4 AND user_id = $2)
               RETURNING *"#,
        )
        .bind(agent_id.as_uuid())
        .bind(user_id)
        .bind(permission)
        .bind(scope.org_id().as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db_err) if db_err.constraint().is_some() => {
                AgentRepositoryPolicy::collaborator_already_exists()
            }
            _ => e.into(),
        })?;
        result.ok_or_else(|| AgentRepositoryPolicy::organization_member_not_found(scope.org_id().as_uuid()))
    }

    /// Update a collaborator's permission.
    pub async fn update_collaborator(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        user_id: Uuid,
        permission: &str,
    ) -> AppResult<AgentCollaborator> {
        // Verify agent belongs to tenant
        self.find_by_id(scope, agent_id).await?;
        self.update_collaborator_row(scope, agent_id, user_id, permission).await
    }

    /// The update statement itself; it constrains the Agent's organization even
    /// without the caller's `find_by_id` pre-check.
    async fn update_collaborator_row(
        &self,
        scope: &TenantScope,
        agent_id: AgentId,
        user_id: Uuid,
        permission: &str,
    ) -> AppResult<AgentCollaborator> {
        sqlx::query_as::<_, AgentCollaborator>(
            r#"UPDATE agent_collaborators SET permission = $3
               WHERE agent_id = $1 AND user_id = $2
                 AND EXISTS (SELECT 1 FROM agents a WHERE a.id = $1 AND a.organization_id = $4)
               RETURNING *"#,
        )
        .bind(agent_id.as_uuid())
        .bind(user_id)
        .bind(permission)
        .bind(scope.org_id().as_uuid())
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AgentRepositoryPolicy::collaborator_not_found(agent_id, user_id))
    }

    /// Remove a collaborator from an agent.
    pub async fn remove_collaborator(&self, scope: &TenantScope, agent_id: AgentId, user_id: Uuid) -> AppResult<()> {
        // Verify agent belongs to tenant
        self.find_by_id(scope, agent_id).await?;
        self.remove_collaborator_row(scope, agent_id, user_id).await
    }

    /// The delete statement itself; it constrains the Agent's organization even
    /// without the caller's `find_by_id` pre-check.
    async fn remove_collaborator_row(&self, scope: &TenantScope, agent_id: AgentId, user_id: Uuid) -> AppResult<()> {
        let result = sqlx::query(
            "DELETE FROM agent_collaborators WHERE agent_id = $1 AND user_id = $2
               AND EXISTS (SELECT 1 FROM agents a WHERE a.id = $1 AND a.organization_id = $3)",
        )
        .bind(agent_id.as_uuid())
        .bind(user_id)
        .bind(scope.org_id().as_uuid())
        .execute(&self.pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(AgentRepositoryPolicy::collaborator_not_found(agent_id, user_id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Build an `AgentListItem` with deterministic field values for serde tests.
    fn sample_item() -> AgentListItem {
        AgentListItem {
            id: Uuid::nil(),
            name: Some("Frontend".into()),
            status: AgentStatus::Working,
            model: Some("claude".into()),
            provider: Some("anthropic".into()),
            cli_tool: Some("claude".into()),
            runtime_kind: RuntimeKind::Container,
            system_prompt: None,
            container_id: Some("c-123".into()),
            cli_session_id: Some("cli-42".into()),
            cwd: Some("/workspace".into()),
            current_tool: Some("Edit".into()),
            tokens_current: 100,
            tokens_cumulative: 9000,
            git_status: Some("clean".into()),
            runtime_id: Some("af-deadbeef".into()),
            organization_id: Uuid::nil(),
            workspace_id: Uuid::nil(),
            project_id: None,
            user_id: Uuid::nil(),
            owner_username: Some("alice".into()),
            owner_email: Some("alice@example.com".into()),
            workspace_name: Some("Default".into()),
            project_name: Some("Workshop".into()),
            started_at: None,
            ended_at: None,
            last_activity_at: Some(Utc.timestamp_millis_opt(1_700_000_050_000).unwrap()),
            created_at: Utc.timestamp_millis_opt(1_700_000_000_000).unwrap(),
            updated_at: Utc.timestamp_millis_opt(1_700_000_100_000).unwrap(),
        }
    }

    #[test]
    fn agent_list_item_serializes_owner_fields_as_camel_case() {
        let value = serde_json::to_value(sample_item()).unwrap();
        assert_eq!(value["ownerUsername"], "alice");
        assert_eq!(value["ownerEmail"], "alice@example.com");
        assert_eq!(value["projectName"], "Workshop");
    }

    #[test]
    fn agent_list_item_timestamps_are_epoch_milliseconds() {
        let value = serde_json::to_value(sample_item()).unwrap();
        assert_eq!(value["createdAt"], 1_700_000_000_000_i64);
        assert_eq!(value["updatedAt"], 1_700_000_100_000_i64);
        assert_eq!(value["startedAt"], serde_json::Value::Null);
        assert_eq!(value["endedAt"], serde_json::Value::Null);
    }

    #[test]
    fn agent_list_item_snake_case_keys_are_absent() {
        // Guard against regressions where someone drops the
        // `#[serde(rename_all = "camelCase")]` attribute.
        let value = serde_json::to_value(sample_item()).unwrap();
        let obj = value.as_object().unwrap();
        assert!(!obj.contains_key("owner_username"));
        assert!(!obj.contains_key("owner_email"));
        assert!(!obj.contains_key("project_name"));
        assert!(!obj.contains_key("container_id"));
        assert!(!obj.contains_key("cli_session_id"));
        assert!(!obj.contains_key("created_at"));
    }

    #[test]
    fn agent_list_item_handles_missing_owner() {
        let mut item = sample_item();
        item.owner_username = None;
        item.owner_email = None;
        let value = serde_json::to_value(item).unwrap();
        assert_eq!(value["ownerUsername"], serde_json::Value::Null);
        assert_eq!(value["ownerEmail"], serde_json::Value::Null);
    }

    /// Seed one org + workspace + user + membership. Returns `(TenantScope, user_uuid)`.
    async fn seed_user_with_org(pool: &sqlx::PgPool) -> (TenantScope, uuid::Uuid) {
        let org_uuid = uuid::Uuid::new_v4();
        let user_uuid = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
            .bind(org_uuid)
            .bind(format!("Org {org_uuid}"))
            .bind(format!("org-{org_uuid}"))
            .execute(pool)
            .await
            .expect("seed org");
        sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
            .bind(org_uuid)
            .execute(pool)
            .await
            .expect("seed workspace");
        sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(user_uuid)
            .bind(format!("u-{user_uuid}@example.com"))
            .execute(pool)
            .await
            .expect("seed user");
        sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'owner')")
            .bind(org_uuid)
            .bind(user_uuid)
            .execute(pool)
            .await
            .expect("seed membership");
        let scope = crate::test_support::tenant_scope_for_ids(org_uuid, user_uuid);
        (scope, user_uuid)
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn system_prompt_round_trips_through_create_and_enriched_read(pool: sqlx::PgPool) {
        let (scope, _user) = seed_user_with_org(&pool).await;
        let repo = AgentRepository::new(pool);
        let created = repo
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("agent-1"),
                    model: Some("claude-sonnet-4-6"),
                    provider: Some("anthropic"),
                    workspace_id: Some(scope.org_id().as_uuid()),
                    system_prompt: Some("you are helpful"),
                    ..Default::default()
                },
                RuntimeKind::Api,
            )
            .await
            .expect("create");
        assert_eq!(created.system_prompt.as_deref(), Some("you are helpful"));

        let enriched = repo.find_with_owner_by_id(&scope, created.id).await.expect("find_with_owner");
        assert_eq!(
            enriched.system_prompt.as_deref(),
            Some("you are helpful"),
            "enriched read must include system_prompt"
        );
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn update_system_prompt_empty_string_clears_value(pool: sqlx::PgPool) {
        let (scope, _user) = seed_user_with_org(&pool).await;
        let repo = AgentRepository::new(pool);
        let created = repo
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("agent"),
                    model: Some("claude-sonnet-4-6"),
                    provider: Some("anthropic"),
                    workspace_id: Some(scope.org_id().as_uuid()),
                    system_prompt: Some("original"),
                    ..Default::default()
                },
                RuntimeKind::Api,
            )
            .await
            .expect("create");
        let agent_id = created.id;

        // None = no change
        let after_none = repo.update(&scope, agent_id, None, None, None, None).await.expect("update none");
        assert_eq!(after_none.system_prompt.as_deref(), Some("original"), "None preserves existing value");

        // Empty string = clear
        let after_clear = repo.update(&scope, agent_id, None, None, None, Some("")).await.expect("update clear");
        assert_eq!(after_clear.system_prompt, None, "empty string clears system_prompt");

        // Non-empty string = replace
        let after_set = repo.update(&scope, agent_id, None, None, None, Some("new prompt")).await.expect("update set");
        assert_eq!(after_set.system_prompt.as_deref(), Some("new prompt"));
    }

    /// Regression for the staging 500: creating a Container CLI agent through
    /// the legacy path must write `runtime_kind='container'`. Relying on the
    /// column DEFAULT ('api') violates `agents_runtime_kind_invariants` for
    /// any row with a `cli_tool` and the INSERT fails outright.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn create_with_cli_tool_persists_container_runtime_kind(pool: sqlx::PgPool) {
        let (scope, _user) = seed_user_with_org(&pool).await;
        let repo = AgentRepository::new(pool);
        let created = repo
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("container-agent"),
                    cli_tool: Some("claude"),
                    cwd: Some("/workspace"),
                    workspace_id: Some(scope.org_id().as_uuid()),
                    ..Default::default()
                },
                crate::domain::agent::AgentCreateRuntimePolicy::for_create(Some("claude")),
            )
            .await
            .expect("container-cli create must satisfy runtime-kind invariants");

        let enriched = repo.find_with_owner_by_id(&scope, created.id).await.expect("find_with_owner");
        assert_eq!(enriched.runtime_kind, RuntimeKind::Container);
        assert_eq!(enriched.cli_tool.as_deref(), Some("claude"));
        assert_eq!(enriched.status, AgentStatus::Offline);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn create_without_cli_tool_persists_api_runtime_kind(pool: sqlx::PgPool) {
        let (scope, _user) = seed_user_with_org(&pool).await;
        let repo = AgentRepository::new(pool);
        let created = repo
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("provider-agent"),
                    model: Some("claude-sonnet-4-6"),
                    provider: Some("anthropic"),
                    workspace_id: Some(scope.org_id().as_uuid()),
                    ..Default::default()
                },
                crate::domain::agent::AgentCreateRuntimePolicy::for_create(None),
            )
            .await
            .expect("create");

        let enriched = repo.find_with_owner_by_id(&scope, created.id).await.expect("find_with_owner");
        assert_eq!(enriched.runtime_kind, RuntimeKind::Api);
        assert_eq!(enriched.status, AgentStatus::Idle);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_migration_schema_agent_writers_persist_runtime_kind(pool: sqlx::PgPool) {
        use crate::services::agent::AgentService;

        let (scope, user_id) = seed_user_with_org(&pool).await;
        let organization_id = scope.org_id().as_uuid();
        let service = AgentService::new(AgentRepository::new(pool.clone()));
        let provider = service
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("provider-agent"),
                    model: Some("claude-sonnet-4-6"),
                    provider: Some("anthropic"),
                    workspace_id: Some(organization_id),
                    ..Default::default()
                },
            )
            .await
            .expect("create provider agent through the legacy service");
        let legacy = service
            .create(
                &scope,
                CreateAgentParams {
                    name: Some("container-agent"),
                    cli_tool: Some("claude"),
                    cwd: Some("/workspace"),
                    workspace_id: Some(organization_id),
                    ..Default::default()
                },
            )
            .await;
        let mcp_id = Uuid::now_v7();
        let mcp = McpAgentRepository::new(pool.clone())
            .insert_agent(McpAgentInsertRecord {
                agent_id: mcp_id,
                organization_id,
                workspace_id: organization_id,
                project_id: None,
                user_id,
                name: "MCP container-agent".into(),
                status: AgentStatus::Idle,
                container_id: Some("ctr-mcp-1".into()),
                container_image_identity: None,
                cli_tool: Some("codex".into()),
                model: Some("agentforge-agent:codex".into()),
                provider: Some("openai".into()),
            })
            .await;

        assert!(legacy.is_ok() && mcp.is_ok(), "legacy container INSERT: {legacy:?}, MCP container INSERT: {mcp:?}");
        for (id, kind, tool, container) in [
            (provider.id.as_uuid(), "api", None, None),
            (legacy.unwrap().id.as_uuid(), "container", Some("claude"), None),
            (mcp_id, "container", Some("codex"), Some("ctr-mcp-1")),
        ] {
            let row: (String, Option<String>, Option<String>) =
                sqlx::query_as("SELECT runtime_kind, cli_tool, container_id FROM agents WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .expect("read persisted agent runtime columns");
            assert_eq!((row.0.as_str(), row.1.as_deref(), row.2.as_deref()), (kind, tool, container));
        }
    }

    /// The MCP bridge inserts container-backed rows; they must carry both
    /// `cli_tool` and `runtime_kind='container'` to satisfy the CHECK, and a
    /// container-backed record without a cli_tool is a typed rejection
    /// instead of a database 500.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn mcp_insert_agent_satisfies_runtime_kind_invariants(pool: sqlx::PgPool) {
        let (scope, user_uuid) = seed_user_with_org(&pool).await;
        let org_uuid = scope.org_id().as_uuid();
        let repo = McpAgentRepository::new(pool.clone());

        let agent_id = Uuid::now_v7();
        repo.insert_agent(McpAgentInsertRecord {
            agent_id,
            organization_id: org_uuid,
            workspace_id: org_uuid,
            project_id: None,
            user_id: user_uuid,
            name: "MCP worker".into(),
            status: AgentStatus::Idle,
            container_id: Some("ctr-mcp-1".into()),
            container_image_identity: Some(serde_json::json!({
                "source": "agentforge-agent:claude",
                "imageId": format!("sha256:{}", "a".repeat(64)),
                "versionSource": "not-reported",
                "trust": "host-local"
            })),
            cli_tool: Some("codex".into()),
            model: Some("agentforge-agent:codex".into()),
            provider: Some("openai".into()),
        })
        .await
        .expect("container-backed MCP insert must satisfy runtime-kind invariants");

        let row: (String, Option<String>) = sqlx::query_as("SELECT runtime_kind, cli_tool FROM agents WHERE id = $1")
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .expect("read inserted agent");
        assert_eq!(row.0, "container");
        assert_eq!(row.1.as_deref(), Some("codex"));

        let owner_a = repo.begin_agent_work(org_uuid, agent_id, "ctr-mcp-1").await.expect("begin MCP work owner A");
        let (status, lease_outlives_sixty_seconds): (AgentStatus, bool) = sqlx::query_as(
            "SELECT status, interactive_lease_expires_at > NOW() + INTERVAL '50 seconds' FROM agents WHERE id = $1",
        )
        .bind(agent_id)
        .fetch_one(&pool)
        .await
        .expect("read MCP work ownership");
        assert_eq!(status, AgentStatus::Working);
        assert!(lease_outlives_sixty_seconds, "MCP monitor must receive a renewable 60s owner token");

        // Public status is presentation-only. Even an authorized Working->Idle
        // PATCH must not clear the durable execution owner and enable a
        // concurrent orchestration claim.
        AgentRepository::new(pool.clone())
            .update_status(&scope, AgentId::from(agent_id), AgentStatus::Idle)
            .await
            .expect("simulate public idle status write");
        let mut admission_tx = pool.begin().await.expect("begin admission check");
        agentforge_db::lock_agent_lifecycle_in_tx(&mut admission_tx, agent_id).await.expect("lock admission");
        assert_eq!(
            agentforge_db::agent_work_admission_is_idle_in_tx(&mut admission_tx, org_uuid, agent_id)
                .await
                .expect("check durable owner"),
            Some(false),
            "public status writes cannot release MCP execution ownership"
        );
        admission_tx.rollback().await.expect("rollback admission check");

        let owner_a_renewed = repo
            .renew_agent_work_lease(org_uuid, agent_id, "ctr-mcp-1", owner_a)
            .await
            .expect("renew owner A after public status write")
            .expect("public status must not defeat owner-token renewal");

        // Process pause/crash: the bounded lease expires and admission recovers
        // even though the presentation status is stale. A new prompt rotates
        // the deadline token; the resumed old monitor cannot renew or finish it.
        sqlx::query("UPDATE agents SET interactive_lease_expires_at = NOW() - INTERVAL '1 second' WHERE id = $1")
            .bind(agent_id)
            .execute(&pool)
            .await
            .expect("expire owner A");
        let mut recovered = pool.begin().await.expect("begin crash recovery check");
        agentforge_db::lock_agent_lifecycle_in_tx(&mut recovered, agent_id).await.unwrap();
        assert_eq!(
            agentforge_db::agent_work_admission_is_idle_in_tx(&mut recovered, org_uuid, agent_id).await.unwrap(),
            Some(true)
        );
        recovered.rollback().await.unwrap();

        let owner_b =
            repo.begin_agent_work(org_uuid, agent_id, "ctr-mcp-1").await.expect("begin replacement MCP owner B");
        assert!(
            repo.renew_agent_work_lease(org_uuid, agent_id, "ctr-mcp-1", owner_a_renewed).await.unwrap().is_none(),
            "stale monitor A must not renew owner B"
        );
        assert!(
            !repo.finish_agent_work(org_uuid, agent_id, "ctr-mcp-1", owner_a_renewed, AgentStatus::Idle).await.unwrap(),
            "stale monitor A must not clear owner B"
        );
        assert!(repo.finish_agent_work(org_uuid, agent_id, "ctr-mcp-1", owner_b, AgentStatus::Idle).await.unwrap());
        let lease: Option<chrono::DateTime<Utc>> =
            sqlx::query_scalar("SELECT interactive_lease_expires_at FROM agents WHERE id = $1")
                .bind(agent_id)
                .fetch_one(&pool)
                .await
                .expect("read released MCP lease");
        assert!(lease.is_none());

        // Container-backed record without a cli_tool: typed validation error.
        let err = repo
            .insert_agent(McpAgentInsertRecord {
                agent_id: Uuid::now_v7(),
                organization_id: org_uuid,
                workspace_id: org_uuid,
                project_id: None,
                user_id: user_uuid,
                name: "Broken MCP worker".into(),
                status: AgentStatus::Idle,
                container_id: Some("ctr-mcp-2".into()),
                container_image_identity: None,
                cli_tool: None,
                model: None,
                provider: None,
            })
            .await
            .expect_err("container without cli_tool cannot satisfy any CHECK arm");
        assert!(
            matches!(err.kind, agentforge_core::ErrorKind::Validation(_)),
            "expected typed validation rejection, got: {:?}",
            err.kind
        );
    }

    fn masked<T: std::fmt::Debug>(result: &AppResult<T>, id: uuid::Uuid) -> String {
        match result {
            Ok(value) => format!("Ok({value:?})"),
            Err(err) => format!("Err({})", err.to_string().replace(&id.to_string(), "<id>")),
        }
    }

    async fn collaborator_row(pool: &sqlx::PgPool, agent_id: uuid::Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT to_jsonb(c)::text FROM agent_collaborators c WHERE c.agent_id = $1")
            .bind(agent_id)
            .fetch_optional(pool)
            .await
            .expect("read collaborator row")
    }

    /// #1324: the collaborator statements constrain the Agent's organization
    /// themselves, beneath the public methods' `find_by_id` pre-check. A foreign
    /// Agent id returns exactly the unknown-id result and changes no row.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn collaborator_statements_are_constrained_by_organization(pool: sqlx::PgPool) {
        let (scope_a, user_a) = seed_user_with_org(&pool).await;
        let (scope_b, user_b) = seed_user_with_org(&pool).await;
        let mut agents = Vec::new();
        for (scope, user) in [(&scope_a, user_a), (&scope_b, user_b)] {
            let agent = uuid::Uuid::new_v4();
            sqlx::query(
                "INSERT INTO agents (id, organization_id, workspace_id, user_id, name, status)
                 VALUES ($1, $2, $2, $3, 'agent', 'idle')",
            )
            .bind(agent)
            .bind(scope.org_id().as_uuid())
            .bind(user)
            .execute(&pool)
            .await
            .expect("seed agent");
            sqlx::query("INSERT INTO agent_collaborators (agent_id, user_id, permission) VALUES ($1, $2, 'view')")
                .bind(agent)
                .bind(user)
                .execute(&pool)
                .await
                .expect("seed collaborator");
            agents.push(agent);
        }
        let (a_agent, b_agent, unknown) = (agents[0], agents[1], uuid::Uuid::new_v4());
        let repo = AgentRepository::new(pool.clone());
        let rows = || async { (collaborator_row(&pool, a_agent).await, collaborator_row(&pool, b_agent).await) };

        let before = rows().await;
        let foreign = repo.update_collaborator_row(&scope_b, AgentId::from(a_agent), user_a, "edit").await;
        let missing = repo.update_collaborator_row(&scope_b, AgentId::from(unknown), user_a, "edit").await;
        assert!(foreign.is_err(), "foreign collaborator update must fail");
        assert_eq!(masked(&foreign, a_agent), masked(&missing, unknown));
        assert_eq!(rows().await, before, "foreign collaborator update changed a row");
        let own = repo.update_collaborator_row(&scope_a, AgentId::from(a_agent), user_a, "edit").await;
        assert_eq!(own.expect("own collaborator update").permission, "edit");

        let before = rows().await;
        let foreign = repo.remove_collaborator_row(&scope_b, AgentId::from(a_agent), user_a).await;
        let missing = repo.remove_collaborator_row(&scope_b, AgentId::from(unknown), user_a).await;
        assert!(foreign.is_err(), "foreign collaborator removal must fail");
        assert_eq!(masked(&foreign, a_agent), masked(&missing, unknown));
        assert_eq!(rows().await, before, "foreign collaborator removal changed a row");
        repo.remove_collaborator_row(&scope_a, AgentId::from(a_agent), user_a).await.expect("own removal");
        assert_eq!(rows().await, (None, before.1));
    }
}
