//! Team invite repository — pending invites for people without an account yet.

use agentforge_core::{AppResult, TenantScope};
use agentforge_db::entities::TeamInvite;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::resource::{ResourceRepositoryPolicy, TeamInvitePolicy};

/// Database access layer for `team_invites`.
pub struct TeamInviteRepository {
    pool: PgPool,
}

impl TeamInviteRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a pending invite (idempotent per team + email: re-inviting a
    /// pending person refreshes the token and expiry).
    pub async fn upsert_pending(
        &self,
        scope: &TenantScope,
        team_id: Uuid,
        email: &str,
        role: &str,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> AppResult<TeamInvite> {
        sqlx::query_as::<_, TeamInvite>(
            r#"INSERT INTO team_invites (organization_id, team_id, email, role, token_hash, created_by, expires_at, accepted_at)
               SELECT $1, t.id, $3, $4, $5, $6, $7, NULL
                 FROM teams t
                WHERE t.id = $2 AND t.organization_id = $1 AND t.deleted_at IS NULL
               ON CONFLICT (team_id, email)
               DO UPDATE SET role = EXCLUDED.role, token_hash = EXCLUDED.token_hash,
                             created_by = EXCLUDED.created_by, expires_at = EXCLUDED.expires_at,
                             accepted_at = NULL
               WHERE team_invites.organization_id = EXCLUDED.organization_id
               RETURNING *"#,
        )
        .bind(scope.org_id().as_uuid())
        .bind(team_id)
        .bind(email)
        .bind(role)
        .bind(token_hash)
        .bind(scope.user_id().as_uuid())
        .bind(expires_at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| ResourceRepositoryPolicy::team_not_found(team_id.into()))
    }

    /// Find a still-pending invite by token hash (expired or accepted = None).
    pub async fn find_active_by_token_hash(&self, token_hash: &str) -> AppResult<Option<TeamInvite>> {
        sqlx::query_as::<_, TeamInvite>(
            "SELECT * FROM team_invites WHERE token_hash = $1 AND accepted_at IS NULL AND expires_at > NOW()",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(agentforge_core::AppError::from)
    }

    /// Claim a validated invite and grant both memberships in one transaction.
    pub async fn claim_and_grant(&self, invite: &TeamInvite, user_id: Uuid) -> AppResult<()> {
        let mut tx = self.pool.begin().await?;
        let role = sqlx::query_scalar::<_, String>(
            r#"UPDATE team_invites SET accepted_at = NOW()
               WHERE id = $1 AND organization_id = $2 AND team_id = $3
                 AND token_hash = $4 AND email = $5
                 AND accepted_at IS NULL AND expires_at > NOW()
               RETURNING role"#,
        )
        .bind(invite.id)
        .bind(invite.organization_id.as_uuid())
        .bind(invite.team_id)
        .bind(&invite.token_hash)
        .bind(&invite.email)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(TeamInvitePolicy::invalid_or_expired)?;

        sqlx::query(
            "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member') ON CONFLICT DO NOTHING",
        )
        .bind(invite.organization_id.as_uuid())
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

        let grant = sqlx::query(
            r#"INSERT INTO team_members (team_id, user_id, role)
               SELECT t.id, $2, $3 FROM teams t
               WHERE t.id = $1 AND t.organization_id = $4 AND t.deleted_at IS NULL
               FOR SHARE OF t
               ON CONFLICT (team_id, user_id) DO UPDATE SET role = EXCLUDED.role"#,
        )
        .bind(invite.team_id)
        .bind(user_id)
        .bind(role)
        .bind(invite.organization_id.as_uuid())
        .execute(&mut *tx)
        .await?;
        if grant.rows_affected() != 1 {
            return Err(TeamInvitePolicy::invalid_or_expired().into());
        }

        tx.commit().await?;
        Ok(())
    }
}
