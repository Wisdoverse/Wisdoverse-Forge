use std::path::Path;

use anyhow::Result;

use agentforge_core::context_envelope::ContextEnvelope;

use super::{ContextAdapterReport, create_context_dir, write_context};

pub fn apply_claude_adapter(envelope: &ContextEnvelope, home: &Path) -> Result<ContextAdapterReport> {
    let dir = home.join(".claude");
    create_context_dir(&dir)?;
    write_context(envelope, &dir.join("CLAUDE.md"), "claude", "", envelope.degradation.clone())
}
