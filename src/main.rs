#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::PathBuf;

use agent_knowledge::plug::{self, Agent, Bin, Homes};
use clap::{Parser, Subcommand};

/// A project knowledge base in OKF Markdown, carried by git.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve MCP over stdio for an agent harness.
    Mcp {
        /// Print the server instructions and exit.
        #[arg(long)]
        instructions: bool,
    },
    /// Make a folder a knowledge base: create what is missing.
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// The content folder, relative to <dir>.
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Check the nearest base against OKF. Fails only on errors.
    Lint {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Check every base below <dir>.
        #[arg(long)]
        all: bool,
        /// Rewrite the indexes that differ.
        #[arg(long)]
        fix: bool,
    },
    /// Register the agent-knowledge MCP server with each agent harness, and remove the skills of older
    /// versions. Safe to run again.
    Plug {
        /// Agent to plug into. Repeat for more than one. Default: every detected agent.
        #[arg(long = "agent", value_enum)]
        agents: Vec<Agent>,
    },
    /// Take the agent-knowledge MCP server out of each agent harness.
    Unplug {
        /// Agent to unplug from. Repeat for more than one. Default: every agent.
        #[arg(long = "agent", value_enum)]
        agents: Vec<Agent>,
    },
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

fn run_plug(explicit: &[Agent]) -> anyhow::Result<()> {
    let homes = Homes::from_env(env)?;
    let agents = plug::selected(explicit, |agent| homes.detected(agent));
    if agents.is_empty() {
        println!("no agent detected · use --agent claude-code|codex|agy|claude-desktop|pi");
    }
    let bin = Bin::resolve()?;
    let tools = agent_knowledge::mcp::tool_names();
    for agent in agents {
        if !homes.detected(agent) {
            println!("skipped\t{}\tnot detected", agent.label());
            continue;
        }
        let integration = homes.integration(agent);
        integration.install(&bin, &tools)?;
        println!("installed\t{}\t{}", agent.label(), integration.path().display());
        let retired = homes.remove_retired_skills(agent)?;
        if retired > 0 {
            println!("removed\t{}\t{retired} old skills", agent.label());
        }
    }
    Ok(())
}

fn run_unplug(explicit: &[Agent]) -> anyhow::Result<()> {
    let homes = Homes::from_env(env)?;
    let agents = plug::selected(explicit, |_| true);
    for agent in agents {
        let integration = homes.integration(agent);
        let removed = integration.remove()?;
        let retired = homes.remove_retired_skills(agent)?;
        if removed || retired > 0 {
            println!("removed\t{}\t{}", agent.label(), integration.path().display());
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "error".into()))
        .init();
    match Cli::parse().command {
        Command::Mcp { instructions: true } => {
            // PART0-STUB: pass the bases of the cwd once discovery exists.
            print!("{}", agent_knowledge::mcp::instructions(&[]));
            Ok(())
        }
        Command::Mcp { instructions: false } => agent_knowledge::mcp::run().await,
        Command::Init { dir, path, title, description } => todo!(),
        Command::Lint { dir, all, fix } => todo!(),
        Command::Plug { agents } => run_plug(&agents),
        Command::Unplug { agents } => run_unplug(&agents),
    }
}
