use std::collections::BTreeMap;

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprMethodCall, ExprPath, File, ImplItem, Item, ItemUse, Lit, Macro, Path, UseTree};

use super::repository_write_fingerprint::fingerprint;

#[derive(Default)]
struct QueryCalls {
    literals: Vec<String>,
    unsupported: bool,
}

fn sqlx_query_path(path: &Path) -> bool {
    path.segments.first().is_some_and(|segment| segment.ident == "sqlx")
        && path.segments.iter().skip(1).any(|segment| {
            let name = segment.ident.to_string();
            name.starts_with("query") || matches!(name.as_str(), "QueryBuilder" | "Executor" | "raw_sql")
        })
}

fn supported_import(tree: &UseTree) -> bool {
    match tree {
        UseTree::Group(group) => group.items.iter().all(supported_import),
        UseTree::Name(name) => {
            matches!(name.ident.to_string().as_str(), "FromRow" | "PgPool" | "Postgres" | "Transaction")
        }
        _ => false,
    }
}

fn contains_sqlx(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == "sqlx",
        TokenTree::Group(group) => contains_sqlx(group.stream()),
        _ => false,
    })
}

impl<'ast> Visit<'ast> for QueryCalls {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        if let UseTree::Path(path) = &item.tree
            && path.ident == "sqlx"
        {
            self.unsupported |= !supported_import(&path.tree);
        } else if let UseTree::Rename(rename) = &item.tree {
            self.unsupported |= rename.ident == "sqlx";
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(function) = &*call.func {
            let path = &function.path;
            if sqlx_query_path(path)
                && path.segments.len() == 2
                && matches!(path.segments[1].ident.to_string().as_str(), "query" | "query_as" | "query_scalar")
            {
                if let Some(Expr::Lit(literal)) = call.args.first()
                    && let Lit::Str(sql) = &literal.lit
                {
                    self.literals.push(sql.value());
                } else {
                    self.unsupported = true;
                }
                for argument in &call.args {
                    self.visit_expr(argument);
                }
                return;
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let method = call.method.to_string();
        self.unsupported |= (method.starts_with("fetch") || method.starts_with("execute"))
            && matches!(call.args.first(), Some(Expr::Lit(literal)) if matches!(literal.lit, Lit::Str(_)));
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, expression: &'ast ExprPath) {
        self.unsupported |= sqlx_query_path(&expression.path);
        visit::visit_expr_path(self, expression);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        self.unsupported |= !mac.path.is_ident("matches") || contains_sqlx(mac.tokens.clone());
    }
}

pub(super) struct QuerySite {
    pub owner: String,
    pub operation: &'static str,
    pub table: String,
    pub digest: String,
}

fn query_target(sql: &str) -> Result<(&'static str, &str), &'static str> {
    let words: Vec<_> = sql.split_whitespace().collect();
    if sql.contains(';') {
        return Err("unsupported multiple-statement SQL");
    }
    let body = match words.as_slice() {
        ["WITH", "upserted", "AS", "(", "INSERT", ..] | ["WITH", "updated", "AS", "(", "UPDATE", ..] => &words[4..],
        ["SELECT", ..] => return Ok(("SELECT", "-")),
        ["SAVEPOINT", _] => return Ok(("SAVEPOINT", "-")),
        ["RELEASE", "SAVEPOINT", _] => return Ok(("RELEASE SAVEPOINT", "-")),
        ["ROLLBACK", "TO", "SAVEPOINT", _] => return Ok(("ROLLBACK TO SAVEPOINT", "-")),
        _ => words.as_slice(),
    };

    let (operation, table) = match body {
        ["UPDATE", table, ..] => ("UPDATE", *table),
        ["DELETE", "FROM", table, ..] => ("DELETE", *table),
        ["INSERT", "INTO", table, ..] => {
            let operation = if body.windows(2).any(|words| words == ["ON", "CONFLICT"]) {
                if body.windows(2).any(|words| words == ["DO", "UPDATE"]) {
                    "INSERT ON CONFLICT DO UPDATE"
                } else if body.windows(2).any(|words| words == ["DO", "NOTHING"]) {
                    "INSERT ON CONFLICT DO NOTHING"
                } else {
                    return Err("unsupported conflict clause");
                }
            } else {
                "INSERT"
            };
            (operation, *table)
        }
        _ => return Err("unsupported SQL statement"),
    };
    let table = table.split('(').next().unwrap();
    if table.is_empty() || !table.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.')) {
        return Err("unsupported SQL target");
    }
    Ok((operation, table))
}

fn record_owner(
    sites: &mut BTreeMap<String, QuerySite>,
    owner: String,
    node: &impl ToTokens,
    queries: &QueryCalls,
) -> Result<(), String> {
    if queries.unsupported {
        return Err(format!("{owner}: unsupported SQLx construction"));
    }
    for (index, sql) in queries.literals.iter().enumerate() {
        let key = format!("{owner}#{}", index + 1);
        let (operation, table) = query_target(sql).map_err(|error| format!("{key}: {error}"))?;
        let site = QuerySite { owner: owner.clone(), operation, table: table.to_owned(), digest: fingerprint(node) };
        if sites.insert(key.clone(), site).is_some() {
            return Err(format!("duplicate query site: {key}"));
        }
    }
    Ok(())
}

pub(super) fn query_sites(module: &File) -> Result<BTreeMap<String, QuerySite>, String> {
    let mut sites = BTreeMap::new();
    for item in &module.items {
        let mut queries = QueryCalls::default();
        match item {
            Item::Fn(function) => {
                queries.visit_item_fn(function);
                record_owner(&mut sites, function.sig.ident.to_string(), function, &queries)?;
                continue;
            }
            Item::Impl(implementation) => {
                let owner = implementation.self_ty.to_token_stream();
                for item in &implementation.items {
                    if let ImplItem::Fn(method) = item {
                        let mut queries = QueryCalls::default();
                        queries.visit_impl_item_fn(method);
                        record_owner(&mut sites, format!("{owner}::{}", method.sig.ident), method, &queries)?;
                    } else {
                        queries.visit_impl_item(item);
                    }
                }
            }
            _ => queries.visit_item(item),
        }
        if queries.unsupported || !queries.literals.is_empty() {
            return Err("unsupported SQLx construction outside a top-level function or method".into());
        }
    }
    Ok(sites)
}
