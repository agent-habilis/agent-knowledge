//! `agent-knowledge mcp`: the MCP server over stdio.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use anyhow::Result;

use crate::base::Base;

/// The name of every tool, for the harnesses that grant each one by name.
pub fn tool_names() -> Vec<String> {
    ["init", "search", "read", "write", "lint"].map(str::to_owned).to_vec()
}

/// What the server tells the agent on connect, with `bases` listed, nearest first. The pi extension reads
/// it with `mcp --instructions`.
pub fn instructions(bases: &[Base]) -> String {
    crate::agents_md::TRIGGERS.to_owned()
}

/// Serve MCP on stdin and stdout until the client goes.
pub async fn run() -> Result<()> {
    todo!()
}
