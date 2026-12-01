//! Resolve the Rust CLI build metadata.
//!
//! Build metadata resolution order:
//!   1. `AGENTFORGE_CLI_VERSION` / `AGENTFORGE_CLI_COMMIT` / `AGENTFORGE_CLI_DATE`
//!   2. Git-derived values from the current checkout
//!   3. Fallbacks: `dev`, `none`, `unknown`
//!
//! Exports build metadata via `cargo:rustc-env`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=AGENTFORGE_CLI_VERSION");
    println!("cargo:rerun-if-env-changed=AGENTFORGE_CLI_COMMIT");
    println!("cargo:rerun-if-env-changed=AGENTFORGE_CLI_DATE");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let build_version = resolve_build_version(&manifest_dir);
    let build_commit = resolve_build_commit(&manifest_dir);
    let build_date = resolve_build_date(&manifest_dir);

    println!("cargo:rustc-env=AGENTFORGE_CLI_VERSION={build_version}");
    println!("cargo:rustc-env=AGENTFORGE_CLI_COMMIT={build_commit}");
    println!("cargo:rustc-env=AGENTFORGE_CLI_DATE={build_date}");
    println!("cargo:rerun-if-changed=build.rs");
}

fn env_override(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn git_output(manifest_dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).current_dir(manifest_dir).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

fn resolve_build_version(manifest_dir: &Path) -> String {
    env_override("AGENTFORGE_CLI_VERSION")
        .or_else(|| git_output(manifest_dir, &["describe", "--tags", "--always", "--dirty"]))
        .unwrap_or_else(|| "dev".to_string())
}

fn resolve_build_commit(manifest_dir: &Path) -> String {
    env_override("AGENTFORGE_CLI_COMMIT")
        .or_else(|| git_output(manifest_dir, &["rev-parse", "--short=12", "HEAD"]))
        .unwrap_or_else(|| "none".to_string())
}

fn resolve_build_date(manifest_dir: &Path) -> String {
    env_override("AGENTFORGE_CLI_DATE")
        .or_else(|| git_output(manifest_dir, &["log", "-1", "--date=iso-strict", "--format=%cd"]))
        .unwrap_or_else(|| "unknown".to_string())
}
