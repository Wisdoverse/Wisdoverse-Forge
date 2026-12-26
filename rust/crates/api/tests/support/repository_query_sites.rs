use std::collections::BTreeMap;
use std::sync::LazyLock;

use proc_macro2::{TokenStream, TokenTree};
use quote::{ToTokens, quote};
use regex::Regex;
use syn::parse::Parser;
use syn::visit::{self, Visit};
use syn::{
    Expr, ExprCall, ExprMethodCall, ExprPath, File, ImplItem, Item, ItemConst, ItemUse, Lit, Macro, Path, UseTree,
};

use super::repository_write_fingerprint::fingerprint;

#[derive(Default)]
struct QueryCalls<'ast> {
    calls: Vec<(&'ast Expr, bool)>,
    file: &'ast str,
    item_calls: usize,
    unsupported: bool,
}

fn sqlx_query_path(path: &Path) -> bool {
    path.segments.first().is_some_and(|segment| segment.ident == "sqlx")
        && path.segments.iter().skip(1).any(|segment| {
            let name = segment.ident.to_string();
            name.starts_with("query") || matches!(name.as_str(), "QueryBuilder" | "Executor" | "raw_sql")
        })
}

fn supported_import(tree: &UseTree, allows_builder: bool) -> bool {
    match tree {
        UseTree::Group(group) => group.items.iter().all(|tree| supported_import(tree, allows_builder)),
        UseTree::Name(name) => {
            matches!(
                name.ident.to_string().as_str(),
                "FromRow" | "PgConnection" | "PgPool" | "Postgres" | "Transaction"
            ) || (allows_builder && name.ident == "QueryBuilder")
        }
        UseTree::Path(path) => {
            path.ident == "types" && matches!(&*path.tree, UseTree::Name(name) if name.ident == "Json")
        }
        _ => false,
    }
}

fn unsupported_import(tree: &UseTree, allows_builder: bool) -> bool {
    match tree {
        UseTree::Group(group) => group.items.iter().any(|tree| unsupported_import(tree, allows_builder)),
        UseTree::Path(path) if path.ident == "sqlx" => !supported_import(&path.tree, allows_builder),
        UseTree::Rename(rename) => rename.ident == "sqlx",
        _ => false,
    }
}

fn contains_query_api(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == "sqlx" || ident == "QueryBuilder",
        TokenTree::Group(group) => contains_query_api(group.stream()),
        _ => false,
    })
}

impl<'ast> Visit<'ast> for QueryCalls<'ast> {
    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        self.unsupported |= unsupported_import(&item.tree, self.file == "admin.rs");
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(function) = &*call.func {
            let path = &function.path;
            let is_builder =
                path.segments.len() == 2 && path.segments[0].ident == "QueryBuilder" && path.segments[1].ident == "new";
            let is_query = sqlx_query_path(path)
                && path.segments.len() == 2
                && matches!(path.segments[1].ident.to_string().as_str(), "query" | "query_as" | "query_scalar");
            if is_query || is_builder {
                if let Some(input) = call.args.first() {
                    self.calls.push((input, is_builder));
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
        self.item_calls += usize::from(method == "items");
        self.unsupported |= (method.starts_with("fetch") || method.starts_with("execute"))
            && matches!(call.args.first(), Some(Expr::Lit(literal)) if matches!(literal.lit, Lit::Str(_)));
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, expression: &'ast ExprPath) {
        self.unsupported |= sqlx_query_path(&expression.path)
            || expression.path.segments.first().is_some_and(|segment| segment.ident == "QueryBuilder");
        self.item_calls += usize::from(expression.path.segments.last().is_some_and(|segment| segment.ident == "items"));
        visit::visit_expr_path(self, expression);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        let path = &mac.path;
        let allowed = ["matches", "format", "anyhow"].iter().any(|name| path.is_ident(name))
            || (path.segments.len() == 2 && path.segments[0].ident == "tracing" && path.segments[1].ident == "info")
            || (self.file == "agent/mod.rs"
                && (path.is_ident("json")
                    || (path.segments.len() == 2
                        && path.segments[0].ident == "metrics"
                        && path.segments[1].ident == "counter")));
        self.unsupported |= !allowed || contains_query_api(mac.tokens.clone());
    }
}

pub(super) struct QuerySite {
    pub owner: String,
    pub operation: &'static str,
    pub table: String,
    pub digest: String,
    pub transaction_control: bool,
}

type Target<'sql> = (&'static str, &'sql str);

fn query_targets(sql: &str) -> Result<Vec<Target<'_>>, &'static str> {
    let words: Vec<_> = sql.split_whitespace().collect();
    if words.first() == Some(&"WITH") {
        return reviewed_cte_targets(sql);
    }
    if sql.contains(';') {
        return Err("unsupported multiple-statement SQL");
    }
    Ok(vec![literal_target(&words)?])
}

fn literal_target<'sql>(words: &[&'sql str]) -> Result<(&'static str, &'sql str), &'static str> {
    let (operation, table) = match words {
        ["SELECT", ..] => return Ok(("SELECT", "-")),
        ["EXPLAIN", "SELECT", ..] => return Ok(("EXPLAIN SELECT", "-")),
        ["SAVEPOINT", _] => return Ok(("SAVEPOINT", "-")),
        ["RELEASE", "SAVEPOINT", _] => return Ok(("RELEASE SAVEPOINT", "-")),
        ["ROLLBACK", "TO", "SAVEPOINT", _] => return Ok(("ROLLBACK TO SAVEPOINT", "-")),
        ["SET", "TRANSACTION", "ISOLATION", "LEVEL", "REPEATABLE", "READ", "READ", "ONLY"] => {
            return Ok(("SET TRANSACTION", "-"));
        }
        ["REFRESH", "MATERIALIZED", "VIEW", "CONCURRENTLY", "context_usage_analytics"] => {
            ("REFRESH MATERIALIZED VIEW", "context_usage_analytics")
        }
        ["UPDATE", table, ..] => ("UPDATE", *table),
        ["DELETE", "FROM", table, ..] => ("DELETE", *table),
        ["INSERT", "INTO", table, ..] => {
            let operation = if words.windows(2).any(|words| words == ["ON", "CONFLICT"]) {
                if words.windows(2).any(|words| words == ["DO", "UPDATE"]) {
                    "INSERT ON CONFLICT DO UPDATE"
                } else if words.windows(2).any(|words| words == ["DO", "NOTHING"]) {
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

fn reviewed_cte_targets(sql: &str) -> Result<Vec<Target<'_>>, &'static str> {
    static TOKENS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"'(?:[^']|'')*'|[a-zA-Z0-9_.$]+|--|/\*|[^\s]").unwrap());
    const UNSUPPORTED: &str = "unsupported SQL statement";
    let tokens: Vec<_> = TOKENS.find_iter(sql).map(|token| token.as_str()).collect();
    if tokens.contains(&";") {
        return Err("unsupported multiple-statement SQL");
    }
    if tokens.iter().any(|token| matches!(*token, "--" | "/*" | "\"" | "'" | "$" | "\\")) {
        return Err(UNSUPPORTED);
    }

    let (names, inner_operation, outer_operation): (&[&str], _, _) = match tokens.get(1).copied() {
        Some("bounds") => (&["bounds", "observations", "sessions"], "SELECT", "SELECT"),
        Some("measurement") => (&["measurement", "cohort"], "SELECT", "SELECT"),
        Some("projected") => (&["projected", "scoped"], "SELECT", "SELECT"),
        Some("q") if tokens.windows(3).any(|words| words == ["ranked", "AS", "("]) => {
            (&["q", "ranked"], "SELECT", "SELECT")
        }
        Some("q") => (&["q"], "SELECT", "SELECT"),
        Some("target") => (&["target"], "SELECT", "UPDATE"),
        Some("current_run") => (&["current_run"], "SELECT", "UPDATE"),
        Some("due") => (&["due"], "SELECT", "UPDATE"),
        Some("updated") => (&["updated"], "UPDATE", "SELECT"),
        Some("upserted") => (&["upserted"], "INSERT ON CONFLICT DO UPDATE", "SELECT"),
        Some("inserted") => (&["inserted"], "INSERT ON CONFLICT DO NOTHING", "SELECT"),
        Some("locked_participant") => (&["locked_participant", "locked_task"], "SELECT", "UPDATE"),
        Some("failed_tasks") => (&["failed_tasks", "closed_runs"], "UPDATE", "DELETE"),
        Some("retained_sessions") => (&["retained_sessions"], "SELECT", "DELETE"),
        _ => return Err(UNSUPPORTED),
    };

    let mut rest = &tokens[1..];
    let mut writes = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if index != 0 {
            rest = rest.strip_prefix(&[","]).ok_or(UNSUPPORTED)?;
        }
        rest = rest.strip_prefix(&[*name, "AS"]).ok_or(UNSUPPORTED)?;
        if matches!(*name, "locked_participant" | "locked_task" | "failed_tasks" | "retained_sessions") {
            rest = rest.strip_prefix(&["MATERIALIZED"]).ok_or(UNSUPPORTED)?;
        }
        rest = rest.strip_prefix(&["("]).ok_or(UNSUPPORTED)?;
        let mut depth = 1;
        let end = rest
            .iter()
            .position(|word| {
                match *word {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .ok_or(UNSUPPORTED)?;
        let inner = literal_target(&rest[..end])?;
        if inner.0 != inner_operation || (inner.0 == "SELECT" && !read_only(&rest[..end])) {
            return Err(UNSUPPORTED);
        }
        if inner.0 != "SELECT" {
            writes.push(inner);
        }
        rest = &rest[end + 1..];
    }
    let outer = literal_target(rest)?;
    if outer.0 != outer_operation || (outer.0 == "SELECT" && !read_only(rest)) {
        return Err(UNSUPPORTED);
    }
    if writes.is_empty() || outer.0 != "SELECT" {
        writes.push(outer);
    }
    Ok(writes)
}

fn read_only(words: &[&str]) -> bool {
    !std::iter::once(&"").chain(words).zip(words).any(|(previous, word)| {
        ["INSERT", "DELETE", "MERGE", "TRUNCATE"].iter().any(|verb| word.eq_ignore_ascii_case(verb))
            || (word.eq_ignore_ascii_case("UPDATE") && !previous.eq_ignore_ascii_case("FOR"))
    })
}

fn transaction_control(sql: &str) -> bool {
    matches!(
        sql.split_whitespace().nth(1).and_then(|call| call.split_once('(')).map(|(name, _)| name),
        Some("pg_advisory_xact_lock" | "pg_try_advisory_lock" | "pg_advisory_unlock" | "set_config")
    )
}

enum Input {
    BuilderConst(&'static str),
    BuilderLiteral,
    Borrow(&'static str),
    FormatAsStr,
}

type Composition = (Input, Target<'static>, &'static [&'static str]);

fn reviewed_composition(file: &str, key: &str) -> Option<Composition> {
    let select = ("SELECT", "-");
    Some(match (file, key) {
        ("admin.rs", "AdminRepository::list_agents#1") => (
            Input::BuilderConst("ADMIN_AGENT_SELECT"),
            select,
            &[
                "ADMIN_AGENT_SELECT",
                "AdminRepository::push_where_clause",
                "admin_agent_sort_sql_column",
                "sort_order_sql_keyword",
            ],
        ),
        ("admin.rs", "AdminRepository::count_agents#1") => {
            (Input::BuilderLiteral, select, &["AdminRepository::push_where_clause"])
        }
        ("admin.rs", "AdminRepository::find_agent_by_id#1") => {
            (Input::Borrow("query"), select, &["ADMIN_AGENT_SELECT"])
        }
        (
            "agent/mod.rs",
            "AgentRepository::list_with_owner#1"
            | "AgentRepository::list_with_owner_filtered#1"
            | "AgentRepository::find_with_owner_by_id#1",
        ) => (Input::Borrow("query"), select, &["AGENT_ENRICHED_SELECT"]),
        (
            "orchestration/maintenance_delivery/outcomes.rs",
            "MaintenanceDeliveryRepository::outcome_summary_in_tx#1"
            | "MaintenanceDeliveryRepository::outcome_rows_in_tx#1",
        ) => (Input::Borrow("sql"), select, &["COHORT"]),
        ("orchestration/mod.rs", "OrchestrationTaskRepository::typical_wait_seconds#1") => {
            (Input::Borrow("sql"), select, &["TYPICAL_WAIT_SQL"])
        }
        (
            "orchestration/task_comment.rs",
            "TaskCommentRepository::list_by_task#1" | "TaskCommentRepository::find_with_author#1",
        ) => (Input::FormatAsStr, select, &["TaskCommentRepository::SELECT_WITH_AUTHOR"]),
        ("project_clone.rs", "ProjectCloneRepository::finalize_ready_tx#1") => {
            (Input::Borrow("sql"), ("UPDATE", "project_clone_attempts"), &[])
        }
        ("usage_analytics.rs", "UsageAnalyticsRepository::items#1") => (
            Input::Borrow("sql"),
            select,
            &[
                "UsageAnalyticsRepository::top_useful",
                "UsageAnalyticsRepository::stale_items",
                "UsageAnalyticsRepository::needs_review",
            ],
        ),
        _ => return None,
    })
}

fn declaration(module: &File, name: &str) -> Option<TokenStream> {
    module.items.iter().find_map(|item| match item {
        Item::Const(constant) if constant.ident == name => Some(constant.to_token_stream()),
        Item::Fn(function) if function.sig.ident == name => Some(function.to_token_stream()),
        Item::Impl(implementation) => {
            let (owner, member) = name.split_once("::")?;
            if !matches!(&*implementation.self_ty, syn::Type::Path(ty) if ty.path.is_ident(owner)) {
                return None;
            }
            implementation.items.iter().find_map(|item| match item {
                ImplItem::Const(constant) if constant.ident == member => Some(constant.to_token_stream()),
                ImplItem::Fn(method) if method.sig.ident == member => Some(method.to_token_stream()),
                _ => None,
            })
        }
        _ => None,
    })
}

fn literal_const<'a>(module: &'a File, name: &Path) -> Option<(&'a ItemConst, String)> {
    module.items.iter().find_map(|item| match item {
        Item::Const(constant) if name.is_ident(&constant.ident) => {
            let Expr::Lit(literal) = &*constant.expr else { return None };
            let Lit::Str(sql) = &literal.lit else { return None };
            Some((constant, sql.value()))
        }
        _ => None,
    })
}

fn matches_composition(form: Input, input: &Expr, builder: bool) -> bool {
    match (form, input, builder) {
        (Input::BuilderConst(name), Expr::Path(path), true) => path.path.is_ident(name),
        (Input::BuilderLiteral, Expr::Lit(literal), true) => matches!(literal.lit, Lit::Str(_)),
        (Input::Borrow(name), Expr::Reference(reference), false) => {
            reference.mutability.is_none() && matches!(&*reference.expr, Expr::Path(path) if path.path.is_ident(name))
        }
        (Input::FormatAsStr, Expr::MethodCall(call), false) => {
            call.method == "as_str"
                && call.args.is_empty()
                && matches!(&*call.receiver, Expr::Macro(mac) if mac.mac.path.is_ident("format"))
        }
        _ => false,
    }
}

fn record_owner(
    sites: &mut BTreeMap<String, QuerySite>,
    file: &str,
    module: &File,
    owner: String,
    node: &impl ToTokens,
    queries: &QueryCalls<'_>,
) -> Result<(), String> {
    let expected_item_calls = usize::from(
        file == "usage_analytics.rs"
            && matches!(
                owner.as_str(),
                "UsageAnalyticsRepository::top_useful"
                    | "UsageAnalyticsRepository::stale_items"
                    | "UsageAnalyticsRepository::needs_review"
            ),
    );
    if queries.unsupported || (file == "usage_analytics.rs" && queries.item_calls != expected_item_calls) {
        return Err(format!("{owner}: unsupported SQLx construction"));
    }
    for (index, (input, builder)) in queries.calls.iter().enumerate() {
        let key = format!("{owner}#{}", index + 1);
        let unsupported = || format!("{key}: unsupported SQLx construction");
        let from_sql = |sql: &str| {
            query_targets(sql)
                .map(|targets| {
                    targets
                        .into_iter()
                        .map(|(op, table)| (op, table.to_owned(), transaction_control(sql)))
                        .collect::<Vec<_>>()
                })
                .map_err(|error| format!("{key}: {error}"))
        };
        let (targets, digest) = if let Some((form, (op, table), deps)) = reviewed_composition(file, &key) {
            if !matches_composition(form, input, *builder) {
                return Err(unsupported());
            }
            let dependencies: Vec<_> = deps
                .iter()
                .map(|name| declaration(module, name).ok_or_else(|| format!("{key}: missing SQL dependency: {name}")))
                .collect::<Result<_, _>>()?;
            (vec![(op, table.to_owned(), false)], fingerprint(&quote!(#node #(#dependencies)*)))
        } else {
            match (*input, builder) {
                (Expr::Lit(literal), false) if let Lit::Str(sql) = &literal.lit => {
                    (from_sql(&sql.value())?, fingerprint(node))
                }
                (Expr::Path(path), false) => {
                    let (constant, sql) = literal_const(module, &path.path).ok_or_else(unsupported)?;
                    (from_sql(&sql)?, fingerprint(&quote!(#node #constant)))
                }
                _ => return Err(unsupported()),
            }
        };
        let multiple = targets.len() > 1;
        for (index, (operation, table, transaction_control)) in targets.into_iter().enumerate() {
            let key = if multiple { format!("{key}.{}", index + 1) } else { key.clone() };
            let site =
                QuerySite { owner: owner.clone(), operation, table, digest: digest.clone(), transaction_control };
            if sites.insert(key.clone(), site).is_some() {
                return Err(format!("duplicate query site: {key}"));
            }
        }
    }
    Ok(())
}

pub(super) fn query_sites_in(file: &str, module: &File) -> Result<BTreeMap<String, QuerySite>, String> {
    let mut sites = BTreeMap::new();
    let visitor = || QueryCalls { file, ..QueryCalls::default() };
    for item in &module.items {
        let mut queries = visitor();
        match item {
            Item::Fn(function) => {
                queries.visit_item_fn(function);
                record_owner(&mut sites, file, module, function.sig.ident.to_string(), function, &queries)?;
                continue;
            }
            Item::Impl(implementation) => {
                let owner = implementation.self_ty.to_token_stream();
                for item in &implementation.items {
                    if let ImplItem::Fn(method) = item {
                        let mut queries = visitor();
                        queries.visit_impl_item_fn(method);
                        record_owner(
                            &mut sites,
                            file,
                            module,
                            format!("{owner}::{}", method.sig.ident),
                            method,
                            &queries,
                        )?;
                    } else {
                        queries.visit_impl_item(item);
                    }
                }
            }
            Item::Const(constant)
                if file == "orchestration/mod.rs"
                    && constant.ident == "TYPICAL_WAIT_SQL"
                    && matches!(&*constant.expr, Expr::Macro(mac) if mac.mac.path.is_ident("concat")
                        && syn::punctuated::Punctuated::<syn::LitStr, syn::Token![,]>::parse_terminated
                            .parse2(mac.mac.tokens.clone()).is_ok()) => {}
            _ => queries.visit_item(item),
        }
        if queries.unsupported || !queries.calls.is_empty() || (file == "usage_analytics.rs" && queries.item_calls != 0)
        {
            return Err("unsupported SQLx construction outside a top-level function or method".into());
        }
    }
    Ok(sites)
}
