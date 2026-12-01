//! Source-scanning guard for the "sensitive fields are never serialised" rule
//! (AGENTS.md, Security Contracts).
//!
//! Scope: every struct in `rust/crates/*/src` that derives BOTH `Serialize` and
//! `FromRow` — the database row structs, where secrets at rest live. A field
//! whose name looks sensitive must carry `#[serde(skip_serializing)]` or
//! `#[serde(skip)]`, unless `Struct.field` is in [`ALLOWLIST`] with a reason.
//! A stale allowlist entry (one that no longer matches an unguarded sensitive
//! field) also fails, so the list cannot rot.

use std::fs;
use std::path::{Path, PathBuf};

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
fn sensitive_field_scan_refuses_cfg_attr_derives() {
    let source = r#"
#[cfg_attr(feature = "db", derive(sqlx::FromRow))]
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

/// Line-oriented scan: collects outer attributes, finds `struct Name {`, then
/// checks each named field with the attributes that precede it.
fn scan_source(label: &str, source: &str, report: &mut ScanReport) {
    let lines: Vec<&str> = source.lines().collect();
    let mut attrs: Vec<String> = Vec::new();
    let mut partial = String::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index].trim();
        index += 1;
        let rest = take_attributes(line, &mut partial, &mut attrs);
        if rest.is_empty() || rest.starts_with("//") {
            continue;
        }
        let Some(name) = struct_name(rest) else {
            attrs.clear();
            continue;
        };
        let item_attrs = std::mem::take(&mut attrs);

        // Find the body: the header may continue (generics, where-clauses) until `{` or `;`.
        let mut header = rest.to_string();
        while !header.contains('{') && !header.contains(';') && index < lines.len() {
            header.push_str(lines[index].trim());
            index += 1;
        }
        let braced = header.find('{').is_some_and(|brace| header.find(';').is_none_or(|semi| brace < semi));

        if item_attrs
            .iter()
            .any(|attr| attr.contains("cfg_attr") && (attr.contains("Serialize") || attr.contains("FromRow")))
        {
            report.unsupported.push(format!("{label}:{index} {name} derives via cfg_attr; extend the scanner"));
            continue;
        }
        let derives: Vec<&str> = item_attrs.iter().flat_map(|attr| derive_names(attr)).collect();
        if !(derives.contains(&"Serialize") && derives.contains(&"FromRow") && braced) {
            continue;
        }
        report.in_scope_structs.push(name.to_string());

        let mut depth = brace_delta(&header);
        let mut field_attrs: Vec<String> = Vec::new();
        let mut field_partial = String::new();
        while depth > 0 && index < lines.len() {
            let body_line = lines[index].trim();
            index += 1;
            let at_field_level = depth == 1;
            depth += brace_delta(body_line);
            if !at_field_level {
                continue;
            }
            let rest = take_attributes(body_line, &mut field_partial, &mut field_attrs);
            if rest.is_empty() || rest.starts_with("//") {
                continue;
            }
            if let Some(field) = field_name(rest)
                && is_sensitive_field_name(field)
                && !field_attrs.iter().any(|attr| is_serde_skip(attr))
            {
                report.unguarded.push((format!("{name}.{field}"), format!("{label}:{index}")));
            }
            field_attrs.clear();
        }
    }
    if !partial.is_empty() {
        report.unsupported.push(format!("{label}: attribute never closes; the scanner lost track of brackets"));
    }
}

/// Consumes leading `#[...]` attributes (possibly spanning lines via `partial`)
/// into `attrs` and returns the remainder of the line. Doc comments are kept
/// out of `attrs` without discarding the attributes collected so far.
fn take_attributes<'a>(line: &'a str, partial: &mut String, attrs: &mut Vec<String>) -> &'a str {
    let mut rest = line;
    if !partial.is_empty() {
        partial.push(' ');
        partial.push_str(rest);
        if bracket_balance(partial) > 0 {
            return "";
        }
        attrs.push(std::mem::take(partial));
        return "";
    }
    while rest.starts_with("#[") {
        let mut depth = 0i32;
        let end = rest.char_indices().find_map(|(position, character)| {
            match character {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => return None,
            }
            (depth == 0).then_some(position)
        });
        match end {
            Some(end) => {
                attrs.push(rest[..=end].to_string());
                rest = rest[end + 1..].trim_start();
            }
            None => {
                partial.push_str(rest);
                return "";
            }
        }
    }
    if rest.starts_with("///") || rest.starts_with("//!") { "" } else { rest }
}

fn bracket_balance(text: &str) -> i32 {
    text.chars().map(|character| i32::from(character == '[') - i32::from(character == ']')).sum()
}

fn brace_delta(line: &str) -> i32 {
    line.chars().map(|character| i32::from(character == '{') - i32::from(character == '}')).sum()
}

/// `Name` from `[pub[(..)]] struct Name ...`.
fn struct_name(line: &str) -> Option<&str> {
    let after_visibility = strip_visibility(line);
    let after = after_visibility.strip_prefix("struct ")?;
    let end = after.find(|character: char| !(character.is_alphanumeric() || character == '_')).unwrap_or(after.len());
    (end > 0).then(|| &after[..end])
}

/// `field` from `[pub[(..)]] field: Type,` (raw identifiers lose their `r#`).
fn field_name(line: &str) -> Option<&str> {
    let after = strip_visibility(line);
    let (name, _) = after.split_once(':')?;
    let name = name.trim();
    let name = name.strip_prefix("r#").unwrap_or(name);
    name.chars().all(|character| character.is_alphanumeric() || character == '_').then_some(name)
}

fn strip_visibility(line: &str) -> &str {
    let Some(after_pub) = line.strip_prefix("pub") else {
        return line;
    };
    if let Some(scoped) = after_pub.strip_prefix('(') {
        scoped.split_once(')').map_or(line, |(_, rest)| rest.trim_start())
    } else if after_pub.starts_with(char::is_whitespace) {
        after_pub.trim_start()
    } else {
        // A private field such as `public_key: String`, not a visibility keyword.
        line
    }
}

/// Last path segment of every name in `#[derive(...)]`.
fn derive_names(attr: &str) -> Vec<&str> {
    let Some(inner) = attr.strip_prefix("#[").and_then(|body| body.trim_start().strip_prefix("derive")) else {
        return Vec::new();
    };
    let inner = inner.trim_start().trim_start_matches('(');
    let inner = inner.rsplit_once(')').map_or(inner, |(list, _)| list);
    inner
        .split(',')
        .map(|name| name.trim().rsplit("::").next().unwrap_or_default().trim())
        .filter(|name| !name.is_empty())
        .collect()
}

/// `#[serde(skip)]` or `#[serde(skip_serializing, ...)]`; `skip_serializing_if` does not count.
fn is_serde_skip(attr: &str) -> bool {
    let Some(inner) = attr.strip_prefix("#[").and_then(|body| body.trim_start().strip_prefix("serde")) else {
        return false;
    };
    inner
        .trim_start()
        .trim_start_matches('(')
        .split(',')
        .map(|arg| arg.split('=').next().unwrap_or_default().trim().trim_end_matches([')', ']']).trim())
        .any(|key| key == "skip" || key == "skip_serializing")
}
