use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::repository_query_sites::{QuerySite, query_sites_in};
use super::repository_write_fingerprint::{fingerprint, production_module};

const INVENTORY: &str = include_str!("../fixtures/repository-scope-inventory.tsv");

fn repository_sources(root: &Path) -> BTreeMap<String, String> {
    fn collect(root: &Path, path: &Path, sources: &mut BTreeMap<String, String>) {
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                collect(root, &entry.unwrap().path(), sources);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(path).unwrap();
            let module = production_module(&source, &name).unwrap();
            if !module.attrs.iter().any(super::is_test_only_cfg) {
                sources.insert(name, source);
            }
        }
    }

    let mut sources = BTreeMap::new();
    collect(root, root, &mut sources);
    sources
}

pub(super) fn verify(sources: &BTreeMap<String, String>, inventory: &str) -> Result<(), String> {
    let mut records: BTreeMap<_, _> = inventory
        .lines()
        .map(|row| row.split_once('\t').ok_or_else(|| format!("invalid inventory row: {row}")))
        .collect::<Result<_, _>>()?;
    if records.keys().copied().ne(inventory.lines().map(|row| row.split_once('\t').unwrap().0)) {
        return Err("inventory keys must be unique and sorted".into());
    }
    for (name, source) in sources {
        let module = production_module(source, name)?;
        let digest = fingerprint(&module);
        let reviewed = records.remove(name.as_str()).ok_or_else(|| format!("missing module: {name}"))?;
        if reviewed != digest {
            return Err(format!("production module changed: {name}\t{digest}"));
        }

        let sites = query_sites_in(name, &module).map_err(|error| format!("{name}: {error}"))?;
        let mut plugin_write_owners = BTreeSet::new();
        for (site, query) in &sites {
            if name == "plugin.rs" && query.operation != "SELECT" && !plugin_write_owners.insert(&query.owner) {
                return Err(format!("multiple plugin writes in {}", query.owner));
            }
            let key = format!("{name}::{site}");
            let record = records.remove(key.as_str()).ok_or_else(|| format!("missing query site: {key}"))?;
            verify_record(name, &key, query, record)?;
        }
    }
    if let Some((key, _)) = records.first_key_value() {
        return Err(format!("unknown inventory key: {key}"));
    }
    Ok(())
}

fn verify_record(module: &str, key: &str, query: &QuerySite, record: &str) -> Result<(), String> {
    let fields: Vec<_> = record.split('\t').collect();
    let [operation, table, digest, disposition, reason] = fields.as_slice() else {
        return Err(format!("invalid query record: {key}"));
    };
    if (*operation, *table) != (query.operation, query.table.as_str()) {
        return Err(format!("SQL operation or target changed: {key}"));
    }
    let valid_disposition = match query.operation {
        "SELECT" if module == "plugin.rs" => !query.transaction_control && *disposition == "read",
        "INSERT" if module == "plugin.rs" => *disposition == "plain-insert",
        "UPDATE" | "DELETE" | "INSERT ON CONFLICT DO UPDATE" if module == "plugin.rs" => {
            *disposition == "tenant-scoped"
        }
        "DELETE" | "UPDATE" | "INSERT ON CONFLICT DO UPDATE" if module == "retention.rs" => *disposition == "lifecycle",
        _ if matches!(module, "plugin.rs" | "retention.rs") => false,
        "SELECT" if query.transaction_control => *disposition == "transaction",
        "SELECT" => matches!(*disposition, "read" | "test-support-read"),
        "EXPLAIN SELECT" => *disposition == "read",
        "SAVEPOINT" | "RELEASE SAVEPOINT" | "ROLLBACK TO SAVEPOINT" | "SET TRANSACTION" => {
            *disposition == "transaction"
        }
        "REFRESH MATERIALIZED VIEW" => *disposition == "lifecycle",
        "INSERT" => {
            matches!(*disposition, "creation" | "repository-prechecked-creation" | "caller-authorized-creation")
        }
        "INSERT ON CONFLICT DO NOTHING" => matches!(*disposition, "creation" | "caller-authorized-creation"),
        "INSERT ON CONFLICT DO UPDATE" if *disposition == "parent-checked" => true,
        "UPDATE" | "DELETE" | "INSERT ON CONFLICT DO UPDATE" => matches!(
            *disposition,
            "tenant-scoped"
                | "actor-membership"
                | "caller-authorized"
                | "raw-organization"
                | "account"
                | "pre-auth"
                | "identity-sync"
                | "lifecycle"
                | "provider-snapshot"
        ),
        _ => false,
    };
    if !valid_disposition || reason.trim().is_empty() {
        return Err(format!("invalid query disposition: {key}"));
    }
    if *digest != query.digest {
        return Err(format!("query owner changed: {key}\t{}", query.digest));
    }
    Ok(())
}

pub(super) fn module_fixture(name: &str, source: &str) -> (BTreeMap<String, String>, String) {
    let rows = INVENTORY.lines().filter(|row| row.starts_with(name)).collect::<Vec<_>>().join("\n");
    (BTreeMap::from([(name.to_owned(), source.to_owned())]), rows)
}

pub(super) fn refresh_fixture_module(name: &str, source: &str, inventory: &str) -> String {
    let (module, rows) = inventory.split_once('\n').unwrap();
    assert_eq!(module.split_once('\t').unwrap().0, name);
    let digest = fingerprint(&production_module(source, name).unwrap());
    format!("{name}\t{digest}\n{rows}")
}

fn sources() -> BTreeMap<String, String> {
    repository_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/repositories"))
}

#[test]
fn repository_scope_inventory_matches_reviewed_query_sites() {
    verify(&sources(), INVENTORY).unwrap();
}

#[test]
fn repository_scope_inventory_requires_review_for_production_modules() {
    let mut discovered = sources();
    let plugin = discovered.remove("plugin.rs").unwrap();
    assert_eq!(verify(&discovered, INVENTORY).unwrap_err(), "unknown inventory key: plugin.rs");
    discovered.insert("plugin.rs".into(), plugin);
    assert!(discovered.remove("context_envelope.rs").is_some());
    assert_eq!(verify(&discovered, INVENTORY).unwrap_err(), "unknown inventory key: context_envelope.rs");
    discovered.insert("new_repository_test.rs".into(), "fn ordinary_repository_method() {}".into());
    assert_eq!(verify(&discovered, INVENTORY).unwrap_err(), "missing module: new_repository_test.rs");
}

#[test]
fn repository_scope_inventory_classifies_reviewed_literal_sql() {
    for (sql, operation, table, control) in [
        ("EXPLAIN SELECT id FROM sample", "EXPLAIN SELECT", "-", false),
        ("SELECT pg_try_advisory_lock($1)", "SELECT", "-", true),
        ("SELECT id FROM sample FOR UPDATE", "SELECT", "-", false),
        ("WITH q AS (SELECT '(' AS label) SELECT label FROM q", "SELECT", "-", false),
        (
            "WITH inserted AS (INSERT INTO sample (id) VALUES ($1) ON CONFLICT DO NOTHING RETURNING id)
             SELECT id FROM inserted",
            "INSERT ON CONFLICT DO NOTHING",
            "sample",
            false,
        ),
        (
            "WITH due AS (SELECT id FROM sample FOR UPDATE SKIP LOCKED)
             UPDATE sample SET pending = false WHERE id IN (SELECT id FROM due)",
            "UPDATE",
            "sample",
            false,
        ),
    ] {
        let module = syn::parse_file(&format!("fn owner() {{ sqlx::query({sql:?}); }}")).unwrap();
        let sites = query_sites_in("", &module).unwrap();
        let query = &sites["owner#1"];
        assert_eq!((query.operation, query.table.as_str(), query.transaction_control), (operation, table, control));
    }

    for (expression, diagnostic) in [
        (r#"sqlx::query("WITH unreviewed AS (SELECT 1) SELECT * FROM unreviewed")"#, "unsupported SQL statement"),
        (r#"sqlx::query("WITH q AS (VALUES (1)) SELECT * FROM q")"#, "unsupported SQL statement"),
        (r#"sqlx::query("EXPLAIN (ANALYZE false) SELECT 1")"#, "unsupported SQL statement"),
        (r#"sqlx::query(format!("SELECT {}", 1))"#, "unsupported SQLx construction"),
    ] {
        let module = syn::parse_file(&format!("fn owner() {{ {expression}; }}")).unwrap();
        let error = query_sites_in("", &module).err().unwrap();
        assert!(error.contains(diagnostic), "{expression}: {error}");
    }
}

#[test]
fn repository_scope_inventory_detects_drift_with_renewed_module_digest() {
    let name = "workspace.rs";
    let mut sources = sources();
    sources.retain(|path, _| path == name);
    let reviewed = INVENTORY.lines().filter(|row| row.starts_with(name)).collect::<Vec<_>>().join("\n") + "\n";
    let source = &sources[name];
    let digest = fingerprint(&production_module(source, name).unwrap());
    for (before, after, diagnostic) in [
        (
            "        Self { pool }",
            "        sqlx::query(\"DELETE FROM workspaces WHERE false\"); Self { pool }",
            "missing query site",
        ),
        ("sqlx::query(\n", "some_other_call(\n", "unknown inventory key"),
        (".bind(name)", ".bind(name.trim())", "query owner changed"),
        ("UPDATE workspaces SET name", "UPDATE public.workspaces SET name", "SQL operation or target changed"),
        ("WHERE id = $1 AND organization_id = $2", "WHERE id = $2 AND organization_id = $1", "query owner changed"),
        ("sqlx::query(\n", "sqlx::query!(\n", "unsupported SQLx construction"),
        ("sqlx::query(\n", "sqlx::query(SQL,\n", "unsupported SQLx construction"),
        ("sqlx::query(\n", "sqlx::raw_sql(\n", "unsupported SQLx construction"),
        ("sqlx::query(\n", "self.pool.execute(\n", "unsupported SQLx construction"),
        ("use sqlx::PgPool;", "use sqlx::{PgPool, query as q};", "unsupported SQLx construction"),
        (
            "UPDATE workspaces SET name",
            "TRUNCATE workspaces; UPDATE workspaces SET name",
            "unsupported multiple-statement SQL",
        ),
        (
            "UPDATE workspaces SET name",
            "WITH hidden AS (DELETE FROM workspaces) UPDATE workspaces SET name",
            "unsupported SQL statement",
        ),
    ] {
        let changed = source.replacen(before, after, 1);
        assert_ne!(&changed, source, "{before}");
        let updated_digest = fingerprint(&production_module(&changed, name).unwrap());
        let inventory = reviewed.replace(&format!("{name}\t{digest}"), &format!("{name}\t{updated_digest}"));
        let mut modified_sources = sources.clone();
        modified_sources.insert(name.to_owned(), changed);
        let error = verify(&modified_sources, &inventory).unwrap_err();
        assert!(error.contains(diagnostic), "{before}: {error}");
    }

    let mut modified_sources = sources.clone();
    modified_sources.insert(name.to_owned(), source.replacen("Self { pool }", "inspect_pool(&pool); Self { pool }", 1));
    assert!(verify(&modified_sources, &reviewed).unwrap_err().contains("production module changed"));

    let row = reviewed.lines().find(|line| line.starts_with("workspace.rs::WorkspaceRepository::delete#1\t")).unwrap();
    let (key, rest) = row.split_once('\t').unwrap();
    let changed = reviewed.replace(&format!("{row}\n"), "");
    assert!(verify(&sources, &changed).unwrap_err().contains("missing query site"));
    let changed = reviewed.replace(row, &format!("{row}\n{row}"));
    assert!(verify(&sources, &changed).unwrap_err().contains("unique and sorted"));
    let changed = reviewed.replace(row, &format!("{row}\n{key}0\t{rest}"));
    assert!(verify(&sources, &changed).unwrap_err().contains("unknown inventory key"));
}

#[test]
fn repository_scope_inventory_requires_review_for_new_compositions() {
    let source_files = sources();
    for (name, added_owner) in [
        ("admin.rs", r#"fn extra_read() { QueryBuilder::new("SELECT 1"); }"#),
        ("admin.rs", r#"fn extra_read() { format!("{}", QueryBuilder::new("SELECT 1")); }"#),
        ("admin.rs", r#"fn extra_read() { use {sqlx::query as read}; read("SELECT 1"); }"#),
        ("agent/mod.rs", r#"fn extra_read() { let query = format!("SELECT {}", 1); sqlx::query(&query); }"#),
        ("usage_analytics.rs", r#"fn extra_read(repo: &UsageAnalyticsRepository) { repo.items("true", "item_id"); }"#),
    ] {
        let source = &source_files[name];
        let changed = format!("{source}\n{added_owner}\n");
        let module = production_module(&changed, name).unwrap();
        let error = query_sites_in(name, &module).err().unwrap();
        assert!(error.contains("extra_read") && error.contains("unsupported SQLx construction"), "{name}: {error}");
    }
}

#[test]
fn repository_scope_inventory_detects_composition_drift_with_renewed_module_digest() {
    let source_files = sources();
    for (name, before, after, key) in [
        (
            "credential/api_key.rs",
            "LIST_ACTIVE_API_KEYS_SQL: &str = r#\"SELECT *",
            "LIST_ACTIVE_API_KEYS_SQL: &str = r#\"SELECT api_keys.*",
            "ApiKeyRepository::list#1",
        ),
        (
            "admin.rs",
            "AdminAgentSort::Name => \"a.name\"",
            "AdminAgentSort::Name => \"(a.name)\"",
            "AdminRepository::list_agents#1",
        ),
        (
            "admin.rs",
            "builder.push(\"a.status = \");",
            "builder.push(\"(a.status) = \");",
            "AdminRepository::count_agents#1",
        ),
        (
            "orchestration/task_comment.rs",
            "AS author_name",
            "AS \"author_name\"",
            "TaskCommentRepository::find_with_author#1",
        ),
        (
            "usage_analytics.rs",
            "last_used_at ASC, applied_count DESC",
            "(last_used_at) ASC, applied_count DESC",
            "UsageAnalyticsRepository::items#1",
        ),
        (
            "project_clone.rs",
            "\"id = $1 AND status = $7\"",
            "\"id = $1 AND (status = $7)\"",
            "ProjectCloneRepository::finalize_ready_tx#1",
        ),
    ] {
        let mut selected = source_files.clone();
        selected.retain(|file, _| file == name);
        let original = &selected[name];
        let changed = original.replacen(before, after, 1);
        assert_ne!(&changed, original, "{name}");
        let new_digest = fingerprint(&production_module(&changed, name).unwrap());
        let inventory =
            INVENTORY
                .lines()
                .filter(|row| row.starts_with(name))
                .map(|row| {
                    if row.split_once('\t').unwrap().0 == name {
                        format!("{name}\t{new_digest}")
                    } else {
                        row.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        selected.insert(name.to_owned(), changed);
        let error = verify(&selected, &inventory).unwrap_err();
        assert!(error.starts_with(&format!("query owner changed: {name}::{key}\t")), "{error}");
    }
}

#[test]
fn repository_scope_inventory_requires_every_quarantine_target() {
    let name = "orchestration/mod.rs";
    let mut selected = sources();
    selected.retain(|file, _| file == name);
    let omitted = "orchestration/mod.rs::OrchestrationTaskRepository::invalidate_active_work_for_quarantine_in_tx#1.2";
    let reviewed = INVENTORY.lines().filter(|row| row.starts_with(name)).collect::<Vec<_>>();
    let secondary = reviewed.iter().find(|row| row.split_once('\t').unwrap().0 == omitted).unwrap();
    let incomplete = reviewed.iter().filter(|row| *row != secondary).copied().collect::<Vec<_>>().join("\n");
    assert_eq!(verify(&selected, &incomplete).unwrap_err(), format!("missing query site: {omitted}"));

    let source = &selected[name];
    let begin = source.find(", closed_runs AS (").unwrap();
    let end = begin + source[begin..].find("\nDELETE FROM orchestration_outbox").unwrap();
    let mut changed = source.clone();
    changed.replace_range(begin..end, "");
    let new_digest = fingerprint(&production_module(&changed, name).unwrap());
    selected.insert(name.to_owned(), changed);
    let mut revised = reviewed;
    let module_row = format!("{name}\t{new_digest}");
    revised[0] = &module_row;
    let error = verify(&selected, &revised.join("\n")).unwrap_err();
    assert!(error.contains("invalidate_active_work_for_quarantine_in_tx#1: unsupported SQL statement"), "{error}");
}
