//! `flotilla-people`, beside `flotilla`, which hands `flotilla people` to it (#5370).

use clap::Parser;
use color_eyre::{eyre::eyre, Result};
use flotilla_client::sibling::{check_parent_build, PARENT_BUILD_ENV};

fn main() -> Result<()> {
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    color_eyre::install()?;
    let parent = std::env::var(PARENT_BUILD_ENV).ok();
    check_parent_build("flotilla-people", parent.as_deref(), env!("FLOTILLA_BUILD_ID")).map_err(|error| eyre!(error))?;
    let args = flotilla_people::cli::Args::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    if let Err(reason) = runtime.block_on(flotilla_people::cli::run(args)) {
        eprintln!("{reason}");
        std::process::exit(1);
    }
    Ok(())
}
