use std::collections::BTreeMap;

use quote::ToTokens;
use regex::Regex;
use sha2::{Digest, Sha256};
use syn::{File, ImplItem, Item, Pat, Stmt};

const SOURCE: &str = include_str!("../../src/repositories/retention.rs");
const INVENTORY: &str = include_str!("../fixtures/retention-write-inventory.tsv");

fn fingerprint(node: &impl ToTokens) -> String {
    hex::encode(Sha256::digest(node.to_token_stream().to_string()))
}

fn production_module(source: &str) -> Result<File, String> {
    let mut module = syn::parse_file(source).map_err(|error| error.to_string())?;
    if module.shebang.is_some() {
        return Err("retention.rs has a shebang".into());
    }
    module.items.retain(|item| !super::item_attrs(item).iter().any(super::is_test_only_cfg));
    Ok(module)
}

fn sites(module: &File) -> Result<BTreeMap<String, String>, String> {
    let mut sites = BTreeMap::new();
    for item in &module.items {
        let Item::Impl(implementation) = item else { continue };
        let owner = implementation.self_ty.to_token_stream();
        for item in &implementation.items {
            let ImplItem::Fn(method) = item else { continue };
            for statement in &method.block.stmts {
                let Stmt::Local(local) = statement else { continue };
                let Pat::Ident(binding) = &local.pat else {
                    return Err(format!("unsupported let binding in {owner}::{}", method.sig.ident));
                };
                let site = format!("{owner}::{}.{}", method.sig.ident, binding.ident);
                if sites.insert(site.clone(), fingerprint(statement)).is_some() {
                    return Err(format!("duplicate retention source site: {site}"));
                }
            }
        }
    }
    Ok(sites)
}

fn verify(source: &str, inventory: &str) -> Result<(), String> {
    let module = production_module(source)?;
    let mut rows = inventory.lines();
    let Some(reviewed_module) = rows.next().and_then(|row| row.strip_prefix("production-module\t")) else {
        return Err("expected production-module record in retention inventory".into());
    };
    let digest = fingerprint(&module);
    if digest != reviewed_module {
        return Err(format!("retention.rs production module changed: production-module\t{digest}"));
    }

    let mut sites = sites(&module)?;
    let target_name = Regex::new(r"^[a-z_][a-z0-9_]*$").unwrap();
    for row in rows {
        let fields: Vec<_> = row.split('\t').collect();
        let [site, operation, target, reviewed_statement, reason] = fields.as_slice() else {
            return Err(format!("invalid retention inventory row: {row}"));
        };
        if !matches!(*operation, "DELETE" | "UPDATE" | "INSERT ON CONFLICT DO UPDATE")
            || !target_name.is_match(target)
            || reason.trim().is_empty()
        {
            return Err(format!("invalid retention classification for {site}: {row}"));
        }
        let digest = sites.remove(*site).ok_or_else(|| format!("unknown or repeated inventory site: {site}"))?;
        if digest != *reviewed_statement {
            return Err(format!("retention statement changed: {site}\t{digest}"));
        }
    }
    if let Some((site, digest)) = sites.first_key_value() {
        return Err(format!("retention site missing from inventory: {site}\t{digest}"));
    }
    Ok(())
}

#[test]
fn retention_repository_writes_match_reviewed_inventory() {
    verify(SOURCE, INVENTORY).unwrap();
}

#[test]
fn retention_inventory_detects_source_and_inventory_drift() {
    let failure = |source: &str, inventory: &str| verify(source, inventory).unwrap_err();
    let (module, rows) = INVENTORY.split_once('\n').unwrap();
    let (_, removed) = SOURCE.split_once("let removed =").unwrap();
    let (removed, _) = removed.split_once("Ok(removed.rows_affected())").unwrap();
    let removed = format!("let removed ={removed}");
    for (before, after, diagnostic) in [
        (".bind(days)", ".bind(days + 1)", "retention statement changed"),
        ("SELECT DISTINCT organization_id", "SELECT organization_id", "retention statement changed"),
        ("let removed =", "let mut removed =", "retention statement changed"),
        ("let removed =", "let renamed =", "unknown or repeated inventory site"),
        (&removed, "", "unknown or repeated inventory site"),
        ("let events =", "let extra = 1; let events =", "retention site missing from inventory"),
        ("let events =", "let events = 1; let events =", "duplicate retention source site"),
    ] {
        let changed = SOURCE.replacen(before, after, 1);
        let module = fingerprint(&production_module(&changed).unwrap());
        assert!(failure(&changed, &format!("production-module\t{module}\n{rows}")).contains(diagnostic));
    }

    let changed = SOURCE.replace("Ok((events, analytics))", "opaque_call(); Ok((events, analytics))");
    assert!(failure(&changed, INVENTORY).contains("production module changed"));
    let changed = SOURCE.replace("seed org", "test fixture org");
    assert_ne!(changed, SOURCE);
    verify(&changed, INVENTORY).unwrap();

    let (first, rest) = rows.split_once('\n').unwrap();
    for (rows, diagnostic) in [
        (rest.to_owned(), "retention site missing from inventory"),
        (format!("{first}\n{rows}"), "unknown or repeated inventory site"),
        (rows.replacen("\tDELETE\t", "\tinvalid\t", 1), "invalid retention classification"),
        (rows.replacen("\ttask_runs\t", "\t1 task_runs\t", 1), "invalid retention classification"),
        (rows.replacen(first.rsplit_once('\t').unwrap().1, " ", 1), "invalid retention classification"),
    ] {
        assert!(failure(SOURCE, &format!("{module}\n{rows}")).contains(diagnostic));
    }
}
