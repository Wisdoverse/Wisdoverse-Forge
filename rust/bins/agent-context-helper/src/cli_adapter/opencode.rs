use std::path::Path;

use anyhow::Result;

use agentforge_core::context_envelope::ContextEnvelope;

use super::{ContextAdapterReport, create_context_dir, write_context};

const INTRO: &str = concat!(
    "These instructions are generated for opencode from the approved AgentForge context envelope.\n",
    "opencode loads this file from the global ~/.config/opencode/AGENTS.md rules layer.\n\n",
);

pub fn apply_opencode_adapter(envelope: &ContextEnvelope, home: &Path) -> Result<ContextAdapterReport> {
    let dir = home.join(".config/opencode");
    create_context_dir(&dir)?;
    write_context(envelope, &dir.join("AGENTS.md"), "opencode", INTRO, envelope.degradation.clone())
}
