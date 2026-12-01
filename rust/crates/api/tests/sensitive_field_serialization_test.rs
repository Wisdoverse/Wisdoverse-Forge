//! Source-scanning guard for the "sensitive fields are never serialised" rule
//! (docs/agents/backend.md, Security).
//!
//! Scope: every struct in `rust/crates/*/src` (nested inline modules included)
//! that derives BOTH `Serialize` and `FromRow` — the database row structs, where
//! secrets at rest live. Files are parsed with `syn`, not scanned line by line.
//! A field whose name matches [`is_sensitive_field_name`] must carry
//! `#[serde(skip_serializing)]` or `#[serde(skip)]`, unless its key is in
//! [`ALLOWLIST`] with a reason. A stale allowlist entry (one that no longer
//! matches an unguarded sensitive field) also fails, so the list cannot rot.
//! The allowlist applies to module-level structs only: a row struct declared
//! inside a function body or other block must carry the attribute.
//!
//! Anything the scanner cannot classify fails loudly instead of being skipped:
//! a file that does not parse, a `cfg_attr` derive, a tuple struct in scope, a
//! renamed import of `Serialize`/`FromRow`, or a macro that mentions both.

use std::fs;
use std::path::{Path, PathBuf};

use syn::meta::ParseNestedMeta;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Fields, ItemMod, ItemStruct, Token, UseRename};

/// `<crate>/<file>::<module path>::<Struct>.<field>` keys that are deliberately
/// serialisable, one reason each.
const ALLOWLIST: &[(&str, &str)] = &[
    (
        "db/src/entities.rs::ContextPreview.task_draft_hash",
        "digest of the task draft, a freshness check, not a credential",
    ),
    (
        "db/src/entities.rs::ContextPreview.preview_hash",
        "freshness token the client receives and echoes back on publish, not a credential",
    ),
    (
        "db/src/entities.rs::License.license_key",
        "returned by the /licenses routes today, which serialise the row, and logged on activation; tracked in #1430",
    ),
    ("db/src/entities.rs::SshKey.public_key", "a public SSH key, shown to its owner by design, not secret material"),
    ("db/src/entities.rs::Setting.key", "the name of a setting, not key material"),
    ("db/src/entities.rs::GitCredential.credential_type", "the credential kind label (token type), not the credential"),
    ("db/src/entities.rs::MemoryItem.content_encrypted", "a boolean flag saying whether content is encrypted"),
    ("db/src/entities.rs::TaskRun.idempotency_key", "server-generated run dedupe key scoped to one task"),
    ("db/src/entities.rs::JobQueueEntry.unique_key", "job dedupe key such as a resource id, not key material"),
    ("jobs/src/queue.rs::JobEntry.unique_key", "job dedupe key such as a resource id, not key material"),
    ("db/src/entities.rs::TaskReviewCheck.check_key", "the name of a review checklist item"),
    (
        "api/src/repositories/orchestration/task_review_check.rs::TaskReviewCheckRow.check_key",
        "the name of a review checklist item",
    ),
];

/// Name patterns for secret material. Fields with other names are not covered.
fn is_sensitive_field_name(name: &str) -> bool {
    const CONTAINS: &[&str] = &[
        "password",
        "secret",
        "nonce",
        "private_key",
        "api_key",
        "credential",
        "signature",
        "code_verifier",
        "join_code",
        "owner_session_id",
    ];
    const SUFFIXES: &[&str] = &["_hash", "_token", "_key", "_encrypted", "_enc", "_ciphertext"];
    name == "key"
        || name.starts_with("encrypted_")
        || (name.starts_with("stripe_") && name.ends_with("_id"))
        || CONTAINS.iter().any(|part| name.contains(part))
        || SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

#[derive(Debug, Default)]
struct ScanReport {
    /// `<file>::<path>::<Struct>` for every in-scope (`Serialize` + `FromRow`) struct.
    in_scope_structs: Vec<String>,
    /// Key of every sensitive field WITHOUT a skip attribute on a module-level struct.
    unguarded: Vec<String>,
    /// Same, for row structs declared inside a block; these cannot be allowlisted.
    local_unguarded: Vec<String>,
    /// Constructs the scanner refuses to guess about.
    unsupported: Vec<String>,
}

#[test]
fn sensitive_fields_on_row_structs_are_never_serialized() {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut report = ScanReport::default();
    for file in crate_src_files(&crates_dir) {
        let source = fs::read_to_string(&file).expect("read rust source");
        let label =
            file.strip_prefix(&crates_dir).unwrap_or(&file).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        scan_source(&label, &source, &mut report);
    }

    assert!(report.unsupported.is_empty(), "scanner cannot classify:\n{}", report.unsupported.join("\n"));
    // The scanner must actually see the row structs; an empty scan proves nothing.
    assert!(
        report.in_scope_structs.iter().any(|name| name == "db/src/entities.rs::User"),
        "scan found no `User` row struct; the scanner no longer recognises this codebase's derives"
    );

    let violations = guard_failures(&report);
    assert!(violations.is_empty(), "sensitive database fields would be serialised:\n{}", violations.join("\n"));

    let stale: Vec<&str> = ALLOWLIST
        .iter()
        .map(|(entry, _)| *entry)
        .filter(|entry| !report.unguarded.iter().any(|key| key == entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale ALLOWLIST entries (no unguarded sensitive field matches them; remove them):\n{}",
        stale.join("\n")
    );
}

/// Unguarded sensitive fields that the allowlist does not excuse.
fn guard_failures(report: &ScanReport) -> Vec<String> {
    let allowed = |key: &str| ALLOWLIST.iter().any(|(entry, _)| *entry == key);
    let module_level = report
        .unguarded
        .iter()
        .filter(|key| !allowed(key.as_str()))
        .map(|key| format!("{key} needs #[serde(skip_serializing)] or an ALLOWLIST entry with a reason"));
    let local = report
        .local_unguarded
        .iter()
        .map(|key| format!("{key} is a local row struct; local row structs must carry #[serde(skip_serializing)]"));
    module_level.chain(local).collect()
}

#[test]
fn sensitive_field_scan_reports_unguarded_and_ignores_guarded() {
    let source = r#"
#[derive(
    Debug,
    Clone,
    serde::Serialize,
    Deserialize,
    sqlx::FromRow,
)]
pub struct Leaky {
    pub id: Uuid,
    /// Doc comment with a brace { that must not confuse the scanner.
    pub token_hash: String, // trailing comment with a brace }
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

#[derive(Debug, Serialize, FromRow)]
pub(crate) struct Guarded<'a, T: Clone> where T: Send {
    #[serde(skip_serializing)]
    pub token_hash: &'a str,
    #[sqlx(default)]
    #[serde(skip_serializing, default)]
    /// Doc comment after the attribute.
    pub api_key_nonce: T,
    #[serde(rename(serialize = "pw"), skip)] pub password: String,
    pub r#signing_key: String,
}

#[derive(Serialize, FromRow)] pub struct OneLine { pub session_token: String }

mod nested {
    mod deeper {
        #[derive(Serialize, sqlx::FromRow)]
        struct Inner {
            license_key: String,
        }
    }
}

#[derive(serde::r#Serialize, sqlx::r#FromRow)]
struct RawDerive {
    session_token: String,
}

#[derive(Debug, Serialize)]
struct NotARow {
    pub token_hash: String,
}

#[derive(Debug, FromRow)]
struct NotSerialized {
    pub token_hash: String,
}
"#;
    let mut report = ScanReport::default();
    scan_source("fixture.rs", source, &mut report);

    assert!(report.unsupported.is_empty(), "{:?}", report.unsupported);
    // `skip_serializing_if` only skips sometimes, so it does not count as a guard.
    assert_eq!(
        report.unguarded,
        [
            "fixture.rs::Leaky.token_hash",
            "fixture.rs::Leaky.refresh_token",
            "fixture.rs::Guarded.signing_key",
            "fixture.rs::OneLine.session_token",
            "fixture.rs::nested::deeper::Inner.license_key",
            "fixture.rs::RawDerive.session_token",
        ]
    );
    assert_eq!(
        report.in_scope_structs,
        [
            "fixture.rs::Leaky",
            "fixture.rs::Guarded",
            "fixture.rs::OneLine",
            "fixture.rs::nested::deeper::Inner",
            "fixture.rs::RawDerive",
        ]
    );
}

#[test]
fn sensitive_field_scan_never_allowlists_local_row_structs() {
    // `db/src/entities.rs::Setting.key` is allowlisted; a function-local struct
    // with the same file, name and field must still fail.
    let source = r#"
#[derive(Serialize, FromRow)]
pub struct Setting { pub key: String }

impl Store {
    fn load(&self) {
        #[derive(Serialize, sqlx::FromRow)]
        struct Setting { key: String }
    }
}
"#;
    let mut report = ScanReport::default();
    scan_source("db/src/entities.rs", source, &mut report);

    assert!(report.unsupported.is_empty(), "{:?}", report.unsupported);
    assert_eq!(report.unguarded, ["db/src/entities.rs::Setting.key"]);
    let failures = guard_failures(&report);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].contains("local row structs must carry"), "{failures:?}");
}

#[test]
fn sensitive_field_scan_fails_loudly_on_what_it_cannot_classify() {
    let cases = [
        (
            "cfg_attr derive",
            "#[cfg_attr(feature = \"db\", derive(sqlx::FromRow))]\n#[derive(Serialize)]\npub struct C { pub token_hash: String }",
        ),
        ("tuple struct", "#[derive(Serialize, FromRow)]\npub struct T(pub String);"),
        ("syntax error", "#[derive(Serialize, FromRow)]\npub struct Broken { pub token_hash: String"),
        ("renamed import", "use sqlx::FromRow as Row;"),
        ("macro-generated row", "row_struct! { #[derive(Serialize, FromRow)] struct M { token_hash: String } }"),
    ];
    for (name, source) in cases {
        let mut report = ScanReport::default();
        scan_source("fixture.rs", source, &mut report);
        assert_eq!(report.unsupported.len(), 1, "{name} must fail loudly, not be skipped: {:?}", report.unsupported);
    }
}

#[test]
fn sensitive_field_names_cover_known_secret_shapes() {
    for name in [
        "password_hash",
        "hmac_secret",
        "token_nonce",
        "token_encrypted",
        "api_key_encrypted",
        "license_key",
        "key",
        "credential_id",
        "interactive_owner_session_id",
        "stripe_customer_id",
        "refresh_token",
        "webhook_signature",
    ] {
        assert!(is_sensitive_field_name(name), "{name} should count as sensitive");
    }
    for name in ["id", "name", "keyword", "token_count", "session_count", "created_at"] {
        assert!(!is_sensitive_field_name(name), "{name} should not count as sensitive");
    }
}

/// Parses one file and records every in-scope struct's unguarded sensitive fields.
fn scan_source(label: &str, source: &str, report: &mut ScanReport) {
    match syn::parse_file(source) {
        Ok(file) => Scanner { label, modules: Vec::new(), block_depth: 0, report }.visit_file(&file),
        Err(error) => report.unsupported.push(format!("{label}: does not parse ({error}); the guard cannot check it")),
    }
}

struct Scanner<'a> {
    label: &'a str,
    modules: Vec<String>,
    /// Greater than zero inside a function body or other block.
    block_depth: usize,
    report: &'a mut ScanReport,
}

impl Scanner<'_> {
    fn path_of(&self, item: &str) -> String {
        let mut path = format!("{}::", self.label);
        for module in &self.modules {
            path.push_str(module);
            path.push_str("::");
        }
        path.push_str(item);
        path
    }
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        self.modules.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
        self.modules.pop();
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        self.block_depth += 1;
        visit::visit_block(self, block);
        self.block_depth -= 1;
    }

    fn visit_item_struct(&mut self, item: &'ast ItemStruct) {
        let path = self.path_of(&item.ident.to_string());
        if item.attrs.iter().any(|attr| attr.path().is_ident("cfg_attr") && mentions_row_derive(attr)) {
            self.report
                .unsupported
                .push(format!("{path} derives Serialize or FromRow via cfg_attr; extend the scanner"));
        } else {
            match derive_names(&item.attrs) {
                Err(error) => self.report.unsupported.push(format!("{path}: unreadable derive ({error})")),
                Ok(derives) if derives.iter().any(|d| d == "Serialize") && derives.iter().any(|d| d == "FromRow") => {
                    self.check_row_struct(&path, item);
                }
                Ok(_) => {}
            }
        }
        visit::visit_item_struct(self, item);
    }

    fn visit_use_rename(&mut self, rename: &'ast UseRename) {
        let imported = syn::ext::IdentExt::unraw(&rename.ident);
        if imported == "Serialize" || imported == "FromRow" {
            let path = self.path_of(&rename.rename.to_string());
            self.report.unsupported.push(format!("{path}: `{}` is imported under another name", rename.ident));
        }
        visit::visit_use_rename(self, rename);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let tokens = mac.tokens.to_string();
        if tokens.contains("Serialize") && tokens.contains("FromRow") {
            let name = mac.path.segments.last().map(|segment| segment.ident.to_string()).unwrap_or_default();
            let path = self.path_of(&format!("{name}!"));
            self.report
                .unsupported
                .push(format!("{path}: macro mentions Serialize and FromRow; the scanner cannot see its output"));
        }
        visit::visit_macro(self, mac);
    }
}

impl Scanner<'_> {
    fn check_row_struct(&mut self, path: &str, item: &ItemStruct) {
        self.report.in_scope_structs.push(path.to_string());
        let named = match &item.fields {
            Fields::Named(named) => named,
            Fields::Unnamed(_) => {
                self.report
                    .unsupported
                    .push(format!("{path} is a tuple row struct; its fields have no names to check"));
                return;
            }
            Fields::Unit => return,
        };
        for field in &named.named {
            let Some(ident) = &field.ident else { continue };
            let name = syn::ext::IdentExt::unraw(ident).to_string();
            if !is_sensitive_field_name(&name) {
                continue;
            }
            match is_serde_skipped(&field.attrs) {
                Ok(true) => {}
                Ok(false) if self.block_depth > 0 => self.report.local_unguarded.push(format!("{path}.{name}")),
                Ok(false) => self.report.unguarded.push(format!("{path}.{name}")),
                Err(error) => {
                    self.report.unsupported.push(format!("{path}.{name}: unreadable serde attribute ({error})"))
                }
            }
        }
    }
}

/// Last path segment of every name in every `#[derive(...)]`.
fn derive_names(attrs: &[Attribute]) -> syn::Result<Vec<String>> {
    let mut names = Vec::new();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let paths = attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)?;
        names.extend(
            paths
                .iter()
                .filter_map(|path| path.segments.last())
                .map(|segment| syn::ext::IdentExt::unraw(&segment.ident).to_string()),
        );
    }
    Ok(names)
}

fn mentions_row_derive(attr: &Attribute) -> bool {
    match &attr.meta {
        syn::Meta::List(list) => {
            let tokens = list.tokens.to_string();
            tokens.contains("Serialize") || tokens.contains("FromRow")
        }
        _ => false,
    }
}

/// `#[serde(skip)]` or `#[serde(skip_serializing)]`, read with syn's meta parser;
/// `skip_serializing_if` does not count because it skips only sometimes.
fn is_serde_skipped(attrs: &[Attribute]) -> syn::Result<bool> {
    let mut skipped = false;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") || meta.path.is_ident("skip_serializing") {
                skipped = true;
            }
            consume_meta_value(&meta)
        })?;
    }
    Ok(skipped)
}

/// Skips `= value` or `(nested, ...)` after a serde meta key.
fn consume_meta_value(meta: &ParseNestedMeta) -> syn::Result<()> {
    if meta.input.peek(Token![=]) {
        meta.value()?.parse::<syn::Expr>()?;
    } else if meta.input.peek(syn::token::Paren) {
        meta.parse_nested_meta(|nested| consume_meta_value(&nested))?;
    }
    Ok(())
}

/// Every `.rs` file under `<crates_dir>/*/src`, sorted.
fn crate_src_files(crates_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(crates_dir).expect("read crates dir") {
        let src = entry.expect("read crates entry").path().join("src");
        if src.is_dir() {
            collect_rust_files(&src, &mut files);
        }
    }
    files.sort();
    files
}

fn collect_rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read rust source dir") {
        let path = entry.expect("read rust source entry").path();
        if path.is_dir() {
            collect_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}
