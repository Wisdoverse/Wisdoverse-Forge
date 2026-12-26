use std::collections::BTreeMap;

use quote::ToTokens;
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, File, ImplItem, Item, Lit};

use super::repository_write_fingerprint::{fingerprint, production_module};

const SOURCE: &str = include_str!("../../src/repositories/plugin.rs");
const INVENTORY: &str = include_str!("../fixtures/plugin-write-inventory.tsv");

#[derive(Default)]
struct QueryCalls(Vec<Option<String>>);

impl<'ast> Visit<'ast> for QueryCalls {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(function) = &*call.func {
            let path = &function.path.segments;
            if path.len() == 2
                && path[0].ident == "sqlx"
                && matches!(path[1].ident.to_string().as_str(), "query" | "query_as" | "query_scalar")
            {
                let sql = call.args.first().and_then(|argument| match argument {
                    Expr::Lit(literal) => match &literal.lit {
                        Lit::Str(sql) => Some(sql.value()),
                        _ => None,
                    },
                    _ => None,
                });
                self.0.push(sql);
            }
        }
        visit::visit_expr_call(self, call);
    }
}

struct WriteSite {
    operation: &'static str,
    table: String,
    class: &'static str,
    digest: String,
}

fn write_target(sql: &str) -> Result<Option<(&'static str, &str, &'static str)>, String> {
    let words: Vec<_> = sql.split_whitespace().collect();
    if sql.contains(';') {
        return Err("unsupported multiple-statement SQL".into());
    }
    let (operation, table, class) = match words.as_slice() {
        ["SELECT", ..] => return Ok(None),
        ["UPDATE", table, ..] => ("UPDATE", *table, "tenant-scoped"),
        ["DELETE", "FROM", table, ..] => ("DELETE", *table, "tenant-scoped"),
        ["INSERT", "INTO", table, ..] if words.windows(2).any(|words| words == ["ON", "CONFLICT"]) => {
            if !words.windows(2).any(|words| words == ["DO", "UPDATE"]) {
                return Err("unsupported conflict clause".into());
            }
            ("INSERT ON CONFLICT DO UPDATE", *table, "tenant-scoped")
        }
        ["INSERT", "INTO", table, ..] => ("INSERT", *table, "plain-insert"),
        _ => return Err("unsupported SQL statement".into()),
    };
    Ok(Some((operation, table, class)))
}

fn write_sites(module: &File) -> Result<BTreeMap<String, WriteSite>, String> {
    let mut sites = BTreeMap::new();
    for item in &module.items {
        let Item::Impl(implementation) = item else { continue };
        let owner = implementation.self_ty.to_token_stream();
        for item in &implementation.items {
            let ImplItem::Fn(method) = item else { continue };
            let site = format!("{owner}::{}", method.sig.ident);
            let mut queries = QueryCalls::default();
            queries.visit_block(&method.block);
            for query in queries.0 {
                let sql = query.ok_or_else(|| format!("{site}: expected a SQL string literal"))?;
                let Some((operation, table, class)) = write_target(&sql).map_err(|error| format!("{site}: {error}"))?
                else {
                    continue;
                };
                let write = WriteSite { operation, table: table.to_owned(), class, digest: fingerprint(method) };
                if sites.insert(site.clone(), write).is_some() {
                    return Err(format!("multiple plugin writes in {site}"));
                }
            }
        }
    }
    Ok(sites)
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
        let write = sites.remove(*site).ok_or_else(|| format!("unknown or repeated plugin inventory site: {site}"))?;
        if (*operation, *table, *class) != (write.operation, write.table.as_str(), write.class)
            || reason.trim().is_empty()
        {
            return Err(format!("plugin inventory classification changed: {site}"));
        }
        if *reviewed_digest != write.digest {
            return Err(format!("plugin write method changed: {site}\t{}", write.digest));
        }
    }
    if let Some((site, write)) = sites.first_key_value() {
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
