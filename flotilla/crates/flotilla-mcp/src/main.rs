//! `flotilla-mcp`, the MCP server beside `flotilla`; `flotilla mcp` hands off to it (#4201).

use clap::Parser;
use color_eyre::{eyre::eyre, Result};
use flotilla_client::sibling::{check_parent_build, PARENT_BUILD_ENV};

fn main() -> Result<()> {
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    color_eyre::install()?;
    let parent = std::env::var(PARENT_BUILD_ENV).ok();
    check_parent_build("flotilla-mcp", parent.as_deref(), env!("FLOTILLA_BUILD_ID")).map_err(|error| eyre!(error))?;
    let args = flotilla_mcp::Args::parse();
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(flotilla_mcp::run(args))
}
