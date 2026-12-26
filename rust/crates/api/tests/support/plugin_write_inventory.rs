use std::collections::BTreeMap;

use syn::File;

use super::repository_query_sites::{QuerySite, query_sites};
use super::repository_write_fingerprint::{fingerprint, production_module};

const SOURCE: &str = include_str!("../../src/repositories/plugin.rs");
const INVENTORY: &str = include_str!("../fixtures/plugin-write-inventory.tsv");

fn write_sites(module: &File) -> Result<BTreeMap<String, (QuerySite, &'static str)>, String> {
    let mut writes = BTreeMap::new();
    for (_, query) in query_sites(module)? {
        let class = match query.operation {
            "SELECT" => continue,
            "INSERT" => "plain-insert",
            "UPDATE" | "DELETE" | "INSERT ON CONFLICT DO UPDATE" => "tenant-scoped",
            operation => return Err(format!("unsupported plugin query operation: {operation}")),
        };
        let owner = query.owner.clone();
        if writes.insert(owner.clone(), (query, class)).is_some() {
            return Err(format!("multiple plugin writes in {owner}"));
        }
    }
    Ok(writes)
}

fn verify(source: &str, inventory: &str) -> Result<(), String> {
    let module = production_module(source, "plugin.rs")?;
    let Some((reviewed, rows)) = inventory.split_once('\n') else {
        return Err("expected plugin module and inventory rows".into());
    };
    let digest = fingerprint(&module);
    if reviewed != format!("production-module\t{digest}") {
        return Err(format!("plugin.rs production module changed: production-module\t{digest}"));
    }

    let mut sites = write_sites(&module)?;
    for row in rows.lines() {
        let fields: Vec<_> = row.split('\t').collect();
        let [site, operation, table, class, reviewed_digest, reason] = fields.as_slice() else {
            return Err(format!("invalid plugin inventory row: {row}"));
        };
        let (write, expected_class) =
            sites.remove(*site).ok_or_else(|| format!("unknown or repeated plugin inventory site: {site}"))?;
        if (*operation, *table, *class) != (write.operation, write.table.as_str(), expected_class)
            || reason.trim().is_empty()
        {
            return Err(format!("plugin inventory classification changed: {site}"));
        }
        if *reviewed_digest != write.digest {
            return Err(format!("plugin write method changed: {site}\t{}", write.digest));
        }
    }
    if let Some((site, (write, _))) = sites.first_key_value() {
        return Err(format!("plugin write missing from inventory: {site}\t{}", write.digest));
    }
    Ok(())
}

#[test]
fn plugin_inventory_matches_repository_writes() {
    verify(SOURCE, INVENTORY).unwrap();
}

#[test]
fn plugin_inventory_detects_source_and_classification_drift() {
    let (module, rows) = INVENTORY.split_once('\n').unwrap();
    for (before, after, diagnostic) in [
        (
            "let plugins =",
            "sqlx::query(\"DELETE FROM plugins WHERE false\").execute(&self.pool).await?; let plugins =",
            "plugin write missing from inventory",
        ),
        ("DELETE FROM plugins", "SELECT id FROM plugins", "unknown or repeated plugin inventory site"),
        (".bind(enabled)", ".bind(!enabled)", "plugin write method changed"),
        ("DELETE FROM plugins", "UPDATE plugins SET enabled = false", "plugin inventory classification changed"),
    ] {
        let source = SOURCE.replacen(before, after, 1);
        assert_ne!(source, SOURCE);
        let digest = fingerprint(&production_module(&source, "plugin.rs").unwrap());
        let inventory = format!("production-module\t{digest}\n{rows}");
        assert!(verify(&source, &inventory).unwrap_err().contains(diagnostic));
    }

    let opaque = SOURCE.replacen("Self { pool }", "inspect_pool(&pool); Self { pool }", 1);
    assert_ne!(opaque, SOURCE);
    assert!(verify(&opaque, INVENTORY).unwrap_err().contains("plugin.rs production module changed"));

    let (first, rest) = rows.split_once('\n').unwrap();
    for (changed, diagnostic) in [
        (rest.to_owned(), "plugin write missing from inventory"),
        (format!("{first}\n{rows}"), "unknown or repeated plugin inventory site"),
        (rows.replacen("\ttenant-scoped\t", "\tunscoped-retention\t", 1), "plugin inventory classification changed"),
        (rows.replacen("\tplain-insert\t", "\ttenant-scoped\t", 1), "plugin inventory classification changed"),
        (
            rows.replacen("\tDELETE\tplugins\t", "\tDELETE\tagent_plugins\t", 1),
            "plugin inventory classification changed",
        ),
        (rows.replacen(first.rsplit_once('\t').unwrap().1, " ", 1), "plugin inventory classification changed"),
    ] {
        assert_ne!(changed, rows);
        assert!(verify(SOURCE, &format!("{module}\n{changed}")).unwrap_err().contains(diagnostic));
    }
}
