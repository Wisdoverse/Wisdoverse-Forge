//! SSO (OpenID Connect) domain rules: provider identity, state/one-time-code
//! policy, and the plain-language errors surfaced on the login page.
//!
//! The OIDC network calls (discovery, token exchange, userinfo) live in the
//! service; this module stays pure so the policy is unit-testable without a
//! provider.

use agentforge_core::{AppError, AppResult, ErrorKind, UserId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Public description of one configured sign-in provider (login-page button).
#[derive(Debug, Clone, Serialize)]
pub struct SsoProvider {
    pub name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
}

/// Short-lived identity snapshot stored behind an opaque exchange code.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SsoExchangeRecord {
    pub(crate) user_id: Uuid,
    pub(crate) organization_id: Uuid,
    pub(crate) issued_at: i64,
}

impl SsoExchangeRecord {
    pub(crate) fn new(user_id: UserId, organization_id: Uuid, issued_at: i64) -> Self {
        Self { user_id: user_id.as_uuid(), organization_id, issued_at }
    }

    pub(crate) fn to_storage(&self) -> AppResult<String> {
        serde_json::to_string(self).map_err(|err| {
            SsoPolicy::sso_unavailable(&format!("could not encode the sign-in transaction: {err}")).into()
        })
    }

    pub(crate) fn from_storage(value: &str) -> Option<Self> {
        serde_json::from_str(value).ok()
    }
}

/// Policy errors for the SSO flow. All messages are written for the person at
/// the login page (or the operator reading server logs), not for a stack trace.
pub struct SsoPolicy;

/// The closed set of `auth_error` codes an SSO callback failure puts in the
/// login redirect (#1323). No failure redirect carries prose, provider text or
/// error detail; the login page maps each code to fixed copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoFailureCode {
    /// The user cancelled at the provider (`error=access_denied`).
    AccessDenied,
    /// The callback was missing its code or state, or the sign-in link expired.
    InvalidRequest,
    /// The provider signed the user in, but this account cannot use Forge here.
    AccountNotAllowed,
    /// Anything else: provider errors, token exchange or service failures.
    Failed,
}

impl SsoFailureCode {
    #[cfg(test)]
    pub const ALL: [Self; 4] = [Self::AccessDenied, Self::InvalidRequest, Self::AccountNotAllowed, Self::Failed];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AccessDenied => "access_denied",
            Self::InvalidRequest => "sso_invalid_request",
            Self::AccountNotAllowed => "sso_account_not_allowed",
            Self::Failed => "sso_failed",
        }
    }
}

impl SsoPolicy {
    pub fn not_configured() -> ErrorKind {
        ErrorKind::Validation("Single sign-on is not configured for this instance".into())
    }

    /// `detail` is provider or HTTP client text: logged redacted, not kept in
    /// the error, whose internal text is logged as-is (#1323).
    pub fn discovery_failed(detail: impl Into<String>) -> ErrorKind {
        crate::domain::dependency_error::log_dependency_failure("oidc_provider", "discovery", detail.into());
        ErrorKind::Internal(anyhow::anyhow!("Could not reach the single sign-on provider settings"))
    }

    pub fn invalid_state() -> ErrorKind {
        ErrorKind::Validation("This sign-in link has expired. Start sign-in again from the login page.".into())
    }

    /// `detail` is provider or HTTP client text: logged, not shown (#1323).
    pub fn authorization_failed(detail: impl Into<String>) -> ErrorKind {
        crate::domain::dependency_error::log_dependency_failure("oidc_provider", "sign in", detail.into());
        ErrorKind::Validation(
            "The single sign-on provider did not sign you in. Start sign-in again; if it keeps failing, ask your administrator to check the sign-in provider settings."
                .into(),
        )
    }

    pub fn missing_email() -> ErrorKind {
        ErrorKind::Validation(
            "Your sign-in provider did not return an email address, so Forge cannot create your account here.".into(),
        )
    }

    pub fn unverified_email() -> ErrorKind {
        ErrorKind::Validation(
            "Your sign-in provider did not verify this email address. Ask your administrator to verify it before signing in."
                .into(),
        )
    }

    pub fn access_not_assigned() -> ErrorKind {
        ErrorKind::Validation(
            "Your sign-in account is not assigned to this Forge instance. Ask your administrator for access.".into(),
        )
    }

    pub fn invalid_exchange_code() -> ErrorKind {
        ErrorKind::Validation("This sign-in link has expired. Start sign-in again from the login page.".into())
    }

    pub fn sso_unavailable(reason: &str) -> ErrorKind {
        ErrorKind::Internal(anyhow::anyhow!("Single sign-on is not available right now: {reason}"))
    }

    pub fn into_app_error(kind: ErrorKind) -> AppError {
        kind.into()
    }

    pub fn deprovision_not_configured() -> ErrorKind {
        ErrorKind::NotFound("Instant-off deprovisioning is not configured on this server.".to_string())
    }

    pub fn ct_equal(a: &[u8], b: &[u8]) -> bool {
        let mut diff = a.len() ^ b.len();
        for i in 0..a.len().max(b.len()) {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            diff |= (x ^ y) as usize;
        }
        diff == 0
    }

    /// The code for a provider callback `error` parameter: `access_denied`
    /// stays; every other value is logged redacted and becomes `sso_failed`.
    pub fn callback_error_code(error: &str) -> SsoFailureCode {
        if error == "access_denied" {
            return SsoFailureCode::AccessDenied;
        }
        crate::domain::dependency_error::log_dependency_failure("oidc_provider", "authorization callback", error);
        SsoFailureCode::Failed
    }

    /// The code for a callback that lacks its `code` or `state` parameter.
    pub fn missing_callback_parameter() -> SsoFailureCode {
        SsoFailureCode::InvalidRequest
    }

    /// The code for a failed callback (token exchange, account checks,
    /// service failures). Known account outcomes keep their own code; the
    /// error itself is logged redacted and never reaches the redirect.
    pub fn failure_code(err: &AppError) -> SsoFailureCode {
        use crate::domain::dependency_error::{REDACT_INPUT_MAX, bounded_display};
        // Capped copy: the known outcomes below are short, so equality is unaffected.
        let text = bounded_display(&err.kind, REDACT_INPUT_MAX);
        let is = |kind: ErrorKind| kind.to_string() == text;
        if is(Self::invalid_state()) || is(Self::invalid_exchange_code()) {
            SsoFailureCode::InvalidRequest
        } else if is(Self::missing_email()) || is(Self::unverified_email()) || is(Self::access_not_assigned()) {
            SsoFailureCode::AccountNotAllowed
        } else {
            crate::domain::dependency_error::log_dependency_failure("oidc_provider", "sign-in callback", &text);
            SsoFailureCode::Failed
        }
    }

    /// Classify a guard failure without exposing ErrorKind variants.
    pub fn deprovision_guard_state(err: &AppError) -> DeprovisionGuardState {
        if matches!(&err.kind, ErrorKind::NotFound(_)) {
            DeprovisionGuardState::Unconfigured
        } else {
            DeprovisionGuardState::Unauthorized
        }
    }

    /// Response body for POST /auth/deprovision.
    pub fn deprovision_response(user_found: bool, removed_memberships: usize) -> serde_json::Value {
        serde_json::json!({ "ok": true, "userFound": user_found, "removedMemberships": removed_memberships })
    }

    /// Response body for POST /auth/sso/provision.
    pub fn provision_response(user_id: uuid::Uuid) -> serde_json::Value {
        serde_json::json!({ "ok": true, "userId": user_id })
    }
}

/// SSO state cookie name shared by authorize/callback handlers.
pub(crate) const SSO_STATE_COOKIE_NAME: &str = "af_sso_state";

/// Classification of a deprovision-webhook guard failure (route-proof:
/// handlers build HTTP status from this instead of matching ErrorKind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeprovisionGuardState {
    /// `AUTH_SSO__DEPROVISION_TOKEN` is not set — the endpoints are off.
    Unconfigured,
    /// The shared-secret header did not match.
    Unauthorized,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_messages_stay_plain_language() {
        assert!(SsoPolicy::invalid_state().to_string().contains("login page"));
        assert!(SsoPolicy::missing_email().to_string().contains("email address"));
        let discovery = SsoPolicy::discovery_failed("connection refused").to_string();
        assert!(discovery.contains("single sign-on provider settings"), "got: {discovery}");
    }

    #[test]
    fn every_callback_failure_maps_to_a_closed_set_of_codes() {
        use crate::domain::dependency_error::test_support::dependency_error_with_secret;
        let (provider_error, host, secret) = dependency_error_with_secret();
        let allowed: Vec<&str> = SsoFailureCode::ALL.iter().map(|code| code.as_str()).collect();
        let url_safe = |code: &str| code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');

        assert_eq!(SsoPolicy::callback_error_code("access_denied"), SsoFailureCode::AccessDenied);
        for raw in ["server_error", "temporarily_unavailable", "invalid_scope", provider_error.as_str()] {
            assert_eq!(SsoPolicy::callback_error_code(raw), SsoFailureCode::Failed, "non-cancel provider errors");
        }
        assert_eq!(SsoPolicy::missing_callback_parameter(), SsoFailureCode::InvalidRequest);

        let cases: [(&str, AppError, SsoFailureCode); 7] = [
            ("expired state", SsoPolicy::invalid_state().into(), SsoFailureCode::InvalidRequest),
            ("expired exchange", SsoPolicy::invalid_exchange_code().into(), SsoFailureCode::InvalidRequest),
            ("missing email", SsoPolicy::missing_email().into(), SsoFailureCode::AccountNotAllowed),
            ("unverified email", SsoPolicy::unverified_email().into(), SsoFailureCode::AccountNotAllowed),
            ("not assigned", SsoPolicy::access_not_assigned().into(), SsoFailureCode::AccountNotAllowed),
            (
                "provider failure",
                SsoPolicy::authorization_failed(provider_error.clone()).into(),
                SsoFailureCode::Failed,
            ),
            ("service failure", SsoPolicy::sso_unavailable(&provider_error).into(), SsoFailureCode::Failed),
        ];
        for (label, err, expected) in cases {
            let code = SsoPolicy::failure_code(&err);
            assert_eq!(code, expected, "{label}: maps to its code");
            let code = code.as_str();
            assert!(allowed.contains(&code) && url_safe(code), "{label}: code is from the closed set");
            assert!(!code.contains(host) && !code.contains(&secret), "{label}: no provider text (markers)");
        }
    }

    #[test]
    fn ct_equal_matches_without_early_exit() {
        assert!(SsoPolicy::ct_equal(b"token-123", b"token-123"));
        assert!(!SsoPolicy::ct_equal(b"token-123", b"token-124"));
        assert!(!SsoPolicy::ct_equal(b"ab", b"abc"));
        assert!(!SsoPolicy::ct_equal(b"", b"x"));
    }

    #[test]
    fn provider_serializes_for_the_login_page() {
        let provider = SsoProvider { name: "oidc".into(), display_name: "Single sign-on".into() };
        let value = serde_json::to_value(provider).expect("provider serializes");
        assert_eq!(value["name"], "oidc");
        assert_eq!(value["displayName"], "Single sign-on");
    }

    #[test]
    fn exchange_record_storage_round_trips_and_rejects_garbage() {
        let user_id = UserId::from(Uuid::new_v4());
        let organization_id = Uuid::new_v4();
        let encoded =
            SsoExchangeRecord::new(user_id, organization_id, 42).to_storage().expect("encode exchange record");
        let decoded = SsoExchangeRecord::from_storage(&encoded).expect("decode exchange record");

        assert_eq!(decoded.user_id, user_id.as_uuid());
        assert_eq!(decoded.organization_id, organization_id);
        assert_eq!(decoded.issued_at, 42);
        assert!(SsoExchangeRecord::from_storage("not-json").is_none());
    }
}
