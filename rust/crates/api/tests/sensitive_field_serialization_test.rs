//! Source-scanning guard for the "sensitive fields are never serialised" rule
//! (AGENTS.md, Security Contracts).
//!
//! Scope: named fields on Rust structs in `rust/crates/*/src` with direct
//! `Serialize` and `FromRow` derives. Macro expansion and name resolution
//! are outside this source check. A field
//! whose name looks sensitive must carry `#[serde(skip_serializing)]` or
//! `#[serde(skip)]`, unless `Struct.field` is in [`ALLOWLIST`] with a reason.
//! A stale allowlist entry (one that no longer matches an unguarded sensitive
//! field) also fails, so the list cannot rot.

use std::fs;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Fields, ItemStruct, Meta, MetaList, Path as RustPath, Token};

/// `Struct.field` pairs that are deliberately serialisable, one reason each.
const ALLOWLIST: &[(&str, &str)] = &[
    ("ContextPreview.task_draft_hash", "digest of the caller's own task draft, a freshness check, not a credential"),
    ("ContextPreview.preview_hash", "freshness token the client receives and echoes back on publish, not a credential"),
];

fn is_sensitive_field_name(name: &str) -> bool {
    name.ends_with("_hash")
        || name.contains("password")
        || name.contains("secret")
        || name.contains("nonce")
        || name.contains("private_key")
        || name.contains("api_key")
        || name.starts_with("encrypted_")
        || name.ends_with("_token")
        || name.ends_with("_token_enc")
        || name.ends_with("_ciphertext")
        || (name.starts_with("stripe_") && name.ends_with("_id"))
}

#[derive(Debug, Default)]
struct ScanReport {
    /// Names of in-scope (`Serialize` + `FromRow`) structs.
    in_scope_structs: Vec<String>,
    /// `Struct.field` for every sensitive field WITHOUT a skip attribute.
    unguarded: Vec<(String, String)>,
    /// Constructs the scanner refuses to guess about.
    unsupported: Vec<String>,
}

#[test]
fn sensitive_fields_on_row_structs_are_never_serialized() {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut report = ScanReport::default();
    for file in crate_src_files(&crates_dir) {
        let source = fs::read_to_string(&file).expect("read rust source");
        let label = file.strip_prefix(&crates_dir).unwrap_or(&file).display().to_string();
        scan_source(&label, &source, &mut report);
    }

    // The scanner must actually see the row structs; an empty scan proves nothing.
    assert!(
        report.in_scope_structs.iter().any(|name| name == "User"),
        "scan found no `User` row struct; the parser no longer recognises this codebase's derives"
    );
    assert!(report.unsupported.is_empty(), "scanner cannot classify:\n{}", report.unsupported.join("\n"));

    let allowed = |key: &str| ALLOWLIST.iter().any(|(entry, _)| *entry == key);
    let violations: Vec<String> = report
        .unguarded
        .iter()
        .filter(|(key, _)| !allowed(key.as_str()))
        .map(|(key, location)| {
            format!("{key} ({location}) needs #[serde(skip_serializing)] or an ALLOWLIST entry with a reason")
        })
        .collect();
    assert!(violations.is_empty(), "sensitive database fields would be serialised:\n{}", violations.join("\n"));

    let stale: Vec<&str> = ALLOWLIST
        .iter()
        .map(|(entry, _)| *entry)
        .filter(|entry| !report.unguarded.iter().any(|(key, _)| key == entry))
        .collect();
    assert!(
        stale.is_empty(),
        "stale ALLOWLIST entries (no unguarded sensitive field matches them; remove them):\n{}",
        stale.join("\n")
    );
}

#[test]
fn sensitive_field_scan_reports_unguarded_and_ignores_guarded() {
    let source = r#"
#[derive(
    Debug,
    Clone,
    Serialize,
    Deserialize,
    sqlx::FromRow,
)]
pub struct Leaky {
    pub id: Uuid,
    /// Doc comments between attributes and the field are fine.
    pub token_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

#[derive(Debug, Serialize, FromRow)]
pub(crate) struct Guarded {
    #[serde(skip_serializing)]
    pub token_hash: String,
    #[serde(skip_serializing, default)]
    /// Doc comment after the attribute.
    pub api_key_nonce: Vec<u8>,
    #[serde(skip)] pub password: String,
    public_api_key: String,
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

    let keys: Vec<&str> = report.unguarded.iter().map(|(key, _)| key.as_str()).collect();
    // `skip_serializing_if` only skips sometimes, so it does not count as a guard.
    assert_eq!(keys, ["Leaky.token_hash", "Leaky.refresh_token", "Guarded.public_api_key"]);
    assert_eq!(report.in_scope_structs, ["Leaky", "Guarded"]);
    assert!(report.unsupported.is_empty());
}

#[test]
fn sensitive_field_scan_uses_rust_declarations_and_exact_serde_options() {
    let source = r#"
mod rows {
    #[derive(serde::Serialize, sqlx::FromRow)]
    /* Retained by rustfmt between the derive and declaration. */
    pub(crate) struct Commented {
        #[doc = "a brace } in an attribute is ordinary text"]
        pub r#token_hash: String,
    }

    #[derive(serde::Serialize, sqlx::FromRow)]
    struct Renamed {
        #[serde(rename = "meta,skip,value")]
        password: String,
        #[serde(rename(serialize = "token_alias"), skip_serializing)]
        access_token: String,
    }
}
"#;
    let mut report = ScanReport::default();
    scan_source("fixture.rs", source, &mut report);
    let keys: Vec<&str> = report.unguarded.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["Commented.token_hash", "Renamed.password"]);
    assert_eq!(report.in_scope_structs, ["Commented", "Renamed"]);
    assert!(report.unsupported.is_empty());
}

#[test]
fn sensitive_field_scan_refuses_cfg_attr_derives() {
    let source = r#"
#[cfg_attr(feature = "db", cfg_attr(unix, derive(sqlx::FromRow)))]
#[derive(Serialize)]
pub struct Conditional {
    pub token_hash: String,
}
"#;
    let mut report = ScanReport::default();
    scan_source("fixture.rs", source, &mut report);
    assert_eq!(report.unsupported.len(), 1, "a cfg_attr derive must fail loudly, not be skipped");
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

fn scan_source(label: &str, source: &str, report: &mut ScanReport) {
    match syn::parse_file(source) {
        Ok(file) => RowScanner { label, report }.visit_file(&file),
        Err(error) => report.unsupported.push(format!("{label}: {error}")),
    }
}

struct RowScanner<'a> {
    label: &'a str,
    report: &'a mut ScanReport,
}

impl<'ast> Visit<'ast> for RowScanner<'_> {
    fn visit_item_struct(&mut self, item: &'ast ItemStruct) {
        let name = item.ident.unraw();
        if item.attrs.iter().any(|attr| attr.path().is_ident("cfg_attr") && conditional_row_derive(&attr.meta)) {
            let line = item.ident.span().start().line;
            self.report.unsupported.push(format!("{}:{line} {name} has a conditional row derive", self.label));
        }

        let derives: Vec<RustPath> = item.attrs.iter().flat_map(|attr| derive_names(&attr.meta)).collect();
        if let Fields::Named(fields) = &item.fields
            && derives.iter().any(|path| path_ends_in(path, "Serialize"))
            && derives.iter().any(|path| path_ends_in(path, "FromRow"))
        {
            self.report.in_scope_structs.push(name.to_string());
            for field in &fields.named {
                let ident = field.ident.as_ref().expect("named field");
                let field_name = ident.unraw().to_string();
                if is_sensitive_field_name(&field_name) && !field.attrs.iter().any(is_serde_skip) {
                    let line = field.span().start().line;
                    self.report.unguarded.push((format!("{name}.{field_name}"), format!("{}:{line}", self.label)));
                }
            }
        }
        visit::visit_item_struct(self, item);
    }
}

fn path_ends_in(path: &RustPath, name: &str) -> bool {
    path.segments.last().is_some_and(|segment| segment.ident == name)
}

fn derive_names(meta: &Meta) -> Vec<RustPath> {
    match meta {
        Meta::List(list) if list.path.is_ident("derive") => list
            .parse_args_with(Punctuated::<RustPath, Token![,]>::parse_terminated)
            .expect("valid derive arguments")
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn meta_args(list: &MetaList) -> Punctuated<Meta, Token![,]> {
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated).expect("valid attribute arguments")
}

fn conditional_row_derive(meta: &Meta) -> bool {
    match meta {
        Meta::List(list) if list.path.is_ident("cfg_attr") => {
            meta_args(list).iter().skip(1).any(conditional_row_derive)
        }
        _ => derive_names(meta).iter().any(|path| path_ends_in(path, "Serialize") || path_ends_in(path, "FromRow")),
    }
}

fn is_serde_skip(attr: &Attribute) -> bool {
    matches!(&attr.meta, Meta::List(list) if list.path.is_ident("serde") && meta_args(list).iter().any(|meta| {
        matches!(meta, Meta::Path(path) if path.is_ident("skip") || path.is_ident("skip_serializing"))
    }))
}
