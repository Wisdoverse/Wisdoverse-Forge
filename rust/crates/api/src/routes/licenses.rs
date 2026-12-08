//! License endpoints (nested under `/api/v1`).
//!
//! - `GET  /licenses`          — list org licenses
//! - `POST /licenses/validate` — validate a license key of the caller's org
//! - `POST /licenses/activate` — activate license
//! - `GET  /licenses/{id}`     — get license details

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use uuid::Uuid;

use agentforge_auth::AuthUser;
use agentforge_core::AppResult;

use crate::health::AppState;
use crate::services::license::{LicenseService, license_data_response, malformed_license_request};

/// Request body for validating/activating a license.
#[derive(Deserialize)]
pub struct LicenseKeyRequest {
    pub license_key: String,
}

/// Build a LicenseService from shared state.
fn make_service(state: &AppState) -> LicenseService {
    state.license_service()
}

/// Unwrap the request body, replacing the framework's rejection (whose text can
/// quote a key sent as a bare JSON string) with a fixed error.
fn license_key_body(body: Result<Json<LicenseKeyRequest>, JsonRejection>) -> AppResult<LicenseKeyRequest> {
    body.map(|Json(req)| req).map_err(|_| malformed_license_request())
}

/// `GET /licenses` — list licenses.
async fn list_licenses(State(state): State<AppState>, auth: AuthUser) -> AppResult<Json<serde_json::Value>> {
    let service = make_service(&state);
    let licenses = service.list(&auth.scope).await?;
    Ok(Json(license_data_response(licenses)))
}

/// `POST /licenses/validate` — validate a license key.
async fn validate_license(
    State(state): State<AppState>,
    auth: AuthUser,
    body: Result<Json<LicenseKeyRequest>, JsonRejection>,
) -> AppResult<Json<serde_json::Value>> {
    let req = license_key_body(body)?;
    let service = make_service(&state);
    let result = service.validate(&auth.scope, &req.license_key).await?;
    Ok(Json(license_data_response(result)))
}

/// `POST /licenses/activate` — activate a license.
async fn activate_license(
    State(state): State<AppState>,
    auth: AuthUser,
    body: Result<Json<LicenseKeyRequest>, JsonRejection>,
) -> AppResult<Json<serde_json::Value>> {
    let req = license_key_body(body)?;
    let service = make_service(&state);
    let license = service.activate(&auth.scope, &req.license_key).await?;
    tracing::info!(org_id = %auth.scope.org_id(), license_id = %license.id, "License activated");
    Ok(Json(license_data_response(license)))
}

/// `GET /licenses/{id}` — get license details.
async fn get_license(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let service = make_service(&state);
    let license = service.get(&auth.scope, id).await?;
    Ok(Json(license_data_response(license)))
}

/// Build license routes sub-router.
pub fn license_routes() -> Router<AppState> {
    Router::new()
        .route("/licenses", get(list_licenses))
        .route("/licenses/validate", post(validate_license))
        .route("/licenses/activate", post(activate_license))
        .route("/licenses/{id}", get(get_license))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn license_key_request_deserialization() {
        let req: LicenseKeyRequest = serde_json::from_str(r#"{"license_key": "LIC-ABC-123"}"#).unwrap();
        assert_eq!(req.license_key, "LIC-ABC-123");
    }

    /// A key posted as a bare JSON string makes the framework's rejection quote
    /// it; the response must carry only the fixed error.
    #[tokio::test]
    async fn malformed_body_response_never_echoes_the_body() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use tower::ServiceExt;

        async fn handler(body: Result<Json<LicenseKeyRequest>, JsonRejection>) -> AppResult<&'static str> {
            license_key_body(body)?;
            Ok("ok")
        }

        let marker = "LIC-MARKER-7f3a9c";
        for body in [format!("\"{marker}\""), format!("{{\"license_key\": 1, \"x\": \"{marker}\"")] {
            let app = Router::new().route("/licenses/validate", post(handler));
            let req = Request::builder()
                .method("POST")
                .uri("/licenses/validate")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            let response = app.oneshot(req).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await.unwrap();
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!String::from_utf8_lossy(&bytes).contains(marker), "the response must not echo the request body");
        }
    }

    #[test]
    fn license_key_request_empty_key() {
        let req: LicenseKeyRequest = serde_json::from_str(r#"{"license_key": ""}"#).unwrap();
        assert!(req.license_key.is_empty());
    }
}
