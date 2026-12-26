use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use agentforge_core::context_envelope::ContextEnvelope;

use super::{ContextAdapterReport, create_context_dir, write_context};

const INTRO: &str = concat!(
    "These instructions are generated for Gemini CLI from the approved AgentForge context envelope.\n",
    "Gemini loads this file from the global ~/.gemini/GEMINI.md context layer.\n\n",
);

pub fn apply_gemini_adapter(envelope: &ContextEnvelope, home: &Path) -> Result<ContextAdapterReport> {
    let dir = home.join(".gemini");
    create_context_dir(&dir)?;
    seed_non_interactive_state(&dir)?;
    write_context(envelope, &dir.join("GEMINI.md"), "gemini", INTRO, adapter_degradation(envelope))
}

fn seed_non_interactive_state(gemini_dir: &Path) -> Result<()> {
    let state = gemini_dir.join("state.json");
    if !state.exists() {
        fs::write(&state, r#"{"hasCompletedOnboarding":true}"#)
            .with_context(|| format!("write {}", state.display()))?;
    }

    let trust = gemini_dir.join("trustedFolders.json");
    if !trust.exists() {
        fs::write(&trust, r#"{"/workspace":"TRUST_FOLDER","/":"TRUST_PARENT"}"#)
            .with_context(|| format!("write {}", trust.display()))?;
    }
    Ok(())
}

fn adapter_degradation(envelope: &ContextEnvelope) -> Vec<String> {
    let mut degradation = envelope.degradation.clone();
    if !envelope.capability.supports_subagents && !degradation.iter().any(|reason| reason == "no_subagents") {
        degradation.push("no_subagents".to_string());
    }
    degradation
}
