//! Container pool status endpoints (nested under `/api/v1`).
//!
//! - `GET /api/v1/pools/status` — get pool status

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use agentforge_auth::AuthUser;
use agentforge_core::AppResult;

use crate::health::AppState;
use crate::services::pool::pool_status_response;

/// `GET /api/v1/pools/status` — get container pool status.
///
/// Reports Docker availability and the disabled warm pool.
async fn pool_status(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<serde_json::Value>> {
    let service = state.pool_service();
    Ok(Json(pool_status_response(service.status())))
}

/// Build pool routes sub-router.
pub fn pool_routes() -> Router<AppState> {
    Router::new().route("/pools/status", get(pool_status))
}

#[cfg(test)]
mod tests {
    use crate::domain::agent::PoolStatusProjection;
    use crate::services::pool::pool_status_response;

    #[test]
    fn pool_status_response_format() {
        let response = pool_status_response(PoolStatusProjection::new(true));
        assert_eq!(response["ok"], true);
        assert_eq!(response["data"]["docker_available"], true);
        // Pool status reports that the on-demand runtime has no warm pool.
        assert_eq!(response["data"]["warm_pool_enabled"], false);
    }
}
