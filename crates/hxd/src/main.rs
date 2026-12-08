//! `hxd` — hacx daemon (phase 2): symbol index, leases, file watching,
//! WebSocket events for Studio and an MCP server for agents.
//!
//! Phase 0: only verifies it can open the repository.

use anyhow::Result;
use hx_core::Repo;

fn main() -> Result<()> {
    let repo = Repo::discover(std::env::current_dir()?)?;
    println!("hxd: repository at {} (daemon not implemented yet)", repo.root().display());
    Ok(())
}
