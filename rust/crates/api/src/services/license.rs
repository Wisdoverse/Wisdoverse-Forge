//! License service — validation and activation.

use agentforge_core::{AppResult, TenantScope};
use agentforge_db::entities::License;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::license::{LicenseKey, LicenseValidation, LicenseValidityPolicy};
pub(crate) use crate::domain::license::{license_data_response, malformed_license_request};
use crate::repositories::license::LicenseRepository;

/// Business logic layer for license operations.
pub struct LicenseService {
    repo: LicenseRepository,
}

impl LicenseService {
    pub fn new(repo: LicenseRepository) -> Self {
        Self { repo }
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self::new(LicenseRepository::new(pool))
    }

    /// List licenses for the org.
    pub async fn list(&self, scope: &TenantScope) -> AppResult<Vec<License>> {
        self.repo.list(scope).await
    }

    /// Get a license by ID.
    pub async fn get(&self, scope: &TenantScope, id: Uuid) -> AppResult<License> {
        self.repo.get_by_id(scope, id).await
    }

    /// Validate a license key of the caller's organization; another
    /// organization's key is reported exactly like an unknown key.
    pub(crate) async fn validate(&self, scope: &TenantScope, license_key: &str) -> AppResult<LicenseValidation> {
        let license_key = LicenseKey::parse(license_key)?;
        match self.repo.find_by_key(scope, license_key.value()).await? {
            Some(license) => {
                let valid = LicenseValidityPolicy::is_valid(license.is_active, license.valid_until, chrono::Utc::now());
                Ok(LicenseValidation::known(
                    valid,
                    license.plan_name,
                    license.max_agents,
                    license.max_users,
                    license.is_active,
                    license.valid_until,
                ))
            }
            None => Ok(LicenseValidation::unknown_key()),
        }
    }

    /// Activate a license for the org.
    pub async fn activate(&self, scope: &TenantScope, license_key: &str) -> AppResult<License> {
        let license_key = LicenseKey::parse(license_key)?;
        self.repo.activate(scope, license_key.value()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentforge_core::{LicenseId, OrgId};
    use chrono::Utc;

    fn license_row(license_key: &str) -> License {
        License {
            id: LicenseId::new(),
            organization_id: OrgId::new(),
            license_key: license_key.to_string(),
            plan_name: "team".to_string(),
            max_agents: 10,
            max_users: 5,
            valid_from: Utc::now(),
            valid_until: None,
            is_active: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    // The list, detail and activate routes all answer through `license_data_response`.
    #[test]
    fn license_responses_never_carry_the_license_key() {
        let license_key = format!("LIC-TEST-{}", Uuid::new_v4());

        let list = license_data_response(vec![license_row(&license_key)]);
        assert!(list["data"][0].get("license_key").is_none(), "list response has a license_key member");
        assert_eq!(list["data"][0]["plan_name"], "team");

        let single = license_data_response(license_row(&license_key));
        assert!(single["data"].get("license_key").is_none(), "single response has a license_key member");
        assert_eq!(single["data"]["plan_name"], "team");

        for response in [list, single] {
            assert!(!response.to_string().contains(&license_key), "response contains the license key");
        }
    }
}
