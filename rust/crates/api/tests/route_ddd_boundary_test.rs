use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[path = "support/retention_write_inventory.rs"]
mod retention_write_inventory;

// ── DDD-4: the structural guards match a CLASS of boundary leak, not an
// enumerated allowlist of known type names. These unit checks pin that
// contract so the enumerated string-lists can be collapsed into regex class
// matchers without losing coverage. ──────────────────────────────────────────

#[test]
fn repository_and_service_constructors_match_the_whole_class() {
    // A brand-new repository/service that was never added to any enumerated
    // list must still be caught — the guard matches the class, not known names.
    assert!(contains_repository_constructor("    let r = WidgetCatalogRepository::new(pool);"));
    assert!(contains_route_service_constructor("    let s = WidgetCatalogService::new(pool);"));
    // Previously-enumerated names stay caught.
    assert!(contains_repository_constructor("    AgentRepository::new(pool)"));
    assert!(contains_route_service_constructor("    OrchestrationService::new(pool)"));
    // Word-boundary precision: `::new_*` helpers are not constructors.
    assert!(!contains_repository_constructor("    FooRepository::new_connection(x)"));
}

#[test]
fn error_policy_ignores_unrelated_errorkind_enums() {
    // `RefreshErrorKind` (a different crate's enum) and `std::io::ErrorKind`
    // (std) are not the domain error contract — anchoring stops the substring
    // false-match without a hand-maintained exclusion list.
    assert!(!contains_route_error_policy("    let e = RefreshErrorKind::Expired;"));
    assert!(!contains_route_error_policy("    map_err(|_| std::io::ErrorKind::NotFound)"));
    // The real domain error contract is still caught, bare or namespaced, plus
    // the `use` import form.
    assert!(contains_route_error_policy("    return Err(ErrorKind::NotFound(x).into());"));
    assert!(contains_route_error_policy("    Err(agentforge_core::ErrorKind::Validation(m))"));
    assert!(contains_route_error_policy("use agentforge_core::ErrorKind;"));
}

#[test]
fn error_policy_catches_fully_qualified_type_references() {
    // The domain error type referenced WITHOUT constructing a variant — a
    // helper signature, return type, or type alias — is still error-contract
    // coupling and must stay caught (the fully-qualified path has no trailing
    // `::Variant` for the usage regex to anchor on).
    assert!(contains_route_error_policy("    fn map(e: agentforge_core::ErrorKind) -> AppError {"));
    assert!(contains_service_error_policy("    type DomainError = agentforge_core::ErrorKind;"));
    assert!(contains_repository_error_policy("    fn classify() -> agentforge_core::ErrorKind {"));
    // ...but the std type at a fully-qualified path is still not the contract.
    assert!(!contains_service_error_policy("    fn io() -> std::io::ErrorKind {"));
}

#[test]
fn error_policy_still_catches_domain_errorkind_mixed_with_std_io() {
    // A line that maps an I/O error INTO the domain error mentions both
    // `std::io::ErrorKind` and the domain `ErrorKind` — the unrelated std type
    // must not veto the whole line and hide the domain error contract.
    assert!(contains_service_error_policy(
        "    .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { ErrorKind::NotFound(p) } else { x })"
    ));
    assert!(contains_route_error_policy(
        "    let k = if raw == std::io::ErrorKind::Other { agentforge_core::ErrorKind::Internal } else { y };"
    ));
}

#[test]
fn route_handlers_do_not_reintroduce_ddd_boundary_leaks() {
    let routes_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes");
    let mut violations = Vec::new();

    for route in route_files(&routes_dir) {
        let source = fs::read_to_string(&route).expect("read route source");

        for (line_no, line) in production_lines(&source) {
            let trimmed = line.trim();
            if is_allowed_empty_json_default(trimmed) {
                continue;
            }

            if contains_json_macro(trimmed) {
                violations.push(format!(
                    "{}:{} uses json! in production route code; move response construction to domain/service",
                    route.display(),
                    line_no + 1
                ));
            }

            if contains_raw_sql(trimmed) {
                violations.push(format!(
                    "{}:{} uses raw SQL in production route code; move query orchestration to repository/service",
                    route.display(),
                    line_no + 1
                ));
            }

            if contains_repository_namespace_import(trimmed) {
                violations.push(format!(
                    "{}:{} imports repositories in production route code; route handlers should depend on service factories",
                    route.display(),
                    line_no + 1
                ));
            }

            if contains_repository_constructor(trimmed) {
                violations.push(format!(
                    "{}:{} constructs repositories in production route code; move repository wiring to service",
                    route.display(),
                    line_no + 1
                ));
            }

            if contains_runtime_state_wiring(trimmed) {
                violations.push(format!(
                    "{}:{} wires runtime AppState dependencies in production route code; move service construction to AppState factories",
                    route.display(),
                    line_no + 1
                ));
            }

            if contains_route_service_constructor(trimmed) {
                violations.push(format!(
                    "{}:{} constructs runtime-aware services in production route code; use AppState service factories",
                    route.display(),
                    line_no + 1
                ));
            }

            if let Some(name) = route_local_projection_name(trimmed) {
                violations.push(format!(
                    "{}:{} defines route-local projection `{name}`; move response/projection types to domain",
                    route.display(),
                    line_no + 1
                ));
            }

            // DDD-4: the former enumerated identity/agent-repository,
            // runtime-service-factory, and runtime-policy-config string-lists
            // were entirely subsumed by the generic matchers above
            // (`contains_repository_constructor`, `contains_route_service_constructor`,
            // and `state.config` / `from_runtime(` in the runtime-wiring sets),
            // so they are gone — a new repository/service name no longer needs
            // to be added to a list to be caught.

            if contains_route_error_policy(trimmed) {
                violations.push(format!(
                    "{}:{} owns ErrorKind policy in production route code; move error contracts to domain/service helpers",
                    route.display(),
                    line_no + 1
                ));
            }
        }
    }

    assert!(violations.is_empty(), "route DDD boundary violations:\n{}", violations.join("\n"));
}

#[test]
fn services_do_not_reintroduce_persistence_or_payload_boundary_leaks() {
    let services_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/services");
    let mut violations = Vec::new();

    for service in rust_files_recursive(&services_dir) {
        let source = fs::read_to_string(&service).expect("read service source");
        for (line_no, line) in production_lines(&source) {
            if contains_raw_sql(line.trim()) {
                violations.push(format!(
                    "{}:{} uses raw SQL in production service code; move tenant-scoped queries to repositories",
                    service.display(),
                    line_no + 1
                ));
            }

            if contains_json_macro(line.trim()) {
                violations.push(format!(
                    "{}:{} uses json! in production service code; move protocol/payload construction to domain",
                    service.display(),
                    line_no + 1
                ));
            }

            if contains_service_serde_adapter(line.trim()) {
                violations.push(format!(
                    "{}:{} uses serde_json conversion in production service code; move protocol/object adapters to domain",
                    service.display(),
                    line_no + 1
                ));
            }

            if contains_ad_hoc_service_wiring(line.trim()) {
                violations.push(format!(
                    "{}:{} constructs repositories or services from self-held infrastructure in production service methods; move wiring to constructors/factories",
                    service.display(),
                    line_no + 1
                ));
            }

            if contains_service_error_policy(line.trim()) {
                violations.push(format!(
                    "{}:{} owns ErrorKind policy in production service code; move user-visible error contracts to domain helpers",
                    service.display(),
                    line_no + 1
                ));
            }
        }
    }

    assert!(violations.is_empty(), "service DDD boundary violations:\n{}", violations.join("\n"));
}

#[test]
fn repositories_do_not_reintroduce_domain_policy_helpers() {
    let repositories_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/repositories");
    let mut violations = Vec::new();

    for repository in rust_files_recursive(&repositories_dir) {
        let source = fs::read_to_string(&repository).expect("read repository source");
        for (line_no, line) in production_lines(&source) {
            let trimmed = line.trim();

            if contains_resource_slug_policy(trimmed) {
                violations.push(format!(
                    "{}:{} derives resource slugs in production repository code; resolve resource naming policy in domain/service",
                    repository.display(),
                    line_no + 1
                ));
            }

            if contains_cross_cutting_util_policy(trimmed) {
                violations.push(format!(
                    "{}:{} imports cross-cutting util policy in production repository code; move policy ownership to domain",
                    repository.display(),
                    line_no + 1
                ));
            }

            // DDD-3: deny-by-default. NO repository owns user-visible ErrorKind
            // policy in production code — error contracts belong in domain
            // helpers. This replaces the old per-file opt-in (which left repos
            // not named in any `is_*_repository` boundary unguarded); every
            // repository is now guarded. `REPO_ERROR_POLICY_ALLOWLIST` is the
            // shrink-only set of documented exceptions (empty today).
            if contains_repository_error_policy(trimmed) && !repo_error_policy_allowed(&repository, &repositories_dir) {
                violations.push(format!(
                    "{}:{} owns ErrorKind policy in production repository code; move user-visible error contracts to domain helpers",
                    repository.display(),
                    line_no + 1
                ));
            }
        }
    }

    assert!(violations.is_empty(), "repository DDD boundary violations:\n{}", violations.join("\n"));
}

/// Documented exceptions to the deny-by-default repository error-policy rule
/// (DDD-3). Empty today — every repository delegates user-visible error
/// contracts to domain helpers. Keyed by path relative to `src/repositories`.
const REPO_ERROR_POLICY_ALLOWLIST: &[&str] = &[];

fn repo_error_policy_allowed(path: &Path, repositories_dir: &Path) -> bool {
    let rel =
        path.strip_prefix(repositories_dir).unwrap_or(path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    REPO_ERROR_POLICY_ALLOWLIST.contains(&rel.as_str())
}

#[test]
fn mcp_entrypoint_does_not_reintroduce_ddd_boundary_leaks() {
    let mcp_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/mcp.rs");
    let source = fs::read_to_string(&mcp_file).expect("read MCP source");
    let mut violations = Vec::new();

    for (line_no, line) in production_lines(&source) {
        let trimmed = line.trim();
        if contains_raw_sql(trimmed) {
            violations.push(format!(
                "{}:{} uses raw SQL in production MCP entrypoint code; move persistence to repository/service boundaries",
                mcp_file.display(),
                line_no + 1
            ));
        }

        if contains_json_macro(trimmed) {
            violations.push(format!(
                "{}:{} uses json! in production MCP entrypoint code; move protocol payload construction to domain",
                mcp_file.display(),
                line_no + 1
            ));
        }

        if contains_route_error_policy(trimmed) {
            violations.push(format!(
                "{}:{} owns ErrorKind policy in production MCP entrypoint code; move error contracts to domain helpers",
                mcp_file.display(),
                line_no + 1
            ));
        }

        if contains_mcp_runtime_adapter_wiring(trimmed) {
            violations.push(format!(
                "{}:{} owns Docker runtime adapter wiring in production MCP entrypoint code; move runtime adapters to services",
                mcp_file.display(),
                line_no + 1
            ));
        }

        if contains_mcp_live_service_wiring(trimmed) {
            violations.push(format!(
                "{}:{} owns live service/repository wiring in production MCP entrypoint code; move live component wiring to services",
                mcp_file.display(),
                line_no + 1
            ));
        }
    }

    assert!(violations.is_empty(), "MCP DDD boundary violations:\n{}", violations.join("\n"));
}

#[test]
fn gateway_entrypoints_do_not_reintroduce_ddd_boundary_leaks() {
    let gateway_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gateway");
    let mut violations = Vec::new();

    for gateway in rust_files_recursive(&gateway_dir) {
        let source = fs::read_to_string(&gateway).expect("read gateway source");
        for (line_no, line) in production_lines(&source) {
            let trimmed = line.trim();

            if contains_raw_sql(trimmed) {
                violations.push(format!(
                    "{}:{} uses raw SQL in production gateway code; move persistence to repository/service boundaries",
                    gateway.display(),
                    line_no + 1
                ));
            }

            if contains_json_macro(trimmed) {
                violations.push(format!(
                    "{}:{} uses json! in production gateway code; move WebSocket payload construction to domain",
                    gateway.display(),
                    line_no + 1
                ));
            }

            if contains_service_serde_adapter(trimmed) {
                violations.push(format!(
                    "{}:{} uses serde_json conversion in production gateway code; move protocol adapters to domain",
                    gateway.display(),
                    line_no + 1
                ));
            }

            if contains_repository_namespace_import(trimmed) || contains_repository_constructor(trimmed) {
                violations.push(format!(
                    "{}:{} owns repository wiring in production gateway code; move persistence access to services",
                    gateway.display(),
                    line_no + 1
                ));
            }

            if contains_route_error_policy(trimmed) {
                violations.push(format!(
                    "{}:{} owns ErrorKind policy in production gateway code; move error contracts to domain/service helpers",
                    gateway.display(),
                    line_no + 1
                ));
            }
        }
    }

    assert!(violations.is_empty(), "gateway DDD boundary violations:\n{}", violations.join("\n"));
}

#[test]
fn system_entrypoints_do_not_reintroduce_ddd_boundary_leaks() {
    let api_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let entrypoints = [api_src.join("health.rs"), api_src.join("middleware.rs")];
    let mut violations = Vec::new();

    for entrypoint in entrypoints {
        let source = fs::read_to_string(&entrypoint).expect("read system entrypoint source");
        for (line_no, line) in production_lines(&source) {
            let trimmed = line.trim();

            if contains_json_macro(trimmed) {
                violations.push(format!(
                    "{}:{} uses json! in production system entrypoint code; move response construction to domain",
                    entrypoint.display(),
                    line_no + 1
                ));
            }

            if contains_route_error_policy(trimmed) {
                violations.push(format!(
                    "{}:{} owns ErrorKind policy in production system entrypoint code; move error contracts to domain helpers",
                    entrypoint.display(),
                    line_no + 1
                ));
            }

            if contains_system_response_contract_literal(trimmed) {
                violations.push(format!(
                    "{}:{} owns system response contract literals in production entrypoint code; move response contracts to domain",
                    entrypoint.display(),
                    line_no + 1
                ));
            }
        }
    }

    assert!(violations.is_empty(), "system entrypoint DDD boundary violations:\n{}", violations.join("\n"));
}

fn route_files(routes_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(routes_dir)
        .expect("read routes dir")
        .map(|entry| entry.expect("read routes entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .collect();
    files.sort();
    files
}

fn rust_files_recursive(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_rust_files(dir, &mut files);
    files.sort();
    files
}

fn collect_rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read rust source dir") {
        let path = entry.expect("read rust source entry").path();
        if path.is_dir() {
            collect_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") && !is_test_support_path(&path) {
            files.push(path);
        }
    }
}

fn is_test_support_path(path: &Path) -> bool {
    path.components().any(|component| component.as_os_str() == "tests")
}

fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut pending_cfg_test = false;
    let mut skip_depth: Option<i32> = None;

    for (index, line) in source.lines().enumerate() {
        if let Some(depth) = skip_depth.as_mut() {
            *depth += brace_delta(line);
            if *depth <= 0 {
                skip_depth = None;
            }
            continue;
        }

        let trimmed = line.trim();
        if pending_cfg_test {
            pending_cfg_test = false;
            let depth = brace_delta(line);
            if depth > 0 && !trimmed.ends_with(';') {
                skip_depth = Some(depth);
            }
            continue;
        }

        if is_test_cfg_attr(trimmed) {
            pending_cfg_test = true;
            continue;
        }

        lines.push((index + 1, line));
    }

    lines
}

fn brace_delta(line: &str) -> i32 {
    let opens = line.chars().filter(|character| *character == '{').count() as i32;
    let closes = line.chars().filter(|character| *character == '}').count() as i32;
    opens - closes
}

fn is_test_cfg_attr(line: &str) -> bool {
    line.starts_with("#[cfg(test)]")
        || line.starts_with(r#"#[cfg(feature = "test-support")]"#)
        || line.starts_with(r#"#[cfg(any(test, feature = "test-support"))]"#)
}

fn is_allowed_empty_json_default(line: &str) -> bool {
    matches!(line, "serde_json::json!({})" | "json!({})")
}

fn contains_json_macro(line: &str) -> bool {
    line.contains("serde_json::json!(") || line.contains("json!(")
}

fn contains_service_serde_adapter(line: &str) -> bool {
    ["serde_json::from_str(", "serde_json::from_value(", "serde_json::to_string(", "serde_json::to_value("]
        .iter()
        .any(|pattern| line.contains(pattern))
}

fn contains_ad_hoc_service_wiring(line: &str) -> bool {
    line.contains("Repository::new(self.")
}

/// DDD-4: one anchored matcher for "this line owns user-visible `ErrorKind`
/// policy", shared by the route/service/repository/gateway/MCP/system guards.
/// The domain error enum is caught as a `use` import or as an `ErrorKind::`
/// usage; the leading-boundary anchor excludes `RefreshErrorKind` (llm crate)
/// and `std::io::ErrorKind` (std) — neither a user-visible error contract — so
/// no hand-maintained exclusion list is needed.
fn owns_error_kind_policy(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        return false;
    }
    if trimmed.starts_with("use ") {
        return trimmed.contains("agentforge_core") && trimmed.contains("ErrorKind");
    }
    // Drop only the unrelated std type, then judge the REMAINDER — so a line
    // that maps an I/O error INTO a domain error (mentioning both
    // `std::io::ErrorKind` and the domain `ErrorKind`) is still flagged on the
    // domain reference instead of being vetoed wholesale.
    let domain = line.replace("std::io::ErrorKind", "");
    // Usage as `ErrorKind::Variant` (anchored so `RefreshErrorKind` does not
    // false-match) OR a fully-qualified bare TYPE reference
    // `agentforge_core::ErrorKind` with no trailing `::Variant` — a helper
    // signature, return type, or type alias is still error-contract coupling.
    ERROR_KIND_POLICY.is_match(&domain) || domain.contains("agentforge_core::ErrorKind")
}

fn contains_service_error_policy(line: &str) -> bool {
    owns_error_kind_policy(line)
}

fn contains_raw_sql(line: &str) -> bool {
    line.contains("sqlx::query")
        || line.contains("query_as::<")
        || line.contains("query_scalar")
        || line.contains("query!(")
        || line.contains("query_as!(")
        || line.contains("query_scalar!(")
}

fn contains_repository_namespace_import(line: &str) -> bool {
    line.starts_with("use crate::repositories::")
}

// DDD-4: regex CLASS matchers replace enumerated type-name allowlists. A
// constructor is `<Ident>Repository::new` / `<Ident>Service::new` where `new`
// is a standalone method (trailing word boundary), so any repository/service —
// including ones never added to a hand-maintained list — is caught, while
// `::new_connection`-style helpers are not. The error-policy matcher requires a
// non-word char (or line start) before `ErrorKind::`, so `RefreshErrorKind` (a
// different crate's enum) does not false-match without an exclusion list.
static REPOSITORY_CONSTRUCTOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_]*Repository::new\b").expect("repository-constructor regex"));
static SERVICE_CONSTRUCTOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_]*Service::new\b").expect("service-constructor regex"));
static ERROR_KIND_POLICY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Za-z0-9_])ErrorKind::").expect("error-kind-policy regex"));

fn contains_repository_constructor(line: &str) -> bool {
    REPOSITORY_CONSTRUCTOR.is_match(line)
}

fn contains_runtime_state_wiring(line: &str) -> bool {
    [
        "state.config",
        "state.encryption_key",
        "state.llm_factory",
        "state.docker",
        "state.nats",
        "state.object_storage",
        "state.billing_gateway",
        "state.auth_callout",
        "state.email_sender",
        "state.jwt",
        "state.agent_command_bus",
        "state.pool.clone",
        "state.inflight_prompts",
        "state.redis",
        "state.cli_auth_memory_store",
        "state.context_resolver",
        "state.context_features",
        // free fn that reads the workspace root from the environment (not a
        // `state.*` field); kept here as the lone non-constructor token from
        // the removed agent-orchestration list.
        "workspace_root_from_env",
    ]
    .iter()
    .any(|pattern| line.contains(pattern))
}

fn contains_route_service_constructor(line: &str) -> bool {
    // `<Ident>Service::new` covers the whole runtime-service-constructor class
    // (subsumes the former enumerated `*Service::new` list). The `from_*`
    // factory methods are specific named constructors kept as an explicit set.
    SERVICE_CONSTRUCTOR.is_match(line)
        || line.contains("::from_pool(")
        || line.contains("from_app_config(")
        || line.contains("from_pool_and_app_config(")
        || line.contains("from_runtime(")
}

fn route_local_projection_name(line: &str) -> Option<&str> {
    let (_, after_struct) = line.split_once("struct ")?;
    let name = after_struct
        .split(|character: char| character.is_whitespace() || character == '{' || character == '(' || character == '<')
        .next()?;

    if ["Response", "Projection", "Snapshot", "View", "Dto", "Payload"].iter().any(|suffix| name.ends_with(suffix)) {
        Some(name)
    } else {
        None
    }
}

fn contains_route_error_policy(line: &str) -> bool {
    owns_error_kind_policy(line)
}

fn contains_resource_slug_policy(line: &str) -> bool {
    line.contains("slugify(") || line.contains("ResourceSlugPolicy")
}

fn contains_cross_cutting_util_policy(line: &str) -> bool {
    line.contains("crate::util::")
}

fn contains_repository_error_policy(line: &str) -> bool {
    owns_error_kind_policy(line)
}

fn contains_system_response_contract_literal(line: &str) -> bool {
    ["\"healthy\"", "\"ready\"", "\"degraded\"", "\"INTERNAL_ERROR\"", "\"Internal server error\""]
        .iter()
        .any(|pattern| line.contains(pattern))
}

fn contains_mcp_runtime_adapter_wiring(line: &str) -> bool {
    [
        "use bollard::",
        "DockerMcpRuntimeBackend",
        "LiveDockerMcpRuntimeBackend",
        "DockerMcpAgentRuntime",
        "AttachContainerOptions",
        "CreateContainerOptions",
        "InspectContainerOptions",
        "LogsOptions",
        "RemoveContainerOptions",
        "StartContainerOptions",
        "ContainerCreateBody",
        "HostConfig",
        "StreamExt",
        "AsyncWriteExt",
    ]
    .iter()
    .any(|pattern| line.contains(pattern))
}

fn contains_mcp_live_service_wiring(line: &str) -> bool {
    [
        "use std::env",
        "use crate::repositories::",
        "McpAgentRepository",
        "McpAgentInsertRecord",
        "SqlxMcpAgentStore",
        "McpAgentService::new",
        "McpAgentRuntimeConfig",
        "docker_mcp_agent_runtime",
        "MCP_ENABLED",
        "MCP_TOKEN",
        "AGENTFORGE_WORKSPACE_ROOT",
        "CONTAINER_AGENT_IMAGE",
        "CONTAINER_IMAGE_",
        "CONTAINER_ANTHROPIC_API_KEY",
        "CONTAINER_OPENAI_API_KEY",
        "CONTAINER_GOOGLE_API_KEY",
    ]
    .iter()
    .any(|pattern| line.contains(pattern))
}

/// DDD keystone guard (#886-track DDD-1): the domain layer must stay independent
/// of the persistence layer. Domain types own pure business policies and
/// `Serialize`-derived projections; `sqlx::FromRow` derives, `agentforge_db`
/// row/entity imports, and `From<*Row>` adapters belong in services/repositories.
///
/// `DOMAIN_PERSISTENCE_BASELINE` records the EXACT current count of persistence
/// dependencies per dirty domain file so CI stays green while DDD-2 cleanup
/// lands. The baseline is a shrink-only ratchet:
/// - a file not in the baseline must have ZERO dependencies (stops the
///   self-propagating leak the audit found);
/// - a baselined file whose count GROWS fails the build (no new debt in an
///   already-dirty file — the gap codex flagged with a whole-file allowlist);
/// - a baselined file whose count DROPS fails too, forcing the entry to be
///   lowered (or removed at 0) so the ratchet tightens automatically.
// EMPTY: the DDD-2 cleanup is complete — every domain module is now
// persistence-independent. admin/agent/inbox left in #896 F054 + DDD-2; turn,
// context_preview, project_clone, orchestration, observability, context, and
// finally credential (its `ApiKey`/`SshKey`/`GitCredential` response builders
// now take non-secret view projections built in the owning services). The
// ratchet is closed: any new `agentforge_db` dependency in a domain file fails
// the build, with no allowlisted exceptions.
const DOMAIN_PERSISTENCE_BASELINE: &[(&str, usize)] = &[];

#[test]
fn domain_layer_stays_persistence_independent() {
    let domain_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain");
    let mut errors = Vec::new();

    let mut seen_baseline_keys = std::collections::BTreeSet::new();

    for file in rust_files_recursive(&domain_dir) {
        // Key by the path RELATIVE to the domain root (with forward slashes), not
        // the basename: the scan is recursive, so a future `domain/**/admin.rs`
        // must NOT inherit the flat `admin.rs` allowance (codex review P2).
        let rel =
            file.strip_prefix(&domain_dir).unwrap_or(&file).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let source = fs::read_to_string(&file).expect("read domain source");

        let count = domain_persistence_reference_count(&source);

        let baseline = DOMAIN_PERSISTENCE_BASELINE.iter().find(|(f, _)| *f == rel).map(|(_, c)| *c);
        if baseline.is_some() {
            seen_baseline_keys.insert(rel.clone());
        }
        match baseline {
            None if count > 0 => errors.push(format!(
                "{}: {count} persistence dependency(ies) in a clean domain file (agentforge_db / FromRow / From<*Row> / crate::repositories); move row adapters to services/repositories",
                file.display()
            )),
            Some(expected) if count > expected => errors.push(format!(
                "{}: persistence dependencies grew {expected} -> {count}; the DDD-1 baseline must only shrink (move the new coupling out of domain)",
                file.display()
            )),
            Some(expected) if count < expected => errors.push(format!(
                "{}: persistence dependencies dropped {expected} -> {count}; lower its DOMAIN_PERSISTENCE_BASELINE entry to {count} (or remove it when 0)",
                file.display()
            )),
            _ => {}
        }
    }

    // A baseline entry whose file was renamed/deleted leaves a stale allowance a
    // future same-path file could inherit — fail so the entry is removed (P3).
    for (key, _) in DOMAIN_PERSISTENCE_BASELINE {
        if !seen_baseline_keys.contains(*key) {
            errors.push(format!(
                "DOMAIN_PERSISTENCE_BASELINE has a stale entry `{key}` with no matching domain file; remove it so no future file inherits its allowance"
            ));
        }
    }

    assert!(errors.is_empty(), "domain purity (DDD-1) violations:\n{}", errors.join("\n"));
}

/// Count persistence references across a domain SOURCE file. Operates on whole
/// `use` statements (reconstructed across rustfmt line-splits) so widening a
/// braced import like `use agentforge_db::entities::{A, B, C}` always raises the
/// count even when formatted across multiple lines (codex review P2). Each
/// imported entity, each `FromRow`, each `From<*Row>` impl, and each
/// `crate::repositories::` reference counts once.
fn domain_persistence_reference_count(source: &str) -> usize {
    let lines: Vec<&str> = production_lines(source).into_iter().map(|(_, line)| line).collect();

    // Pass 1: collect the DB entity/row type names this file imports from
    // `agentforge_db`, so a new `impl From<ThatEntity>` adapter — even one whose
    // type is not `*Row`-suffixed (e.g. `User`, `ContextCandidate`) — is counted
    // as new persistence coupling in an already-dirty file (codex review P2).
    let mut imported_entities: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        if trimmed.starts_with("use ") {
            let mut statement = String::from(lines[index]);
            while !statement.contains(';') && index + 1 < lines.len() {
                index += 1;
                statement.push(' ');
                statement.push_str(lines[index]);
            }
            if statement.contains("agentforge_db") {
                collect_imported_entities(&statement, &mut imported_entities);
            }
        }
        index += 1;
    }

    // Pass 2: count references.
    let mut count = 0;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            index += 1;
            continue;
        }

        if trimmed.starts_with("use ") {
            // Reconstruct the full `use ...;` statement across continuation lines.
            let mut statement = String::from(line);
            while !statement.contains(';') && index + 1 < lines.len() {
                index += 1;
                statement.push(' ');
                statement.push_str(lines[index]);
            }
            count += count_use_statement_references(&statement);
        } else {
            count += count_non_use_line_references(line, &imported_entities);
        }
        index += 1;
    }

    count
}

/// The last `::`-segment of a path (the bare type name), with surrounding
/// whitespace and a leading `&` stripped.
fn last_type_segment(path: &str) -> &str {
    path.trim().trim_start_matches('&').trim().rsplit("::").next().unwrap_or(path).trim()
}

/// The entity/type identifiers (CamelCase, uppercase-initial) named anywhere in
/// an `agentforge_db` `use` statement. Counting identifiers rather than a single
/// `{...}` pair handles nested imports like
/// `use agentforge_db::{entities::{User, Workspace}, x::Row};` — module segments
/// (`entities`, `x`) are lowercase and ignored (codex review P2).
fn agentforge_db_entity_idents(statement: &str) -> impl Iterator<Item = &str> {
    statement
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|word| word.chars().next().is_some_and(char::is_uppercase))
}

/// Record the entity/row type names imported by an `agentforge_db` `use`
/// statement into `out`.
fn collect_imported_entities(statement: &str, out: &mut std::collections::BTreeSet<String>) {
    for name in agentforge_db_entity_idents(statement) {
        out.insert(name.to_string());
    }
}

/// References inside a reconstructed `use` statement: each `agentforge_db`
/// entity/type identifier counts once (a bare single import like
/// `agentforge_db::inbox_notifications::InboxNotificationRow` yields its one
/// terminal type); each `crate::repositories::` reference counts once.
fn count_use_statement_references(statement: &str) -> usize {
    let mut count = 0;
    if statement.contains("agentforge_db") {
        count += agentforge_db_entity_idents(statement).count();
    }
    count += statement.matches("crate::repositories::").count();
    count
}

/// References on a non-`use` production line. A `From`/`TryFrom` adapter whose
/// input is a DB row/entity (a `*Row` type, an `agentforge_db` path, or an
/// imported entity) counts once — and short-circuits so the `agentforge_db`
/// substring on the same line is not double-counted. Otherwise a bare
/// `agentforge_db` path (fn arg / inline type) counts once, plus each `FromRow`
/// and each `crate::repositories::` reference.
fn count_non_use_line_references(line: &str, imported_entities: &std::collections::BTreeSet<String>) -> usize {
    if let Some(inner) = from_impl_input_type(line) {
        let base = last_type_segment(inner);
        if inner.contains("agentforge_db") || base.ends_with("Row") || imported_entities.contains(base) {
            return 1;
        }
    }

    let mut count = 0;
    if line.contains("agentforge_db") {
        count += 1;
    }
    count += line.matches("FromRow").count();
    count += line.matches("crate::repositories::").count();
    count
}

/// Extract `X` from `impl From<X> for ...` / `impl TryFrom<X> for ...`.
fn from_impl_input_type(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("impl ")?;
    let after = rest.strip_prefix("From<").or_else(|| rest.strip_prefix("TryFrom<"))?;
    let end = after.find('>')?;
    Some(&after[..end])
}

// ── #1322: task and participant statuses use the shared types ────────────────
// `agentforge_core::{TaskStatus, ParticipantStatus}` own the status vocabularies.
// Each Rust file in the documented API, jobs and core scopes is checked on
// its own. Every string, byte-string
// and C-string literal token is checked, whatever syntax position it sits in. A
// literal whose value is exactly a task or participant status word is a hit.
// The only code left out is code that itself carries `cfg(test)` or
// `cfg(all(.., test, ..))`: an item, statement or inline module with that
// attribute, or a whole file with the inner attribute `#![cfg(test)]`. How a
// file is declared, pathed or included does not matter. SQL text and messages
// are longer strings, so they never match.

const TASK_STATUS_LITERALS: [&str; 7] = ["backlog", "queued", "working", "blocked", "completed", "failed", "canceled"];
const PARTICIPANT_STATUS_LITERALS: [&str; 3] = ["available", "busy", "offline"];

/// Sites where the same word belongs to another vocabulary. Each entry exempts
/// exactly one source line: path relative to `src/`, the exact trimmed line,
/// and which occurrence of that line text in the file (1-based). A stale or
/// duplicate entry fails the check.
const OTHER_STATUS_VOCABULARIES: &[(&str, &str, usize, &str)] = &[
    (
        "services/llm_provider.rs",
        r#"self.repo.record_test_result(scope, id, "failed", Some("disabled"), Some("Provider is disabled.")).await?;"#,
        1,
        "LLM provider connection test result",
    ),
    (
        "services/llm_provider.rs",
        r#".record_test_result(scope, id, "failed", Some(test_error.code()), Some(test_error.message()))"#,
        1,
        "LLM provider connection test result",
    ),
    (
        "services/llm_provider.rs",
        r#".record_test_result(scope, id, "failed", Some(test_error.code()), Some(test_error.message()))"#,
        2,
        "LLM provider connection test result",
    ),
    (
        "services/llm_provider.rs",
        r#".record_test_result(scope, id, "failed", Some(test_error.code()), Some(test_error.message()))"#,
        3,
        "LLM provider connection test result",
    ),
    ("services/llm_provider.rs", r#""failed","#, 1, "LLM provider connection test result"),
    (
        "services/orchestration.rs",
        r#"self.task_run_repo.finish_current_in_tx(&mut tx, scope, id, "canceled").await?;"#,
        1,
        "task_runs.status",
    ),
    (
        "services/orchestration.rs",
        r#"self.task_run_repo.finish_current_in_tx(&mut tx, scope, task_id, "completed").await?;"#,
        1,
        "task_runs.status",
    ),
    (
        "services/orchestration.rs",
        r#"self.task_run_repo.finish_current_in_tx(&mut tx, scope, task_id, "failed").await?;"#,
        1,
        "task_runs.status",
    ),
    (
        "services/orchestration.rs",
        r#"self.task_run_repo.finish_current_in_tx(&mut tx, scope, task_id, "failed").await?;"#,
        2,
        "task_runs.status",
    ),
    (
        "services/project_clone_worker.rs",
        r#"metrics::counter!("agentforge_project_clone_completed_total", "status" => "failed").increment(1);"#,
        1,
        "project clone status",
    ),
    (
        "services/project_clone_worker.rs",
        r#"metrics::gauge!("agentforge_project_clone_in_flight", "state" => "queued").set(queued as f64);"#,
        1,
        "project clone status",
    ),
    (
        "services/project_clone_worker.rs",
        r#"metrics::counter!("agentforge_project_clone_completed_total", "status" => "failed").increment(1);"#,
        2,
        "project clone status",
    ),
    ("services/project_clone_worker.rs", r#""clone.failed" => "failed","#, 1, "project clone status"),
    ("services/project_clone_worker.rs", r#""clone.retry" => "queued","#, 1, "project clone status"),
    ("services/project_clone_worker.rs", r#"_ => "queued","#, 1, "project clone status"),
    (
        "services/project_clone_worker.rs",
        r#"metrics::gauge!("agentforge_project_clone_in_flight", "state" => "queued").set(0.0);"#,
        1,
        "project clone status",
    ),
    (
        "services/self_fix_pr_worker.rs",
        r#"metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "failed").increment(1);"#,
        1,
        "self-fix PR job metric outcome",
    ),
    (
        "services/self_fix_pr_worker.rs",
        r#"metrics::counter!("agentforge_self_fix_pr_total", "outcome" => "failed").increment(0);"#,
        1,
        "self-fix PR job metric outcome",
    ),
    (
        "services/github_app/mod.rs",
        r#"if !(run.status == "completed" && run.conclusion.as_deref() == Some("success")) {"#,
        1,
        "GitHub check run status",
    ),
    ("services/self_fix/mod.rs", r#"metrics::record_merge_outcome("failed");"#, 1, "self-fix merge metric outcome"),
    (
        "repositories/orchestration/task_run.rs",
        r#"if !matches!(status, "completed" | "failed" | "canceled") {"#,
        1,
        "task_runs.status",
    ),
    ("domain/admin.rs", r#""working" => Some(AgentStatus::Working),"#, 1, "agents.status filter"),
    ("domain/admin.rs", r#""offline" => Some(AgentStatus::Offline),"#, 1, "agents.status filter"),
    (
        "domain/billing.rs",
        r#"&["active", "past_due", "canceled", "trialing", "unpaid", "incomplete", "incomplete_expired", "paused"];"#,
        1,
        "subscription status",
    ),
    ("domain/context.rs", r#"if matches!(status, "completed" | "failed" | "canceled") {"#, 1, "task_runs.status"),
    (
        "domain/context.rs",
        r#"if source_run_id.is_some() && matches!(source_run_status, Some("completed")) {"#,
        1,
        "task_runs.status",
    ),
    ("domain/dependency_error.rs", r#""failed","#, 1, "dependency error message keyword"),
    ("domain/project_clone.rs", r#"Self::Queued => "queued","#, 1, "project clone status"),
    ("domain/project_clone.rs", r#"Self::Failed => "failed","#, 1, "project clone status"),
    ("domain/project_clone.rs", r#""queued" => Ok(Self::Queued),"#, 1, "project clone status"),
    ("domain/project_clone.rs", r#""failed" => Ok(Self::Failed),"#, 1, "project clone status"),
    ("domain/project_clone.rs", r#"Self::Queued => "queued","#, 2, "project clone status"),
    ("domain/project_clone.rs", r#"Self::Failed => "failed","#, 2, "project clone status"),
    ("domain/project_clone.rs", r#""queued" => Ok(Self::Queued),"#, 2, "project clone status"),
    ("domain/project_clone.rs", r#""failed" => Ok(Self::Failed),"#, 2, "project clone status"),
    ("domain/self_fix.rs", r#""failed","#, 1, "self-fix merge metric outcome"),
    ("domain/self_fix.rs", r#"_ => "failed","#, 1, "self-fix merge metric outcome"),
];

/// The jobs crate owns these other vocabularies. Paths here are relative
/// to jobs/src and cannot exempt an equal line in a different crate.
const JOBS_OTHER_STATUS_VOCABULARIES: &[(&str, &str, usize, &str)] = &[
    (
        "cli_image_updater.rs",
        r#"metrics::counter!("agentforge_cli_image_pull_total", "tool" => tool.as_str(), "result" => "failed")"#,
        1,
        "CLI image update metric outcome",
    ),
    ("cli_image_updater.rs", r#"state: "failed".to_string(),"#, 1, "CLI image update state"),
    (
        "cli_image_updater.rs",
        r#"metrics::counter!("agentforge_cli_image_pull_total", "tool" => tool, "result" => "failed").increment(1);"#,
        1,
        "CLI image update metric outcome",
    ),
    ("cli_image_updater.rs", r#"state: "failed".to_string(),"#, 2, "CLI image update state"),
    (
        "cli_image_updater.rs",
        r#"metrics::counter!("agentforge_cli_image_pull_total", "tool" => tool, "result" => "failed").increment(1);"#,
        2,
        "CLI image update metric outcome",
    ),
    (
        "cli_image_updater.rs",
        r#"metrics::counter!("agentforge_cli_image_pull_total", "tool" => tool, "result" => "failed").increment(1);"#,
        3,
        "CLI image update metric outcome",
    ),
    ("cli_image_updater.rs", r#""failed" => {"#, 1, "CLI image update state"),
    ("cli_image_updater.rs", r#"prev.map(|p| p.state.as_str()) != Some("failed")"#, 1, "CLI image update state"),
    (
        "cli_image_updater.rs",
        r#""failed" => format!("cli-image:{tool}:failed:{}", error_discriminator(state.last_error.as_deref())),"#,
        1,
        "CLI image update state",
    ),
    (
        "orchestration_result_consumer.rs",
        r#"Self::Completed | Self::HeldForVerification => "completed","#,
        1,
        "task_runs.status",
    ),
    ("orchestration_result_consumer.rs", r#"Self::Failed => "failed","#, 1, "task_runs.status"),
    (
        "participant_liveness.rs",
        r#"let status = if participant.status == ParticipantStatus::Busy.as_str() { "working" } else { "idle" };"#,
        1,
        "agents.status mirror",
    ),
    ("participant_liveness.rs", r#"Ok(ParticipantStatus::Busy) => "busy","#, 1, "participant WebSocket projection"),
    (
        "participant_liveness.rs",
        r#"Ok(ParticipantStatus::Offline) => "offline","#,
        1,
        "participant WebSocket projection",
    ),
];

/// One finding of the status-literal guard. Every finding fails the test unless
/// it is a `Hit` that an exception covers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StatusGuardFinding {
    Hit {
        path: String,
        line: usize,
        column: usize,
        text: String,
    },
    Unparseable {
        path: String,
    },
    /// A first line that starts with `#!` but is not an inner attribute. rustc reads it as a
    /// shebang and `syn` may read it differently, so the guard refuses it instead of guessing.
    Shebang {
        path: String,
    },
}

fn is_status_word(value: &[u8]) -> bool {
    TASK_STATUS_LITERALS.iter().chain(&PARTICIPANT_STATUS_LITERALS).any(|word| word.as_bytes() == value)
}

type MetaList = syn::punctuated::Punctuated<syn::Meta, syn::Token![,]>;

/// Exactly `cfg(test)` or `cfg(all(..))` with a bare `test` operand, outer or inner.
fn is_test_only_cfg(attr: &syn::Attribute) -> bool {
    if !attr.path().is_ident("cfg") {
        return false;
    }
    let Ok(predicate) = attr.parse_args_with(MetaList::parse_terminated) else { return false };
    let mut predicate = predicate.into_iter();
    let (Some(meta), None) = (predicate.next(), predicate.next()) else { return false };
    let is_test = |meta: &syn::Meta| matches!(meta, syn::Meta::Path(path) if path.is_ident("test"));
    match &meta {
        syn::Meta::List(list) if list.path.is_ident("all") => {
            list.parse_args_with(MetaList::parse_terminated).is_ok_and(|args| args.iter().any(is_test))
        }
        other => is_test(other),
    }
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

/// Outer attributes at the start of an expression statement's printed tokens.
fn leading_attrs(node: &impl quote::ToTokens) -> Vec<syn::Attribute> {
    let mut attrs = Vec::new();
    let mut tokens = node.to_token_stream().into_iter();
    while let (Some(pound @ proc_macro2::TokenTree::Punct(_)), Some(group @ proc_macro2::TokenTree::Group(_))) =
        (tokens.next(), tokens.next())
    {
        let attribute: proc_macro2::TokenStream = [pound, group].into_iter().collect();
        match syn::parse::Parser::parse2(syn::Attribute::parse_outer, attribute) {
            Ok(parsed) => attrs.extend(parsed),
            Err(_) => break,
        }
    }
    attrs
}

/// Source ranges of nodes that carry a test-only cfg among their own attributes.
#[derive(Default)]
struct TestRangeVisitor {
    ranges: Vec<(proc_macro2::LineColumn, proc_macro2::LineColumn)>,
}

impl TestRangeVisitor {
    /// Records `node` and returns true when one of `attrs` is a test-only cfg.
    fn skip(&mut self, attrs: &[syn::Attribute], node: &impl quote::ToTokens) -> bool {
        let test_only = attrs.iter().any(is_test_only_cfg);
        if test_only {
            let span = node.span();
            self.ranges.push((span.start(), span.end()));
        }
        test_only
    }
}

impl<'ast> Visit<'ast> for TestRangeVisitor {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !self.skip(item_attrs(item), item) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            _ => &[],
        };
        if !self.skip(attrs, item) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs[..],
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            _ => &[],
        };
        if !self.skip(attrs, item) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_foreign_item(&mut self, item: &'ast syn::ForeignItem) {
        let attrs = match item {
            syn::ForeignItem::Fn(item) => &item.attrs[..],
            syn::ForeignItem::Static(item) => &item.attrs,
            syn::ForeignItem::Type(item) => &item.attrs,
            syn::ForeignItem::Macro(item) => &item.attrs,
            _ => &[],
        };
        if !self.skip(attrs, item) {
            visit::visit_foreign_item(self, item);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let attrs = match stmt {
            syn::Stmt::Local(local) => local.attrs.clone(),
            syn::Stmt::Macro(mac) => mac.attrs.clone(),
            syn::Stmt::Expr(expr, _) => leading_attrs(expr),
            // Items are handled by `visit_item`.
            syn::Stmt::Item(_) => Vec::new(),
        };
        if !self.skip(&attrs, stmt) {
            visit::visit_stmt(self, stmt);
        }
    }
}

/// Start positions of status-word literal tokens, through every group.
fn status_literal_positions(tokens: proc_macro2::TokenStream, hits: &mut Vec<proc_macro2::LineColumn>) {
    for tree in tokens {
        match tree {
            proc_macro2::TokenTree::Group(group) => status_literal_positions(group.stream(), hits),
            proc_macro2::TokenTree::Literal(literal) => {
                let start = literal.span().start();
                let value = match syn::Lit::new(literal) {
                    syn::Lit::Str(value) => value.value().into_bytes(),
                    syn::Lit::ByteStr(value) => value.value(),
                    syn::Lit::CStr(value) => value.value().into_bytes(),
                    _ => continue,
                };
                if is_status_word(&value) {
                    hits.push(start);
                }
            }
            _ => {}
        }
    }
}

/// Checks one file: its literal tokens minus its own test-only code.
fn scan_status_file(label: &str, source: &str) -> Vec<StatusGuardFinding> {
    let content = source.strip_prefix('\u{feff}').unwrap_or(source);
    if content.strip_prefix("#!").is_some_and(|rest| !rest.starts_with('[')) {
        return vec![StatusGuardFinding::Shebang { path: label.to_string() }];
    }
    let (Ok(file), Ok(tokens)) = (syn::parse_file(source), source.parse::<proc_macro2::TokenStream>()) else {
        return vec![StatusGuardFinding::Unparseable { path: label.to_string() }];
    };
    if file.attrs.iter().any(is_test_only_cfg) {
        return Vec::new();
    }
    let mut visitor = TestRangeVisitor::default();
    visitor.visit_file(&file);
    let mut hits = Vec::new();
    status_literal_positions(tokens, &mut hits);
    let lines: Vec<&str> = source.lines().collect();
    let key = |at: &proc_macro2::LineColumn| (at.line, at.column);
    hits.into_iter()
        .filter(|at| !visitor.ranges.iter().any(|(start, end)| key(start) <= key(at) && key(at) < key(end)))
        .map(|at| StatusGuardFinding::Hit {
            path: label.to_string(),
            line: at.line,
            column: at.column + 1,
            text: lines.get(at.line - 1).map_or("", |line| line.trim()).to_string(),
        })
        .collect()
}

/// Checks every `.rs` file under `root`, in path order.
fn scan_status_tree(root: &Path) -> Vec<StatusGuardFinding> {
    let mut files = Vec::new();
    collect_all_rust_files(root, &mut files);
    files.sort();
    files
        .iter()
        .flat_map(|file| {
            let label =
                file.strip_prefix(root).unwrap_or(file).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
            scan_status_file(&label, &fs::read_to_string(file).expect("read source"))
        })
        .collect()
}

fn collect_all_rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read source dir") {
        let path = entry.expect("read source entry").path();
        if path.is_dir() {
            collect_all_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Failure messages: unexempted hits (one per line occurrence), other findings,
/// and exceptions that did not cover exactly one line or repeat an earlier entry.
fn status_guard_failures(findings: &[StatusGuardFinding], exceptions: &[(&str, &str, usize, &str)]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = vec![0usize; exceptions.len()];
    let mut seen_lines = std::collections::BTreeSet::new();
    let mut occurrences = std::collections::HashMap::<(&str, &str), usize>::new();
    for finding in findings {
        let StatusGuardFinding::Hit { path, line, text, .. } = finding else {
            failures.push(format!("{finding:?}"));
            continue;
        };
        // One exception covers one line, however many literals it holds.
        if !seen_lines.insert((path.as_str(), *line)) {
            continue;
        }
        let nth = *occurrences.entry((path.as_str(), text.as_str())).and_modify(|count| *count += 1).or_insert(1);
        match exceptions.iter().position(|(p, t, n, _)| *p == path && *t == text && *n == nth) {
            Some(index) => used[index] += 1,
            None => failures.push(format!("src/{path}:{line}: {text}")),
        }
    }
    for (index, (path, text, nth, _)) in exceptions.iter().enumerate() {
        if exceptions[..index].iter().any(|(p, t, n, _)| (p, t, n) == (path, text, nth)) {
            failures
                .push(format!("exception {index} duplicates an earlier entry: src/{path} occurrence {nth}: {text}"));
        } else if used[index] != 1 {
            failures.push(format!(
                "exception {index} matched {} lines, expected 1: src/{path} occurrence {nth}: {text}",
                used[index]
            ));
        }
    }
    failures
}

/// Writes a fixture tree under the temp directory and scans it.
fn scan_fixture(name: &str, files: &[(&str, &str)]) -> Vec<StatusGuardFinding> {
    let root = std::env::temp_dir().join(format!("status-guard-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, source) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("create fixture dir");
        fs::write(file, source).expect("write fixture");
    }
    let findings = scan_status_tree(&root);
    fs::remove_dir_all(&root).expect("remove fixture");
    findings
}

/// `(path, line, column)` of each hit; panics on any other finding.
fn hit_positions(findings: &[StatusGuardFinding]) -> Vec<(String, usize, usize)> {
    findings
        .iter()
        .map(|finding| match finding {
            StatusGuardFinding::Hit { path, line, column, .. } => (path.clone(), *line, *column),
            other => panic!("unexpected finding {other:?}"),
        })
        .collect()
}

#[test]
fn status_guard_scans_everything_except_code_marked_test_only() {
    let lib = r###"#[cfg(test)]
mod tests {
    const OPEN: &str = "{ { {";
}
pub fn after_tests(s: &str) -> bool { s == "working" }
#[doc = "queued"]
mod documented;
unsafe extern "C" { #[link_name = "failed"] safe fn f(); }
#[cfg(any(test, feature = "test-support"))]
const TEST_SUPPORT: &str = "busy";
#[cfg(not(test))]
const NOT_TEST: &str = "offline";
#[cfg(test)]
const SKIPPED: &str = "available";
#[cfg(all(test, unix,))]
const SKIPPED_UNIX: &str = "blocked";
#[cfg(test,)]
const SKIPPED_TRAILING_COMMA: &str = "blocked";
pub fn statements() {
    #[cfg(test)]
    let _skipped = "canceled";
    #[cfg(test)]
    unreachable!("completed");
    #[cfg(test)]
    if true { let _ = "queued"; }
}
mod inline_test_module {
    #![cfg(test)]
    const INNER: &str = "failed";
}
pub fn in_macro(id: u32) -> String { format!("{}{}", id, "backlog") }
pub const RAW: &str = r#"queued"#;
pub const BYTES: &[u8] = b"working";
pub const C_STRING: &core::ffi::CStr = c"queued";
pub const SQL: &str = "UPDATE t SET status = 'queued' WHERE status = 'working'";
pub const SAME_LINE: [&str; 2] = ["busy", { #[cfg(test)] const A: &str = "failed"; "offline" }];
#[cfg(test)]
mod declared_test;
"###;
    let unmarked = "const X: &str = \"failed\";\n";
    let findings = scan_fixture(
        "positions",
        &[
            ("lib.rs", lib),
            ("marked.rs", "//! Test helpers.\n#![cfg(test)]\nconst X: &str = \"failed\";\n"),
            ("marked_first_line.rs", "#![cfg(test)]\nconst X: &str = \"failed\";\n"),
            ("cfg_attr_cfg_test.rs", "#![cfg_attr(all(), cfg(test))]\nconst X: &str = \"failed\";\n"),
            ("tests/unmarked.rs", unmarked),
            ("declared_test.rs", unmarked),
            ("not_test.rs", "#![cfg(not(test))]\nconst X: &str = \"failed\";\n"),
            ("cfg_attr.rs", "#![cfg_attr(test, allow(unused))]\nconst X: &str = \"failed\";\n"),
        ],
    );
    let expected = [
        ("cfg_attr.rs", 2, 17),
        ("cfg_attr_cfg_test.rs", 2, 17),
        ("declared_test.rs", 1, 17),
        ("lib.rs", 5, 44),
        ("lib.rs", 6, 9),
        ("lib.rs", 8, 35),
        ("lib.rs", 10, 28),
        ("lib.rs", 12, 24),
        ("lib.rs", 31, 58),
        ("lib.rs", 32, 23),
        ("lib.rs", 33, 26),
        ("lib.rs", 34, 40),
        ("lib.rs", 36, 35),
        ("lib.rs", 36, 84),
        ("not_test.rs", 2, 17),
        ("tests/unmarked.rs", 1, 17),
    ];
    assert_eq!(hit_positions(&findings), expected.map(|(path, line, column)| (path.to_string(), line, column)));
}

#[test]
fn status_guard_refuses_shebang_lines() {
    let shebang = |path: &str| StatusGuardFinding::Shebang { path: path.into() };
    assert_eq!(
        scan_fixture(
            "shebang",
            &[
                ("nbsp.rs", "#!\u{a0}[cfg(test)]\nconst X: &str = \"queued\";\n"),
                ("comment.rs", "#!/usr/bin/env x /*\nconst X: &str = \"queued\";\n// */\n"),
                ("inner.rs", "#![cfg(test)]\nconst X: &str = \"queued\";\n"),
            ]
        ),
        vec![shebang("comment.rs"), shebang("nbsp.rs")]
    );
}

#[test]
fn status_guard_reports_unparseable_files() {
    assert_eq!(
        scan_fixture("parse", &[("lib.rs", "fn broken( {\n")]),
        vec![StatusGuardFinding::Unparseable { path: "lib.rs".into() }]
    );
}

#[test]
fn status_guard_exceptions_cover_exactly_one_line() {
    let hit = |line| StatusGuardFinding::Hit { path: "x.rs".into(), line, column: 3, text: "f(\"failed\")".into() };
    let findings = [hit(1), hit(2)];
    let entry = ("x.rs", "f(\"failed\")", 1, "test");
    assert_eq!(status_guard_failures(&findings, &[entry]), vec!["src/x.rs:2: f(\"failed\")".to_string()]);
    let stale = ("x.rs", "f(\"failed\")", 3, "test");
    let failures = status_guard_failures(&findings, &[entry, ("x.rs", "f(\"failed\")", 2, "test"), stale, entry]);
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert!(failures[0].starts_with("exception 2 matched 0 lines"), "{failures:?}");
    assert!(failures[1].starts_with("exception 3 duplicates"), "{failures:?}");
}

#[test]
fn production_code_has_no_status_word_literals() {
    let api = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates = api.parent().expect("API crate directory");
    let core_view = crates.join("core/src/orchestration_view.rs");
    let scopes = [
        ("api", scan_status_tree(&api.join("src")), OTHER_STATUS_VOCABULARIES),
        ("jobs", scan_status_tree(&crates.join("jobs/src")), JOBS_OTHER_STATUS_VOCABULARIES),
        (
            "core",
            scan_status_file("orchestration_view.rs", &fs::read_to_string(core_view).expect("read core policy")),
            &[][..],
        ),
    ];
    let mut failures = Vec::new();
    for (scope, findings, exceptions) in scopes {
        // Check exceptions per crate so a matching line in another crate cannot use them.
        failures.extend(
            status_guard_failures(&findings, exceptions).into_iter().map(|message| format!("{scope}: {message}")),
        );
    }
    assert!(
        failures.is_empty(),
        "{} status-literal guard failure(s).\n\
         Rejected: a string, byte-string or C-string literal whose value is exactly one of {TASK_STATUS_LITERALS:?} \
         or {PARTICIPANT_STATUS_LITERALS:?}, in API or jobs src/ or in core/src/orchestration_view.rs outside code that itself carries \
         `cfg(test)` (an item, statement, inline module, or a whole file via `#![cfg(test)]`).\n\
         Use `TaskStatus::X` / `ParticipantStatus::X` (`.as_str()` for SQL binds and wire keys).\n\
         A word from another vocabulary needs an exception in that crate with its exact line and occurrence.\n{}",
        failures.len(),
        failures.join("\n")
    );
}
