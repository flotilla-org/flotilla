//! AI utility providers and their discovery factories.
pub mod claude_api;
pub mod claude_cli;
pub mod factories;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvoyNames {
    pub name: String,
    pub branch: String,
}

#[async_trait]
pub trait AiUtility: Send + Sync {
    async fn generate_branch_name(&self, context: &str) -> Result<String, String>;

    /// Generate the coupled resource and branch names in one model request.
    async fn generate_convoy_names(&self, context: &str) -> Result<ConvoyNames, String> {
        let branch = self.generate_branch_name(context).await?;
        Ok(ConvoyNames { name: branch.replace('/', "-"), branch })
    }
}

/// The naming prompts, shared by the API and CLI utilities so both ask the same question.
pub(crate) fn branch_name_prompt(context: &str) -> String {
    format!("Suggest a short git branch name for this context. Output ONLY the branch name, nothing else. Use kebab-case: {context}")
}

pub(crate) fn convoy_names_prompt(context: &str) -> String {
    format!(
        "Suggest a coherent short convoy resource name and git branch name for this context. \
         Return ONLY JSON with string fields name and branch. Use lowercase kebab-case; the branch may contain one slash: {context}"
    )
}

/// A branch name from a naming reply, without the quotes a model may wrap it in.
pub(crate) fn parse_branch_name(output: &str) -> Result<String, String> {
    let branch = output.trim().trim_matches(|c| c == '`' || c == '"' || c == '\'').trim().to_string();
    if branch.is_empty() {
        Err("claude returned empty output".to_string())
    } else {
        tracing::info!(%branch, "ai: suggested branch name");
        Ok(branch)
    }
}

pub(crate) fn parse_convoy_names(output: &str) -> Result<ConvoyNames, String> {
    let output = output.trim().trim_matches('`').trim();
    let output = output.strip_prefix("json").map(str::trim).unwrap_or(output);
    let names: ConvoyNames = serde_json::from_str(output).map_err(|error| format!("invalid convoy names response: {error}"))?;
    if names.name.trim().is_empty() || names.branch.trim().is_empty() {
        Err("claude returned an empty convoy or branch name".to_string())
    } else {
        Ok(names)
    }
}

#[cfg(test)]
mod testing;
