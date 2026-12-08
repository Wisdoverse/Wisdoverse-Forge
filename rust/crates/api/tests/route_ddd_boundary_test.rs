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
// Everything under `src/` is scanned unless it is provably test code. Every
// string and byte-string literal token of every `.rs` file is checked, whatever
// syntax position it sits in. A literal whose value is exactly a task or
// participant status word is a hit. Only two things are subtracted: items and
// statements marked `cfg(test)` or `cfg(all(.., test, ..))`, and files reachable
// only through a test-only external `mod` declaration. SQL text and messages are
// longer strings, so they never match.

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
    /// An external `mod` whose file is missing, or exists as both `x.rs` and `x/mod.rs`.
    ModuleFile {
        path: String,
        module: String,
    },
    PathAttribute {
        path: String,
        line: usize,
    },
    Include {
        path: String,
        line: usize,
    },
}

fn is_status_word(value: &[u8]) -> bool {
    TASK_STATUS_LITERALS.iter().chain(&PARTICIPANT_STATUS_LITERALS).any(|word| word.as_bytes() == value)
}

/// Exactly `cfg(test)` or `cfg(all(..))` with a bare `test` operand.
fn is_test_only_cfg(attr: &syn::Attribute) -> bool {
    if !attr.path().is_ident("cfg") {
        return false;
    }
    match attr.parse_args::<syn::Meta>() {
        Ok(syn::Meta::Path(path)) => path.is_ident("test"),
        Ok(syn::Meta::List(list)) if list.path.is_ident("all") => list
            .parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .is_ok_and(|args| args.iter().any(|arg| matches!(arg, syn::Meta::Path(path) if path.is_ident("test")))),
        _ => false,
    }
}

/// Whether a node's printed tokens start with a test-only `cfg` among its outer attributes.
fn starts_with_test_only_cfg(node: &impl quote::ToTokens) -> bool {
    let mut tokens = node.to_token_stream().into_iter();
    while let Some(proc_macro2::TokenTree::Punct(pound)) = tokens.next() {
        let Some(group @ proc_macro2::TokenTree::Group(_)) = tokens.next() else { break };
        if pound.as_char() != '#' {
            break;
        }
        let attribute: proc_macro2::TokenStream = [proc_macro2::TokenTree::Punct(pound), group].into_iter().collect();
        if syn::parse::Parser::parse2(syn::Attribute::parse_outer, attribute)
            .is_ok_and(|attrs| attrs.iter().any(is_test_only_cfg))
        {
            return true;
        }
    }
    false
}

/// An external `mod name;` declaration: the inline modules around it, then its name.
struct ModDecl {
    segments: Vec<String>,
    test_only: bool,
}

/// Collects test-only source ranges and external module declarations of one file.
#[derive(Default)]
struct TestRangeVisitor {
    ranges: Vec<(proc_macro2::LineColumn, proc_macro2::LineColumn)>,
    inline_mods: Vec<String>,
    decls: Vec<ModDecl>,
    test_depth: usize,
}

impl TestRangeVisitor {
    /// Records `node` as test-only when it carries a test-only cfg, then visits it.
    fn enter<N: quote::ToTokens>(&mut self, node: &N, visit_children: impl FnOnce(&mut Self)) {
        let test_only = starts_with_test_only_cfg(node);
        if test_only {
            let span = node.span();
            self.ranges.push((span.start(), span.end()));
            self.test_depth += 1;
        }
        visit_children(self);
        if test_only {
            self.test_depth -= 1;
        }
    }
}

impl<'ast> Visit<'ast> for TestRangeVisitor {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        self.enter(item, |this| match item {
            syn::Item::Mod(module) if module.content.is_none() => {
                let mut segments = this.inline_mods.clone();
                segments.push(module.ident.to_string());
                this.decls.push(ModDecl { segments, test_only: this.test_depth > 0 });
            }
            syn::Item::Mod(module) => {
                this.inline_mods.push(module.ident.to_string());
                visit::visit_item(this, item);
                this.inline_mods.pop();
            }
            _ => visit::visit_item(this, item),
        });
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        self.enter(item, |this| visit::visit_impl_item(this, item));
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        self.enter(item, |this| visit::visit_trait_item(this, item));
    }

    fn visit_foreign_item(&mut self, item: &'ast syn::ForeignItem) {
        self.enter(item, |this| visit::visit_foreign_item(this, item));
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        self.enter(stmt, |this| visit::visit_stmt(this, stmt));
    }
}

/// Status-word literals, `path` attributes and `include!` calls in one token stream.
fn scan_tokens(
    tokens: proc_macro2::TokenStream,
    path: &str,
    findings: &mut Vec<StatusGuardFinding>,
    hits: &mut Vec<proc_macro2::LineColumn>,
) {
    let trees: Vec<proc_macro2::TokenTree> = tokens.into_iter().collect();
    for (index, tree) in trees.iter().enumerate() {
        let next = trees.get(index + 1);
        match tree {
            proc_macro2::TokenTree::Group(group) => {
                // `#[ ... path = ... ]`, also inside `cfg_attr(..)`.
                let is_attribute = index > 0
                    && matches!(&trees[index - 1], proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '#')
                    && group.delimiter() == proc_macro2::Delimiter::Bracket;
                if is_attribute && has_path_assignment(group.stream()) {
                    findings.push(StatusGuardFinding::PathAttribute {
                        path: path.to_string(),
                        line: group.span().start().line,
                    });
                }
                scan_tokens(group.stream(), path, findings, hits);
            }
            proc_macro2::TokenTree::Ident(ident) if ident == "include" => {
                if matches!(next, Some(proc_macro2::TokenTree::Punct(punct)) if punct.as_char() == '!') {
                    findings
                        .push(StatusGuardFinding::Include { path: path.to_string(), line: ident.span().start().line });
                }
            }
            proc_macro2::TokenTree::Literal(literal) => {
                let start = literal.span().start();
                let value = match syn::Lit::new(literal.clone()) {
                    syn::Lit::Str(value) => value.value().into_bytes(),
                    syn::Lit::ByteStr(value) => value.value(),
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

fn has_path_assignment(tokens: proc_macro2::TokenStream) -> bool {
    let trees: Vec<proc_macro2::TokenTree> = tokens.into_iter().collect();
    trees.iter().enumerate().any(|(index, tree)| match tree {
        proc_macro2::TokenTree::Ident(ident) => {
            ident == "path"
                && matches!(trees.get(index + 1), Some(proc_macro2::TokenTree::Punct(punct)) if punct.as_char() == '=')
        }
        proc_macro2::TokenTree::Group(group) => has_path_assignment(group.stream()),
        _ => false,
    })
}

/// Scans every `.rs` file under `src`. Returns all findings, hits sorted by path and position.
fn scan_status_tree(src: &Path) -> Vec<StatusGuardFinding> {
    let rel =
        |path: &Path| path.strip_prefix(src).unwrap_or(path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let mut files = Vec::new();
    collect_all_rust_files(src, &mut files);
    files.sort();

    let mut findings = Vec::new();
    let mut file_hits = Vec::new();
    // (declaring file, resolved child file, test-only declaration)
    let mut edges: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    for file in &files {
        let label = rel(file);
        let source = fs::read_to_string(file).expect("read api source");
        let (Ok(parsed), Ok(tokens)) = (syn::parse_file(&source), source.parse::<proc_macro2::TokenStream>()) else {
            findings.push(StatusGuardFinding::Unparseable { path: label });
            continue;
        };
        let mut visitor = TestRangeVisitor::default();
        visitor.visit_file(&parsed);

        let mut hits = Vec::new();
        scan_tokens(tokens, &label, &mut findings, &mut hits);
        let in_test_range = |at: &proc_macro2::LineColumn| {
            visitor.ranges.iter().any(|(start, end)| {
                (start.line, start.column) <= (at.line, at.column) && (at.line, at.column) < (end.line, end.column)
            })
        };
        let lines: Vec<&str> = source.lines().collect();
        hits.retain(|at| !in_test_range(at));
        file_hits.push((
            file.clone(),
            hits.into_iter()
                .map(|at| (at, lines.get(at.line - 1).map_or("", |line| line.trim()).to_string()))
                .collect::<Vec<_>>(),
        ));

        let is_mod_root =
            file.file_name().is_some_and(|name| name == "lib.rs" || name == "main.rs" || name == "mod.rs");
        let base = if is_mod_root { file.parent().expect("parent").to_path_buf() } else { file.with_extension("") };
        for decl in visitor.decls {
            let stem = decl.segments.iter().fold(base.clone(), |dir, segment| dir.join(segment));
            let (flat, nested) = (stem.with_extension("rs"), stem.join("mod.rs"));
            match (flat.is_file(), nested.is_file()) {
                (true, false) => edges.push((file.clone(), flat, decl.test_only)),
                (false, true) => edges.push((file.clone(), nested, decl.test_only)),
                _ => findings.push(StatusGuardFinding::ModuleFile { path: label.clone(), module: rel(&stem) }),
            }
        }
    }

    // Test-only files: targets of test-only declarations, then everything they declare.
    let mut exempt: std::collections::BTreeSet<PathBuf> =
        edges.iter().filter(|(_, _, test_only)| *test_only).map(|(_, child, _)| child.clone()).collect();
    loop {
        let more: Vec<PathBuf> = edges
            .iter()
            .filter(|(parent, child, _)| exempt.contains(parent) && !exempt.contains(child))
            .map(|(_, child, _)| child.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        exempt.extend(more);
    }

    for (file, hits) in file_hits {
        if exempt.contains(&file) {
            continue;
        }
        for (at, text) in hits {
            findings.push(StatusGuardFinding::Hit { path: rel(&file), line: at.line, column: at.column + 1, text });
        }
    }
    findings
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

fn hit_lines(findings: &[StatusGuardFinding]) -> Vec<(String, usize)> {
    findings
        .iter()
        .map(|finding| match finding {
            StatusGuardFinding::Hit { path, line, .. } => (path.clone(), *line),
            other => panic!("unexpected finding {other:?}"),
        })
        .collect()
}

#[test]
fn status_guard_scans_everything_except_provable_test_code() {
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
#[cfg(all(test, unix))]
const SKIPPED_UNIX: &str = "blocked";
pub fn statements() {
    #[cfg(test)]
    let _skipped = "canceled";
    #[cfg(test)]
    unreachable!("completed");
}
pub fn in_macro(id: u32) -> String { format!("{}{}", id, "backlog") }
pub const RAW: &str = r#"queued"#;
pub const BYTES: &[u8] = b"working";
pub const SQL: &str = "UPDATE t SET status = 'queued' WHERE status = 'working'";
#[cfg(test)]
mod t;
"###;
    let findings = scan_fixture(
        "positions",
        &[
            ("lib.rs", lib),
            ("documented.rs", ""),
            ("t.rs", "mod deeper;\nconst X: &str = \"failed\";\n"),
            ("t/deeper.rs", "const Y: &str = \"failed\";\n"),
            ("t/stray.rs", "const Z: &str = \"busy\";\n"),
            ("orphan.rs", "const O: &str = \"offline\";\n"),
        ],
    );
    let expected = [
        ("lib.rs", 5),
        ("lib.rs", 6),
        ("lib.rs", 8),
        ("lib.rs", 10),
        ("lib.rs", 12),
        ("lib.rs", 23),
        ("lib.rs", 24),
        ("lib.rs", 25),
        ("orphan.rs", 1),
        ("t/stray.rs", 1),
    ];
    assert_eq!(hit_lines(&findings), expected.map(|(path, line)| (path.to_string(), line)));
}

#[test]
fn status_guard_reports_each_failure_cause() {
    let path = |line| StatusGuardFinding::PathAttribute { path: "lib.rs".into(), line };
    assert_eq!(
        scan_fixture(
            "path",
            &[
                ("lib.rs", "#[path = \"a.rs\"]\nmod a;\n#[cfg_attr(test, path = \"b.rs\")]\nmod b;\n"),
                ("a.rs", ""),
                ("b.rs", "")
            ]
        ),
        vec![path(1), path(3)]
    );
    assert_eq!(
        scan_fixture("include", &[("lib.rs", "include!(\"other.rs\");\n"), ("other.rs", "")]),
        vec![StatusGuardFinding::Include { path: "lib.rs".into(), line: 1 }]
    );
    assert_eq!(
        scan_fixture("parse", &[("lib.rs", "fn broken( {\n")]),
        vec![StatusGuardFinding::Unparseable { path: "lib.rs".into() }]
    );
    assert_eq!(
        scan_fixture("ambiguous", &[("lib.rs", "#[cfg(test)]\nmod x;\nmod y;\n"), ("x.rs", ""), ("x/mod.rs", "")]),
        vec![
            StatusGuardFinding::ModuleFile { path: "lib.rs".into(), module: "x".into() },
            StatusGuardFinding::ModuleFile { path: "lib.rs".into(), module: "y".into() },
        ]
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
    let findings = scan_status_tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    // An empty scan proves nothing: the exceptions must be found.
    assert!(findings.len() >= OTHER_STATUS_VOCABULARIES.len(), "the scan found too few literals");
    let failures = status_guard_failures(&findings, OTHER_STATUS_VOCABULARIES);
    assert!(
        failures.is_empty(),
        "{} status-literal guard failure(s).\n\
         Rejected: a string or byte-string literal whose value is exactly one of {TASK_STATUS_LITERALS:?} or \
         {PARTICIPANT_STATUS_LITERALS:?}, in any `.rs` file under src/ outside `cfg(test)` code and test-only modules.\n\
         Use `TaskStatus::X` / `ParticipantStatus::X` (`.as_str()` for SQL binds and wire keys).\n\
         A word from another vocabulary goes in OTHER_STATUS_VOCABULARIES with its exact line and occurrence.\n{}",
        failures.len(),
        failures.join("\n")
    );
}
