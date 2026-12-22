use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use tracing::info;

use flotilla_provider_runtime::run;
use flotilla_provider_runtime::CommandRunner;

pub struct ClaudeCliAiUtility {
    model: String,
    claude_bin: String,
    runner: Arc<dyn CommandRunner>,
}

impl ClaudeCliAiUtility {
    pub fn new(claude_bin: String, runner: Arc<dyn CommandRunner>, model: String) -> Self {
        Self { claude_bin, runner, model }
    }

    /// Run a one-shot prompt against Claude CLI with minimal overhead.
    ///
    /// Tools, skills, and session persistence are all disabled so the only
    /// tokens consumed are the system prompt + user prompt + response.
    async fn prompt(&self, prompt: &str) -> Result<String, String> {
        let model_str = self.model.as_str();
        let args: Vec<&str> = vec![
            "--model",
            model_str,
            "--system-prompt",
            "You are a concise assistant. Output only what is asked, with no explanation or formatting.",
            "--tools",
            "",
            "--no-session-persistence",
            "--disable-slash-commands",
            "--effort",
            "low",
            "-p",
            prompt,
        ];

        run!(self.runner, &self.claude_bin, args.as_slice(), Path::new("."))
    }
}

#[async_trait]
impl super::AiUtility for ClaudeCliAiUtility {
    async fn generate_branch_name(&self, context: &str) -> Result<String, String> {
        info!("ai: generating branch name via CLI");
        super::parse_branch_name(&self.prompt(&super::branch_name_prompt(context)).await?)
    }

    async fn generate_convoy_names(&self, context: &str) -> Result<super::ConvoyNames, String> {
        info!("ai: generating convoy and branch names via CLI");
        super::parse_convoy_names(&self.prompt(&super::convoy_names_prompt(context)).await?)
    }
}
