use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::repository_query_sites::{QuerySite, query_sites};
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
    for path in ["identity", "resource", "project.rs", "workspace.rs"] {
        collect(root, &root.join(path), &mut sources);
    }
    sources
}

fn verify(sources: &BTreeMap<String, String>, inventory: &str) -> Result<(), String> {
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

        for (site, query) in query_sites(&module).map_err(|error| format!("{name}: {error}"))? {
            let key = format!("{name}::{site}");
            let record = records.remove(key.as_str()).ok_or_else(|| format!("missing query site: {key}"))?;
            verify_record(&key, &query, record)?;
        }
    }
    if let Some((key, _)) = records.first_key_value() {
        return Err(format!("unknown inventory key: {key}"));
    }
    Ok(())
}

fn verify_record(key: &str, query: &QuerySite, record: &str) -> Result<(), String> {
    let fields: Vec<_> = record.split('\t').collect();
    let [operation, table, digest, disposition, reason] = fields.as_slice() else {
        return Err(format!("invalid query record: {key}"));
    };
    if (*operation, *table) != (query.operation, query.table.as_str()) {
        return Err(format!("SQL operation or target changed: {key}"));
    }
    let valid_disposition = match query.operation {
        "SELECT" => matches!(*disposition, "read" | "test-support-read"),
        "SAVEPOINT" | "RELEASE SAVEPOINT" | "ROLLBACK TO SAVEPOINT" => *disposition == "transaction",
        "INSERT" => {
            matches!(*disposition, "creation" | "repository-prechecked-creation" | "caller-authorized-creation")
        }
        "INSERT ON CONFLICT DO NOTHING" => *disposition == "caller-authorized-creation",
        _ => matches!(*disposition, "tenant-scoped" | "actor-membership" | "caller-authorized"),
    };
    if !valid_disposition || reason.trim().is_empty() {
        return Err(format!("invalid query disposition: {key}"));
    }
    if *digest != query.digest {
        return Err(format!("query owner changed: {key}\t{}", query.digest));
    }
    Ok(())
}

fn sources() -> BTreeMap<String, String> {
    repository_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/repositories"))
}

#[test]
fn repository_scope_inventory_matches_reviewed_query_sites() {
    verify(&sources(), INVENTORY).unwrap();
}

#[test]
fn repository_scope_inventory_detects_drift_with_renewed_module_digest() {
    let sources = sources();
    let name = "workspace.rs";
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
        let inventory = INVENTORY.replace(&format!("{name}\t{digest}"), &format!("{name}\t{updated_digest}"));
        let mut modified_sources = sources.clone();
        modified_sources.insert(name.to_owned(), changed);
        let error = verify(&modified_sources, &inventory).unwrap_err();
        assert!(error.contains(diagnostic), "{before}: {error}");
    }

    let mut modified_sources = sources.clone();
    modified_sources.insert(name.to_owned(), source.replacen("Self { pool }", "inspect_pool(&pool); Self { pool }", 1));
    assert!(verify(&modified_sources, INVENTORY).unwrap_err().contains("production module changed"));

    let row = INVENTORY.lines().find(|line| line.starts_with("workspace.rs::WorkspaceRepository::delete#1\t")).unwrap();
    let (key, rest) = row.split_once('\t').unwrap();
    let changed = INVENTORY.replace(&format!("{row}\n"), "");
    assert!(verify(&sources, &changed).unwrap_err().contains("missing query site"));
    let changed = INVENTORY.replace(row, &format!("{row}\n{row}"));
    assert!(verify(&sources, &changed).unwrap_err().contains("unique and sorted"));
    let changed = INVENTORY.replace(row, &format!("{row}\n{key}0\t{rest}"));
    assert!(verify(&sources, &changed).unwrap_err().contains("unknown inventory key"));
}
