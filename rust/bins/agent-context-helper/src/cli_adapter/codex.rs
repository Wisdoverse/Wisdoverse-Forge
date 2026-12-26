use std::path::Path;

use anyhow::Result;

use agentforge_core::context_envelope::ContextEnvelope;

use super::{ContextAdapterReport, create_context_dir, write_context};

const INTRO: &str = "These instructions are generated for Codex from the approved AgentForge context envelope.\n\n";

pub fn apply_codex_adapter(envelope: &ContextEnvelope, home: &Path) -> Result<ContextAdapterReport> {
    let dir = home.join(".codex");
    create_context_dir(&dir)?;
    write_context(envelope, &dir.join("AGENTS.md"), "codex", INTRO, envelope.degradation.clone())
}
