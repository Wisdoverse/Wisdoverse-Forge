//! `GET /metrics` — Prometheus scrape endpoint (platform-admin-gated).
//!
//! The top-level scrape endpoint exposes cross-tenant counts, queue depths,
//! and per-route latencies to platform admins.
//!
//! #889/F005: the gate keys off the LIVE `users.is_admin` column via
//! [`AdminService::require_platform_admin`] rather than the JWT `role` claim —
//! a forged or stale elevated claim must not disclose platform-wide metrics,
//! and a demoted admin loses access immediately rather than for the token's
//! remaining lifetime.

use axum::Router;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;

use agentforge_auth::AuthUser;
use agentforge_core::AppResult;

use crate::health::AppState;

/// Render the Prometheus text-format exposition for the shared recorder.
/// Returns `403 Forbidden` for non-platform-admin callers via the live
/// DB-backed [`AdminService::require_platform_admin`] gate.
async fn scrape(State(state): State<AppState>, auth: AuthUser) -> AppResult<impl IntoResponse> {
    state.admin_service().require_platform_admin(auth.scope.user_id().as_uuid()).await?;
    metrics::gauge!("agentforge_db_pool_connections").set(f64::from(state.pool.size()));
    metrics::gauge!("agentforge_db_pool_connections_idle").set(state.pool.num_idle() as f64);
    metrics::gauge!("agentforge_db_pool_connections_max").set(f64::from(state.pool.options().get_max_connections()));
    let body = state.prometheus_handle.render();
    Ok(([("content-type", "text/plain; version=0.0.4")], body))
}

/// Describe the API pool gauges after installing the recorder.
pub fn register_metrics() {
    metrics::describe_gauge!("agentforge_db_pool_connections", "Open PostgreSQL connections in the API pool.");
    metrics::describe_gauge!("agentforge_db_pool_connections_idle", "Idle PostgreSQL connections in the API pool.");
    metrics::describe_gauge!(
        "agentforge_db_pool_connections_max",
        "Configured PostgreSQL connection limit for the API pool."
    );
}

/// Top-level `/metrics` router, bound to `AppState` so the scrape handler can
/// reach the DB-backed platform-admin gate and the shared Prometheus recorder.
pub fn metrics_routes() -> Router<AppState> {
    Router::new().route("/metrics", get(scrape))
}
