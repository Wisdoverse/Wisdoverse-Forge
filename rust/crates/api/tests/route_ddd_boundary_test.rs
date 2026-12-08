use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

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
// The guard parses every file of the crate's module tree with `syn` and visits
// every string literal in production code, including literals inside macro
// invocations and attribute arguments. A literal whose value is exactly a task
// or participant status word is a violation. SQL text and messages are longer
// strings, so they never match. Byte strings are checked the same way.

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

/// One source line that holds at least one status-word literal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusLiteralSite {
    path: String,
    line: usize,
    text: String,
}

#[derive(Debug, Default)]
struct StatusLiteralScan {
    sites: Vec<StatusLiteralSite>,
    /// Files or constructs the guard cannot check; each one fails the test.
    unsupported: Vec<String>,
}

fn is_status_word(value: &[u8]) -> bool {
    TASK_STATUS_LITERALS.iter().chain(&PARTICIPANT_STATUS_LITERALS).any(|word| word.as_bytes() == value)
}

/// Whether a `#[cfg(...)]` predicate holds only in test builds. `feature = "test-support"`
/// counts as test-only because production builds do not enable it. Any other
/// predicate is treated as production code and scanned, which is the safe side.
fn cfg_implies_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::NameValue(pair) => {
            pair.path.is_ident("feature")
                && matches!(&pair.value, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(value), .. }) if value.value() == "test-support")
        }
        syn::Meta::List(list) => {
            let Ok(args) =
                list.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            else {
                return false;
            };
            if list.path.is_ident("all") {
                args.iter().any(cfg_implies_test)
            } else if list.path.is_ident("any") {
                !args.is_empty() && args.iter().all(cfg_implies_test)
            } else {
                false
            }
        }
    }
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg") && attr.parse_args::<syn::Meta>().is_ok_and(|meta| cfg_implies_test(&meta))
    })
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

/// An external `mod name;` declaration found in a file.
struct ModDecl {
    /// Inline module names between the file and the declaration, then the declared name.
    segments: Vec<String>,
    test_only: bool,
}

struct StatusLiteralVisitor<'a> {
    label: &'a str,
    lines: Vec<usize>,
    inline_mods: Vec<String>,
    decls: Vec<ModDecl>,
    unsupported: Vec<String>,
}

impl StatusLiteralVisitor<'_> {
    fn record(&mut self, value: &[u8], span: proc_macro2::Span) {
        if is_status_word(value) {
            self.lines.push(span.start().line);
        }
    }

    /// Macro bodies and attribute arguments are token streams that `syn` does not parse; walk their literals.
    fn record_tokens(&mut self, tokens: &proc_macro2::TokenStream) {
        for tree in tokens.clone() {
            match tree {
                proc_macro2::TokenTree::Group(group) => self.record_tokens(&group.stream()),
                proc_macro2::TokenTree::Literal(literal) => {
                    let span = literal.span();
                    match syn::Lit::new(literal) {
                        syn::Lit::Str(value) => self.record(value.value().as_bytes(), span),
                        syn::Lit::ByteStr(value) => self.record(&value.value(), span),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for StatusLiteralVisitor<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let test_only = is_test_only(item_attrs(item));
        if let syn::Item::Mod(module) = item {
            if module.content.is_none() {
                if module.attrs.iter().any(|attr| attr.path().is_ident("path")) {
                    self.unsupported
                        .push(format!("{}: `mod {}` uses #[path]; extend the guard", self.label, module.ident));
                }
                let mut segments = self.inline_mods.clone();
                segments.push(module.ident.to_string());
                self.decls.push(ModDecl { segments, test_only });
                return;
            }
            if !test_only {
                self.inline_mods.push(module.ident.to_string());
                visit::visit_item(self, item);
                self.inline_mods.pop();
            }
            return;
        }
        if !test_only {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs,
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            _ => return visit::visit_impl_item(self, item),
        };
        if !is_test_only(attrs) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs,
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            _ => return visit::visit_trait_item(self, item),
        };
        if !is_test_only(attrs) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let attrs: &[syn::Attribute] = match stmt {
            syn::Stmt::Local(local) => &local.attrs,
            syn::Stmt::Macro(mac) => &mac.attrs,
            syn::Stmt::Expr(syn::Expr::If(expr), _) => &expr.attrs,
            syn::Stmt::Expr(syn::Expr::Match(expr), _) => &expr.attrs,
            syn::Stmt::Expr(syn::Expr::Block(expr), _) => &expr.attrs,
            syn::Stmt::Expr(syn::Expr::Call(expr), _) => &expr.attrs,
            syn::Stmt::Expr(syn::Expr::MethodCall(expr), _) => &expr.attrs,
            syn::Stmt::Expr(syn::Expr::Macro(expr), _) => &expr.attrs,
            _ => &[],
        };
        if !is_test_only(attrs) {
            visit::visit_stmt(self, stmt);
        }
    }

    /// A test-only `cfg` that reaches this point sits on a construct the guard does not skip.
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if is_test_only(std::slice::from_ref(attr)) {
            let line = attr.span().start().line;
            self.unsupported.push(format!("{}:{line}: test-only cfg on a construct the guard cannot skip", self.label));
        }
        visit::visit_attribute(self, attr);
    }

    fn visit_meta_list(&mut self, list: &'ast syn::MetaList) {
        self.record_tokens(&list.tokens);
        visit::visit_meta_list(self, list);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.record_tokens(&mac.tokens);
        visit::visit_macro(self, mac);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        self.record(lit.value().as_bytes(), lit.span());
    }

    fn visit_lit_byte_str(&mut self, lit: &'ast syn::LitByteStr) {
        self.record(&lit.value(), lit.span());
    }
}

/// Parses one file. Returns its external module declarations; records its status-literal lines.
fn scan_status_literals(label: &str, source: &str, scan: &mut StatusLiteralScan) -> Vec<ModDecl> {
    let file = match syn::parse_file(source) {
        Ok(file) => file,
        Err(error) => {
            scan.unsupported.push(format!("{label}: does not parse ({error}); the guard cannot check it"));
            return Vec::new();
        }
    };
    let mut visitor = StatusLiteralVisitor {
        label,
        lines: Vec::new(),
        inline_mods: Vec::new(),
        decls: Vec::new(),
        unsupported: Vec::new(),
    };
    visitor.visit_file(&file);
    visitor.lines.sort_unstable();
    visitor.lines.dedup();
    let source_lines: Vec<&str> = source.lines().collect();
    for line in visitor.lines {
        let text = source_lines.get(line - 1).map_or("", |text| text.trim()).to_string();
        scan.sites.push(StatusLiteralSite { path: label.to_string(), line, text });
    }
    scan.unsupported.extend(visitor.unsupported);
    visitor.decls
}

/// Walks the module tree from `lib.rs`. Files declared under a test-only `cfg`
/// are skipped with everything below them; any other file that the tree does
/// not reach fails the check.
fn scan_crate_status_literals(src: &Path) -> StatusLiteralScan {
    let mut scan = StatusLiteralScan::default();
    let rel =
        |path: &Path| path.strip_prefix(src).unwrap_or(path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let mut reached = std::collections::BTreeSet::new();
    let mut test_roots: Vec<PathBuf> = Vec::new();
    let mut pending = vec![src.join("lib.rs")];
    while let Some(file) = pending.pop() {
        let source = fs::read_to_string(&file).expect("read api source");
        reached.insert(file.clone());
        let decls = scan_status_literals(&rel(&file), &source, &mut scan);
        let is_mod_root = file.file_name().is_some_and(|name| name == "lib.rs" || name == "mod.rs");
        let base = if is_mod_root { file.parent().expect("parent").to_path_buf() } else { file.with_extension("") };
        for decl in decls {
            let stem = decl.segments.iter().fold(base.clone(), |dir, segment| dir.join(segment));
            if decl.test_only {
                test_roots.push(stem);
                continue;
            }
            let (flat, nested) = (stem.with_extension("rs"), stem.join("mod.rs"));
            match (flat.is_file(), nested.is_file()) {
                (true, false) => pending.push(flat),
                (false, true) => pending.push(nested),
                _ => scan.unsupported.push(format!("{}: cannot resolve module file for `{}`", rel(&file), rel(&stem))),
            }
        }
    }
    let mut all = Vec::new();
    collect_all_rust_files(src, &mut all);
    for file in all {
        let under_test_root = test_roots.iter().any(|root| file == root.with_extension("rs") || file.starts_with(root));
        if !reached.contains(&file) && !under_test_root {
            scan.unsupported.push(format!("{}: not reachable from lib.rs; the guard cannot classify it", rel(&file)));
        }
    }
    scan.sites.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    scan
}

fn collect_all_rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read api source dir") {
        let path = entry.expect("read api source entry").path();
        if path.is_dir() {
            collect_all_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Sites that no exception covers, and how many sites each exception covered.
fn unexempted_status_sites(
    sites: &[StatusLiteralSite],
    exceptions: &[(&str, &str, usize, &str)],
) -> (Vec<StatusLiteralSite>, Vec<usize>) {
    let mut seen = std::collections::HashMap::<(&str, &str), usize>::new();
    let mut used = vec![0usize; exceptions.len()];
    let mut violations = Vec::new();
    for site in sites {
        let occurrence =
            *seen.entry((site.path.as_str(), site.text.as_str())).and_modify(|count| *count += 1).or_insert(1);
        match exceptions
            .iter()
            .position(|(path, text, nth, _)| *path == site.path && *text == site.text && *nth == occurrence)
        {
            Some(index) => used[index] += 1,
            None => violations.push(site.clone()),
        }
    }
    (violations, used)
}

fn fixture_lines(source: &str) -> (Vec<usize>, Vec<String>) {
    let mut scan = StatusLiteralScan::default();
    scan_status_literals("fixture.rs", source, &mut scan);
    (scan.sites.iter().map(|site| site.line).collect(), scan.unsupported)
}

#[test]
fn status_literal_scan_finds_literals_in_every_production_position() {
    let fixture = r###"
#[cfg(test)]
mod tests {
    const OPEN: &str = "{ { {";
    fn helper() -> &'static str { "working" }
}
fn after_test_module(status: &str) -> bool { status == "working" }
fn split_matches(status: &str) -> bool {
    matches!(
        status,
        "completed"
    )
}
fn in_format(id: u32) -> String { format!("{}-{}", id, "failed") }
fn in_tracing() { tracing::info!(state = "blocked", "moved"); }
fn in_contains(statuses: &[&str]) -> bool { statuses.contains(&"queued") }
const CONSTANT: &str = "busy";
fn raw() -> &'static str { r#"offline"# }
fn bytes() -> &'static [u8] { b"backlog" }
const SQL: &str = "UPDATE orchestration_tasks SET status = 'canceled' WHERE status = 'queued'";
const RAW_SQL: &str = r#"
    UPDATE participants SET status = 'offline' WHERE status = 'available'
"#;
fn longer_word() -> &'static str { "workingset" }
fn enum_match(status: TaskStatus) -> bool { matches!(status, TaskStatus::Working | TaskStatus::Queued) }
// A comment may say "working".
#[cfg(test)]
fn test_only_fn() -> &'static str { "canceled" }
#[cfg(any(test, feature = "test-support"))]
const TEST_SUPPORT: &str = "available";
#[cfg(not(test))]
const PRODUCTION_ONLY: &str = "available";
fn test_only_statements(flag: bool) {
    #[cfg(test)]
    if flag { let _ = "queued"; }
    #[cfg(test)]
    unreachable!("working");
    #[cfg(test)]
    let _skipped = "busy";
}
"###;
    let (lines, unsupported) = fixture_lines(fixture);
    assert!(unsupported.is_empty(), "{unsupported:?}");
    assert_eq!(lines, vec![7, 11, 14, 15, 16, 17, 18, 19, 32]);
}

#[test]
fn status_literal_scan_fails_loudly_on_what_it_cannot_check() {
    let (_, unsupported) = fixture_lines("fn broken( { \"working\"");
    assert_eq!(unsupported.len(), 1, "an unparseable file must fail: {unsupported:?}");
    let (_, unsupported) = fixture_lines("struct S { #[cfg(test)] field: u8 }");
    assert_eq!(unsupported.len(), 1, "a test-only cfg the guard cannot skip must fail: {unsupported:?}");
}

#[test]
fn status_literal_exception_covers_exactly_one_line() {
    let site = |line| StatusLiteralSite { path: "x.rs".into(), line, text: "f(\"failed\")".into() };
    let sites = [site(1), site(2)];
    let (violations, used) = unexempted_status_sites(&sites, &[("x.rs", "f(\"failed\")", 1, "test")]);
    assert_eq!(violations, vec![site(2)]);
    assert_eq!(used, vec![1]);
}

#[test]
fn production_code_has_no_status_word_literals() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let scan = scan_crate_status_literals(&src);
    assert!(scan.unsupported.is_empty(), "the status-literal guard cannot check:\n{}", scan.unsupported.join("\n"));
    // An empty scan proves nothing: the exceptions must be found.
    assert!(scan.sites.len() >= OTHER_STATUS_VOCABULARIES.len(), "the scan found too few literals");

    let (sites, used) = unexempted_status_sites(&scan.sites, OTHER_STATUS_VOCABULARIES);
    let mut violations: Vec<String> =
        sites.iter().map(|site| format!("src/{}:{}: {}", site.path, site.line, site.text)).collect();
    for (index, (path, line, nth, _)) in OTHER_STATUS_VOCABULARIES.iter().enumerate() {
        if used[index] != 1 {
            violations.push(format!(
                "OTHER_STATUS_VOCABULARIES entry {index} matched {} lines, expected 1: src/{path} occurrence {nth}: {line}",
                used[index]
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "{} status-word string literal(s) or exception problem(s) in production code.\n\
         Rejected: a string or byte-string literal whose value is exactly one of {TASK_STATUS_LITERALS:?} or \
         {PARTICIPANT_STATUS_LITERALS:?}, anywhere in parsed production code, including macro and attribute arguments.\n\
         Use `TaskStatus::X` / `ParticipantStatus::X` (`.as_str()` for SQL binds and wire keys); read stored rows with \
         `stored_task_status` / `stored_participant_status` in src/domain/orchestration.rs.\n\
         A word from another vocabulary goes in OTHER_STATUS_VOCABULARIES with its exact line and occurrence.\n{}",
        violations.len(),
        violations.join("\n")
    );
}
