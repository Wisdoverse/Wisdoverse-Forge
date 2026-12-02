//! Project service — business logic and validation.

use agentforge_core::{AppResult, ProjectId, TeamId, TenantScope, WorkspaceId};
use agentforge_db::entities::{Project, ProjectCloneAttempt};
use sqlx::PgPool;

pub(crate) use crate::domain::project_clone::CloneSummary;
use crate::domain::project_clone::{CloneApiPolicy, CloneAttemptStatus};
use crate::domain::resource::{ResourceListPage, ResourceName};
pub(crate) use crate::domain::resource::{resource_data_response, resource_delete_response};
use crate::repositories::project::{CloneRequest, ProjectCreateTx, ProjectRepository};
use crate::repositories::project_clone::ProjectCloneRepository;
use crate::repositories::resource::permission::ResourcePermissionRepository;
use crate::services::resource_permission::ResourcePermissionService;

#[derive(Debug, Clone)]
pub struct CreateProjectInput {
    pub workspace_id: WorkspaceId,
    pub team_id: Option<TeamId>,
    pub name: String,
    pub repository_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateProjectInput {
    pub name: Option<String>,
    pub repository_url: Option<Option<String>>,
}

/// A project plus its latest clone-attempt summary, the projection the API
/// surfaces (M6). `clone` is `None` when the project has no attempt yet
/// (`clone_status='none'`); the flat `Project` already carries the denormalized
/// `clone_status` column, so the summary is purely additive detail.
///
/// `#[serde(flatten)]` keeps the existing flat `Project` JSON shape intact (all
/// of `clone_status`, `repository_url`, `workspace_dir_name`, …) and ADDS a
/// `clone` key — so the M7 frontend reads `project.cloneStatus` plus
/// `project.clone.{status,resolvedBranch,headSha,errorClass,errorMessage,…}`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProjectWithClone {
    #[serde(flatten)]
    pub project: Project,
    pub clone: Option<CloneSummary>,
}

impl ProjectWithClone {
    fn new(project: Project, clone: Option<CloneSummary>) -> Self {
        Self { project, clone }
    }
}

/// Business logic layer for project operations.
pub struct ProjectService {
    repo: ProjectRepository,
    clones: ProjectCloneRepository,
    permissions: ResourcePermissionService,
}

impl ProjectService {
    pub fn new(
        repo: ProjectRepository,
        clones: ProjectCloneRepository,
        permission_repo: ResourcePermissionRepository,
    ) -> Self {
        Self { repo, clones, permissions: ResourcePermissionService::new(permission_repo) }
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self::new(
            ProjectRepository::new(pool.clone()),
            ProjectCloneRepository::new(pool.clone()),
            ResourcePermissionRepository::new(pool),
        )
    }

    /// List projects with pagination and optional workspace filter, each with its
    /// latest clone-attempt summary attached (one batched query, no N+1). Limit is
    /// capped at 100.
    pub async fn list(
        &self,
        scope: &TenantScope,
        workspace_id: Option<WorkspaceId>,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<ProjectWithClone>> {
        let page = ResourceListPage::new(limit, offset);
        let projects = self.repo.list(scope, workspace_id, page.limit(), page.offset()).await?;
        let ids: Vec<uuid::Uuid> = projects.iter().map(|p| p.id.as_uuid()).collect();
        let mut summaries = self.clones.latest_attempt_summaries_for_projects(scope, &ids).await?;
        Ok(projects
            .into_iter()
            .map(|project| {
                let clone = summaries.remove(&project.id.as_uuid()).map(|row| Self::clone_summary_of(&row));
                ProjectWithClone::new(project, clone)
            })
            .collect())
    }

    /// Get a single project by ID, with its latest clone-attempt summary attached.
    pub async fn get(&self, scope: &TenantScope, id: ProjectId) -> AppResult<ProjectWithClone> {
        let project = self.repo.find_by_id(scope, id).await?;
        let clone = self.latest_clone_summary(scope, id).await?;
        Ok(ProjectWithClone::new(project, clone))
    }

    /// Create a new project with validated fields, transactionally.
    ///
    /// Permission + workspace-ownership are validated, then the project row,
    /// its default group, and (when a repository URL is present) the first clone
    /// attempt + transactional-outbox row are written in ONE transaction
    /// (`ProjectRepository::create_with_clone`), so there is never a project
    /// without its clone job, nor a clone job without a committed project.
    /// `team_id` defaults to the org's oldest team when absent. The response
    /// carries the freshly-created clone summary (the queued attempt) so the UI
    /// shows clone status immediately.
    pub async fn create(&self, scope: &TenantScope, input: CreateProjectInput) -> AppResult<ProjectWithClone> {
        if let Some(team_id) = input.team_id {
            self.permissions.require_project_creator(scope, team_id).await?;
        } else {
            self.permissions.require_org_manager(scope).await?;
        }

        let name = ResourceName::parse(&input.name)?;
        let clone = match input.repository_url.as_deref() {
            Some(url) => Some(CloneRequest::parse(url)?),
            None => None,
        };
        // Resolve the parent team before the transaction so the repository takes
        // a concrete team id (the workspace-ownership + dir-allocation tx owns
        // only persistence). `require_project_creator`/`require_org_manager`
        // above already authorized the create.
        let team_id = match input.team_id {
            Some(team_id) => team_id.as_uuid(),
            None => self.repo.default_team_for_org(scope).await?,
        };

        let project = self
            .repo
            .create_with_clone(
                scope,
                ProjectCreateTx {
                    workspace_id: input.workspace_id,
                    team_id,
                    name: name.value().to_string(),
                    color: None,
                    description: None,
                    clone,
                },
            )
            .await?;
        let summary = self.latest_clone_summary(scope, project.id).await?;
        Ok(ProjectWithClone::new(project, summary))
    }

    /// Update a project, enforcing the §9 repository-URL one-shot-bind rule.
    ///
    /// The repository URL is bound at CREATE and is immutable thereafter, so an
    /// update request MUST NOT carry one. Any `repository_url` in the request —
    /// regardless of whether the project already has a clone, and regardless of
    /// whether the value differs from the current one — is REJECTED with an
    /// actionable error (`CloneApiPolicy::repository_url_immutable`). This makes
    /// the silent no-op impossible: there is no path where an update stores a repo
    /// URL without ever enqueuing the clone it implies. Metadata edits (name) are
    /// always allowed, never touch `repository_url`, and never enqueue a clone (the
    /// only enqueue path is create).
    pub async fn update(
        &self,
        scope: &TenantScope,
        id: ProjectId,
        input: UpdateProjectInput,
    ) -> AppResult<ProjectWithClone> {
        self.permissions.require_project_manager(scope, id).await?;

        // §9: the repository URL is set once, at create. Reject any attempt to set
        // it via update BEFORE doing any work — an update never writes the column.
        if input.repository_url.is_some() {
            return Err(CloneApiPolicy::repository_url_immutable());
        }

        let name = input.name.as_deref().map(ResourceName::parse).transpose()?.map(ResourceName::value);

        // The repository never accepts `repository_url` on update — it is a one-shot
        // create-time bind (§9), so the column is structurally untouchable here.
        let project = self.repo.update(scope, id, name).await?;
        let summary = self.latest_clone_summary(scope, id).await?;
        Ok(ProjectWithClone::new(project, summary))
    }

    /// Soft-delete a project.
    pub async fn delete(&self, scope: &TenantScope, id: ProjectId) -> AppResult<()> {
        self.permissions.require_project_manager(scope, id).await?;
        self.repo.delete(scope, id).await
    }

    /// Retry a FAILED clone: create a fresh attempt (`attempt+1`, `queued`) + the
    /// transactional-outbox row the publisher relays, returning the new attempt's
    /// summary. Owner/manager only (`require_project_manager`).
    ///
    /// Guards, in order:
    ///   * the project must exist (tenant-scoped `find_by_id`);
    ///   * the project must have a repository URL (`400` otherwise — nothing to
    ///     clone);
    ///   * a prior attempt must exist (`409` otherwise — nothing to retry);
    ///   * the LATEST attempt must be `failed` (`409` otherwise — an in-flight or
    ///     already-`ready` clone must not be re-queued, and a `cancelled` one is
    ///     not a retry candidate).
    ///
    /// The new attempt is scheduled through `ProjectCloneRepository::schedule_retry`,
    /// which atomically inserts the next attempt row + a deduped outbox row and
    /// mirrors `projects.clone_status='queued'` — reusing the SAME unique-key /
    /// dedup invariants the M5 worker's automatic retry relies on, so a retry that
    /// races the reconciler (or a double-click) cannot pile up two attempts. A
    /// dedup no-op surfaces as `409` (a retry is already in flight). The retry
    /// enqueues immediately (no backoff): a deliberate operator action is not a
    /// fast-fail storm, and the dedup guards bound abuse.
    pub async fn retry_clone(&self, scope: &TenantScope, id: ProjectId) -> AppResult<CloneSummary> {
        self.permissions.require_project_manager(scope, id).await?;
        // Tenant-scoped existence check (foreign-org / deleted -> NotFound).
        let project = self.repo.find_by_id(scope, id).await?;
        if project.repository_url.is_none() {
            return Err(CloneApiPolicy::no_repository_to_clone());
        }

        let Some(latest) = self.clones.latest_attempt_summary(scope, id).await? else {
            return Err(CloneApiPolicy::no_attempt_to_retry());
        };
        if latest.status.as_str() != CloneAttemptStatus::Failed.as_str() {
            return Err(CloneApiPolicy::retry_only_from_failed(&latest.status));
        }

        let scheduled = self
            .clones
            .schedule_retry(
                &latest,
                Some(scope),
                None, // operator-initiated retry: enqueue immediately, no backoff
            )
            .await?;
        // `schedule_retry` returns `None` when the next attempt already existed
        // (a racing retry/reconciler re-enqueue) — surface that as a conflict
        // rather than silently returning the stale failed summary.
        if scheduled.is_none() {
            return Err(CloneApiPolicy::retry_already_in_flight());
        }

        // Re-read the new latest attempt to return the queued summary.
        let new_latest =
            self.clones.latest_attempt_summary(scope, id).await?.ok_or_else(CloneApiPolicy::no_attempt_to_retry)?;
        Ok(Self::clone_summary_of(&new_latest))
    }

    /// The latest clone-attempt summary for a project, or `None` when it has no
    /// attempt yet. Shared by `get`/`create`/`update` to attach the projection.
    async fn latest_clone_summary(&self, scope: &TenantScope, id: ProjectId) -> AppResult<Option<CloneSummary>> {
        Ok(self.clones.latest_attempt_summary(scope, id).await?.map(|row| Self::clone_summary_of(&row)))
    }

    /// Project a single clone attempt into the API/UI summary. Re-exported for the
    /// legacy-navigation service so the active settings/sidebar surface attaches
    /// the SAME `CloneSummary` shape (M6/M7 contract).
    pub(crate) fn clone_summary_of(attempt: &ProjectCloneAttempt) -> CloneSummary {
        // Row -> projection mapping owned by the service (DDD-2): only the
        // secret-free, display-safe fields are copied; everything else on the
        // attempt row (credential id, worker/container/job ids, lease) is
        // deliberately dropped so the projection can never leak operational
        // secrets.
        CloneSummary {
            status: attempt.status.clone(),
            error_class: attempt.error_class.clone(),
            // #1323: fixed text by class; the stored column (git output, Docker
            // errors, historical rows) never reaches a client.
            error_message: crate::domain::project_clone::public_clone_error_message(
                &attempt.status,
                attempt.error_class.as_deref(),
            ),
            resolved_branch: attempt.resolved_branch.clone(),
            head_sha: attempt.head_sha.clone(),
            attempt: attempt.attempt,
            updated_at: attempt.updated_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ProjectService;
    use crate::domain::resource::{ProjectRepositoryUrl, ResourceListPage, ResourceName};

    /// Build a minimal `ProjectCloneAttempt` row for projection tests.
    fn attempt_row(status: &str) -> agentforge_db::entities::ProjectCloneAttempt {
        agentforge_db::entities::ProjectCloneAttempt {
            id: uuid::Uuid::now_v7(),
            organization_id: agentforge_core::OrgId::new(),
            workspace_id: agentforge_core::WorkspaceId::new(),
            project_id: agentforge_core::ProjectId::new(),
            attempt: 1,
            repository_url: "https://github.com/o/r".into(),
            provider: Some("github".into()),
            requested_by: Some(agentforge_core::UserId::new()),
            requested_at: Some(chrono::Utc::now()),
            credential_id: Some(uuid::Uuid::now_v7()),
            status: status.into(),
            resolved_branch: None,
            head_sha: None,
            container_id: Some("agentforge-clone-x".into()),
            worker_id: Some("worker-1".into()),
            job_id: Some(uuid::Uuid::now_v7()),
            lease_expires_at: None,
            error_class: None,
            error_message: None,
            bytes_cloned: None,
            duration_ms: None,
            materialized_at: None,
            started_at: None,
            finished_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn clone_summary_projects_ready_branch_and_sha() {
        let mut row = attempt_row("ready");
        row.attempt = 3;
        row.resolved_branch = Some("main".into());
        row.head_sha = Some("deadbeef".into());
        let summary = ProjectService::clone_summary_of(&row);
        assert_eq!(summary.status, "ready");
        assert_eq!(summary.attempt, 3);
        assert_eq!(summary.resolved_branch.as_deref(), Some("main"));
        assert_eq!(summary.head_sha.as_deref(), Some("deadbeef"));
        assert_eq!(summary.error_class, None);
        assert_eq!(summary.error_message, None);
    }

    #[test]
    fn clone_summary_serves_every_class_as_its_fixed_summary_whatever_is_stored() {
        use crate::domain::project_clone::{CLONE_INTERNAL_GENERIC_SUMMARY, CloneErrorClass};
        let host_path = "/srv/forge-host-1323/org-data/projects";
        let token = uuid::Uuid::new_v4().simple().to_string();
        let hostile = format!(
            "<unable to read container logs: permission denied on {host_path}> Authentication failed token={token}"
        );
        for class in ["auth", "not_found", "network", "timeout", "too_large", "internal"] {
            let mut row = attempt_row("failed");
            row.error_class = Some(class.into());
            row.error_message = Some(hostile.clone());
            let summary = ProjectService::clone_summary_of(&row);
            let shown = summary.error_message.expect("a failed attempt has a message");
            let expected = class.parse::<CloneErrorClass>().expect("known class").public_summary();
            assert_eq!(shown, expected, "each class is served as its fixed summary");
            assert!(!shown.contains(host_path), "no host path marker reaches the client");
            assert!(!shown.contains(&token), "no token marker reaches the client");
            assert_eq!(summary.error_class.as_deref(), Some(class), "the class the badge reads is unchanged");
        }

        // A failed row with a NULL stored message still gets its class summary.
        let mut null_message = attempt_row("failed");
        null_message.error_class = Some("timeout".into());
        null_message.error_message = None;
        assert_eq!(
            ProjectService::clone_summary_of(&null_message).error_message,
            Some(CloneErrorClass::Timeout.public_summary()),
            "the summary is chosen by status and class, not by the stored column"
        );

        // Missing or unknown class: the generic internal summary.
        for class in [None, Some("docker_driver".to_string())] {
            let mut row = attempt_row("failed");
            row.error_class = class;
            row.error_message = Some(hostile.clone());
            let summary = ProjectService::clone_summary_of(&row);
            assert_eq!(summary.error_message, Some(CLONE_INTERNAL_GENERIC_SUMMARY));
        }

        // Cancelled attempts get the cancelled summary.
        let mut cancelled = attempt_row("cancelled");
        cancelled.error_class = Some("internal".into());
        cancelled.error_message = Some(hostile);
        let summary = ProjectService::clone_summary_of(&cancelled);
        assert_eq!(
            summary.error_message,
            Some(crate::domain::project_clone::CLONE_CANCELLED_SUMMARY),
            "cancelled attempts get the cancelled summary"
        );
    }

    #[test]
    fn clone_summary_serializes_camel_case_and_omits_secrets() {
        let row = attempt_row("ready");
        let value = serde_json::to_value(ProjectService::clone_summary_of(&row)).expect("serialize summary");
        // camelCase keys the M7 frontend consumes.
        assert!(value.get("errorClass").is_some());
        assert!(value.get("errorMessage").is_some());
        assert!(value.get("resolvedBranch").is_some());
        assert!(value.get("headSha").is_some());
        assert!(value.get("updatedAt").is_some());
        // NO secret-bearing field ever serializes, even though the row carries them.
        for forbidden in ["credentialId", "credential_id", "workerId", "containerId", "jobId", "leaseExpiresAt"] {
            assert!(value.get(forbidden).is_none(), "summary must not expose {forbidden}");
        }
    }

    #[test]
    fn valid_names() {
        assert!(ResourceName::parse("A").is_ok());
        assert!(ResourceName::parse("My Project").is_ok());
        assert!(ResourceName::parse(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn invalid_names() {
        assert!(ResourceName::parse("").is_err());
        assert!(ResourceName::parse(&"a".repeat(256)).is_err());
    }

    #[test]
    fn valid_urls() {
        // v1 clone is HTTPS-only (token auth); non-https schemes are rejected.
        assert!(ProjectRepositoryUrl::parse("https://github.com/org/repo").is_ok());
        assert!(ProjectRepositoryUrl::parse("https://gitlab.com/org/repo.git").is_ok());
    }

    #[test]
    fn invalid_urls() {
        assert!(ProjectRepositoryUrl::parse("").is_err());
        assert!(ProjectRepositoryUrl::parse("http://gitlab.com/org/repo").is_err());
        assert!(ProjectRepositoryUrl::parse("git@github.com:org/repo.git").is_err());
        assert!(ProjectRepositoryUrl::parse("ftp://example.com/repo").is_err());
        assert!(ProjectRepositoryUrl::parse("not-a-url").is_err());
        assert!(ProjectRepositoryUrl::parse("https://").is_err());
        assert!(ProjectRepositoryUrl::parse(&format!("https://{}", "a".repeat(2048))).is_err());
    }

    #[test]
    fn limit_clamping() {
        assert_eq!(ResourceListPage::new(0, 0).limit(), 1);
        assert_eq!(ResourceListPage::new(200, 0).limit(), 100);
    }

    #[test]
    fn offset_floor() {
        assert_eq!(ResourceListPage::new(10, -10).offset(), 0);
        assert_eq!(ResourceListPage::new(10, 50).offset(), 50);
    }
}
