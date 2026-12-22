use std::path::{Path, PathBuf};

use agent_knowledge::base::Base;
use agent_knowledge::discover::{self, Discovery};
use agent_knowledge::plug::{self, Agent, Bin, Homes};
use agent_knowledge::{init, lint, mcp, text};
use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use okf_core::DateTime;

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

fn home() -> Option<PathBuf> {
    env("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

fn warn_skipped(discovery: &Discovery) {
    for (folder, reason) in &discovery.skipped {
        eprintln!("skipped config in {}: {}", text::path(folder), text::line(reason));
    }
}

fn run_init(request: &init::Request) -> anyhow::Result<()> {
    let above = discover::bases_above(&request.dir, home().as_deref())?;
    warn_skipped(&above);
    let outcome = init::init(request, &above.bases)?;
    println!("base\t{}", text::path(outcome.base.root()));
    for path in &outcome.changed {
        println!("changed\t{}", text::path(path));
    }
    for note in &outcome.notes {
        println!("note\t{note}");
    }
    Ok(())
}

/// The bases that `lint` checks: the nearest of `dir`, or with `all` every one of `dir` and below, where no
/// base and a skipped config are errors. Without `all`, a nearer config that was skipped is an error too: the
/// base further up is not the one that was asked about.
fn lint_targets(dir: &Path, all: bool, fix: bool, home: Option<&Path>) -> anyhow::Result<Vec<Base>> {
    let mut found = if all { discover::bases_below(dir)? } else { discover::bases_above(dir, home)? };
    warn_skipped(&found);
    if found.bases.is_empty() {
        bail!("no knowledge base found from {}: pass the folder of the base, or run init", dir.display());
    }
    if all && !found.skipped.is_empty() {
        bail!("{} config files were skipped, so not every base can be checked", found.skipped.len());
    }
    if !all {
        found.bases.truncate(1);
        if let Some(nearest) = found.bases.first() {
            found.refuse_if_shadowed(nearest, fix)?;
        }
    }
    Ok(found.bases)
}

fn run_lint(dir: &Path, all: bool, fix: bool) -> anyhow::Result<()> {
    let bases = lint_targets(dir, all, fix, home().as_deref())?;
    let now = DateTime::now_utc().context("the system clock is before 1970")?;
    let mut errors = 0;
    for base in &bases {
        println!("base\t{}", text::path(base.root()));
        let report = lint::lint(base, fix, now)?;
        for path in &report.fixed {
            println!("fixed\t{}", text::path(path));
        }
        for finding in &report.findings {
            println!("{}", text::line(&finding.to_string()));
        }
        println!("{}", report.summary());
        errors += report.errors();
    }
    if errors > 0 {
        bail!("{errors} {}", if errors == 1 { "error" } else { "errors" });
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr: in `mcp` mode stdout carries the protocol only.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "error".into()))
        .init();
    let cwd = || std::env::current_dir().ok();
    match Cli::parse().command {
        Command::Mcp { instructions: true } => {
            let found = cwd().and_then(|cwd| discover::bases_above(&cwd, home().as_deref()).ok());
            print!("{}", mcp::instructions(&found.map_or_else(Vec::new, |found| found.bases)));
            Ok(())
        }
        Command::Mcp { instructions: false } => mcp::run(cwd(), home()).await,
        Command::Init { dir, path, title, description } => run_init(&init::Request { dir, path, title, description }),
        Command::Lint { dir, all, fix } => run_lint(&dir, all, fix),
        Command::Plug { agents } => run_plug(&agents),
        Command::Unplug { agents } => run_unplug(&agents),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_base(folder: &Path, config: &str) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(".agent-knowledge.toml"), config).unwrap();
    }

    #[test]
    fn lint_all_fails_without_a_base_or_with_a_skipped_config() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        assert!(lint_targets(&top, true, false, None).is_err(), "no base");
        assert!(lint_targets(&top, false, false, None).is_err(), "no base");
        make_base(&top.join("a"), "version = 1\n");
        make_base(&top.join("b"), "version = 1\n");
        assert_eq!(lint_targets(&top, true, false, None).unwrap().len(), 2);
        assert_eq!(lint_targets(&top.join("a"), false, false, None).unwrap().len(), 1);
        make_base(&top.join("c"), "version = 9\n");
        assert!(lint_targets(&top, true, false, None).is_err());
        assert_eq!(lint_targets(&top.join("a"), false, false, None).unwrap().len(), 1);
    }

    #[test]
    fn lint_fails_on_errors_and_fix_repairs_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        make_base(&top, "version = 1\n");
        std::fs::create_dir_all(top.join("knowledge")).unwrap();
        std::fs::write(top.join("knowledge/a.md"), "---\ntype: Note\ntitle: A\n---\n").unwrap();
        assert!(run_lint(&top, false, false).is_err(), "no index yet");
        run_lint(&top, false, true).unwrap();
        run_lint(&top, true, false).unwrap();
    }

    #[test]
    fn lint_refuses_to_pass_over_a_nearer_skipped_config() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        make_base(&top, "version = 1\n");
        make_base(&top.join("inner"), "version = 9\n");
        std::fs::create_dir_all(top.join(".git")).unwrap();
        let inner = top.join("inner");
        let error = lint_targets(&inner, false, false, None).unwrap_err().to_string();
        assert!(error.starts_with("nothing was checked: "), "{error}");
        assert!(error.contains("inner") && error.contains("version 9"), "{error}");
        let error = lint_targets(&inner, false, true, None).unwrap_err().to_string();
        assert!(error.starts_with("nothing was changed: "), "{error}");
        assert!(lint_targets(&top, false, false, None).is_ok(), "the base itself was named");
    }

    #[test]
    fn the_command_line_parses() {
        <Cli as clap::CommandFactory>::command().debug_assert();
    }
}
