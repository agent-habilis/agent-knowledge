//! `agent-knowledge mcp`: the MCP server over stdio. An agent harness starts one per session, so the
//! bank that `share` or `mount` starts runs inside this process and stops with the session.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::stdio;
use rmcp::{ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

use crate::bank::{self, Bank, Written};
use crate::lint;
use crate::memory::{Claim, Kind, Memory};
use crate::status::{self, Status};
use crate::sync::{self, Options, Presence};

/// What the server tells the agent on connect: how to use the bank. The pi extension reads it with
/// `agent-knowledge mcp --instructions`, since pi does not pass server instructions on.
pub const INSTRUCTIONS: &str = include_str!("instructions.md");

/// How long `share` or `mount` waits for the mesh to come up.
const READY_TIMEOUT: Duration = Duration::from_secs(90);
/// How long `stop` waits for the sync to save its index and leave the mesh.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Join and leave notices kept until the next tool result shows them. The oldest go first.
const MAX_NOTICES: usize = 64;

/// The bank this session runs.
struct Running {
    kind: Kind,
    folder: PathBuf,
    mesh: String,
    nick: String,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<()>>,
    claim: Claim,
}

impl Running {
    /// Stop the sync and wait for it. One that does not stop in time is aborted and awaited, so no task is
    /// left holding the folder once the claim goes.
    async fn stop(self) -> Result<()> {
        let Running { stop, mut task, claim, .. } = self;
        let _ = stop.send(());
        let result = match tokio::time::timeout(STOP_TIMEOUT, &mut task).await {
            Ok(ended) => outcome(ended),
            Err(_) => {
                task.abort();
                let _ = task.await;
                Err(anyhow!("the sync did not stop within {}s, so it was aborted", STOP_TIMEOUT.as_secs()))
            }
        };
        drop(claim);
        result
    }
}

#[derive(Clone)]
pub struct Server {
    running: Arc<Mutex<Option<Running>>>,
    notices: Arc<StdMutex<VecDeque<String>>>,
    registry: PathBuf,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ShareArgs {
    /// The folder to share, as an absolute path.
    pub folder: String,
    /// This peer's nickname in the mesh. Omit it for a random one; never invent one.
    #[serde(default)]
    pub nickname: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MountArgs {
    /// The hash that `share` returned.
    pub hash: String,
    /// The folder to sync into, as an absolute path. It is created if missing.
    pub target: String,
    /// This peer's nickname in the mesh. Omit it for a random one; never invent one.
    #[serde(default)]
    pub nickname: Option<String>,
    /// Mount into a folder that already holds files. Those files go to every peer, so set it only when
    /// the user says so.
    #[serde(default)]
    pub allow_existing: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NoArgs {}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PathArgs {
    /// The path in the bank, such as `decisions/retry-policy.md` or `index.md`.
    pub path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WriteArgs {
    /// The concept path, such as `decisions/retry-policy.md`. Not `index.md` or `log.md`.
    pub path: String,
    /// The whole file: YAML frontmatter with a `type`, then the Markdown body.
    pub content: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RenameArgs {
    /// The concept to move.
    pub from: String,
    /// Its new path. It must not exist.
    pub to: String,
}

impl Server {
    pub fn new(registry: PathBuf) -> Self {
        Self { running: Arc::default(), notices: Arc::default(), registry }
    }

    /// Stop the bank, if one runs. The server calls it when the client goes.
    pub async fn shutdown(&self) -> Result<()> {
        match self.running.lock().await.take() {
            Some(running) => running.stop().await,
            None => Ok(()),
        }
    }

    async fn start(
        &self,
        kind: Kind,
        folder: PathBuf,
        mesh: Option<String>,
        nickname: Option<String>,
    ) -> Result<String> {
        let mut slot = self.running.lock().await;
        if let Some(running) = slot.as_ref() {
            if !running.task.is_finished() {
                bail!(
                    "this session already runs a {} bank at {}; call stop before starting another",
                    running.kind.as_str(),
                    running.folder.display()
                );
            }
            if let Some(ended) = slot.take() {
                let _ = ended.stop().await;
            }
        }
        let session = format!("mcp-{}", std::process::id());
        let entry = Memory { pid: std::process::id(), kind, folder: folder.clone() };
        let claim = Claim::acquire(&self.registry, &session, entry)?;
        let (ready_tx, ready_rx) = oneshot::channel();
        let (stop, stop_rx) = oneshot::channel::<()>();
        let notices = Arc::clone(&self.notices);
        let options =
            Options { root: folder.clone(), mesh, nickname, status_file: Some(claim.status_path().to_path_buf()) };
        let mut task = tokio::spawn(async move {
            let on_ready = move |ready: &sync::Ready| {
                let _ = ready_tx.send(ready.clone());
            };
            let on_presence = move |presence: Presence| push_notice(&notices, &presence);
            let shutdown = async {
                let _ = stop_rx.await;
            };
            sync::run(options, on_ready, on_presence, shutdown).await
        });
        let ready = tokio::select! {
            ready = ready_rx => ready.ok(),
            ended = &mut task => return Err(ended_early(ended)),
            () = tokio::time::sleep(READY_TIMEOUT) => {
                let _ = stop.send(());
                task.abort();
                let _ = task.await;
                bail!("the mesh did not come up within {}s", READY_TIMEOUT.as_secs());
            }
        };
        // The sync drops the ready sender without sending only when it fails first: report that failure.
        let Some(ready) = ready else { return Err(ended_early(task.await)) };
        let reply = match kind {
            Kind::Share => format!(
                "📚 joined as {nick}\nshared {folder}\nhash:\n{mesh}\n\nA peer mounts it with the mount tool, or `agent-knowledge mount {mesh} <folder>`.",
                nick = ready.nick,
                folder = folder.display(),
                mesh = ready.mesh,
            ),
            Kind::Mount => format!(
                "📚 joined as {nick}\nmounted at {folder}\nFiles arrive in a few seconds; edits on either side sync both ways, deletes included.",
                nick = ready.nick,
                folder = folder.display(),
            ),
        };
        *slot = Some(Running { kind, folder, mesh: ready.mesh, nick: ready.nick, stop, task, claim });
        Ok(reply)
    }

    /// The bank of the running share or mount.
    async fn bank(&self) -> Result<Bank> {
        let mut slot = self.running.lock().await;
        Ok(Bank::new(&live(&mut slot).await?.folder))
    }

    async fn status_text(&self) -> Result<String> {
        let mut slot = self.running.lock().await;
        let running = live(&mut slot).await?;
        let mut text = format!(
            "{} {} as {}\nhash: {}\n",
            running.kind.as_str(),
            running.folder.display(),
            running.nick,
            running.mesh
        );
        match Status::read(running.claim.status_path())? {
            Some(state) => {
                text.push('\n');
                text.push_str(&status::render(&state, running.kind.as_str(), status::now()));
            }
            None => {
                text.push_str("\nThe bank just started and has not written its status yet; ask again in a few seconds.")
            }
        }
        Ok(text)
    }

    /// A successful result, with the join and leave notices that came in since the last one.
    fn reply(&self, text: impl Into<String>) -> CallToolResult {
        let mut content = vec![ContentBlock::text(text)];
        content.extend(self.take_notices());
        CallToolResult::success(content)
    }

    /// A failed result: the agent reads the error and can act on it.
    fn fail(&self, error: &anyhow::Error) -> CallToolResult {
        let mut content = vec![ContentBlock::text(format!("{error:#}"))];
        content.extend(self.take_notices());
        CallToolResult::error(content)
    }

    fn answer(&self, result: Result<String>) -> CallToolResult {
        match result {
            Ok(text) => self.reply(text),
            Err(error) => self.fail(&error),
        }
    }

    fn take_notices(&self) -> Option<ContentBlock> {
        let mut notices = self.notices.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if notices.is_empty() {
            return None;
        }
        let lines: Vec<String> = notices.drain(..).collect();
        Some(ContentBlock::text(lines.join("\n")))
    }
}

#[tool_router(vis = "pub(crate)")]
impl Server {
    #[tool(
        description = "Share a folder as a new memory bank and return its hash. The folder syncs live, both ways, with every peer that mounts the hash, until this session ends or `stop`. Fails if this session already runs a bank."
    )]
    async fn share(&self, Parameters(args): Parameters<ShareArgs>) -> CallToolResult {
        let result = async {
            let folder = absolute_dir(&args.folder)?;
            if !folder.is_dir() {
                bail!("{} is not a folder", folder.display());
            }
            self.start(Kind::Share, folder, None, args.nickname).await
        };
        self.answer(result.await)
    }

    #[tool(
        description = "Join the memory bank of a hash: sync `target` with it, live and both ways, until this session ends or `stop`. Use a new or empty folder. Fails if this session already runs a bank."
    )]
    async fn mount(&self, Parameters(args): Parameters<MountArgs>) -> CallToolResult {
        let result = async {
            let target = absolute_dir(&args.target)?;
            if target.exists() && !target.is_dir() {
                bail!("{} is a file, not a folder", target.display());
            }
            if !args.allow_existing && holds_other_files(&target)? {
                bail!(
                    "{} already holds files, and they would go to every peer; use a new folder, or set allow_existing if the user agrees",
                    target.display()
                );
            }
            std::fs::create_dir_all(&target).with_context(|| format!("cannot make {}", target.display()))?;
            self.start(Kind::Mount, target, Some(args.hash.trim().to_owned()), args.nickname).await
        };
        self.answer(result.await)
    }

    #[tool(description = "Stop syncing this session's bank. The files stay where they are.")]
    async fn stop(&self, Parameters(_): Parameters<NoArgs>) -> CallToolResult {
        let result = async {
            let Some(running) = self.running.lock().await.take() else {
                bail!("this session runs no bank");
            };
            let folder = running.folder.clone();
            running.stop().await?;
            Ok(format!("stopped syncing {}; the files stay", folder.display()))
        };
        self.answer(result.await)
    }

    #[tool(
        description = "Show this session's bank: its folder and hash, the peers in the mesh and how each is reached, the files it holds, and the last changes that synced."
    )]
    async fn status(&self, Parameters(_): Parameters<NoArgs>) -> CallToolResult {
        self.answer(self.status_text().await)
    }

    #[tool(description = "List the concepts in the bank, with the type, title, and description of each, as JSON.")]
    async fn list(&self, Parameters(_): Parameters<NoArgs>) -> CallToolResult {
        let result = async {
            let entries = self.bank().await?.list()?;
            Ok(serde_json::to_string_pretty(&entries)?)
        };
        self.answer(result.await)
    }

    #[tool(description = "Read one file of the bank: a concept, a folder's `index.md`, or `log.md`.")]
    async fn read(&self, Parameters(args): Parameters<PathArgs>) -> CallToolResult {
        let result = async { self.bank().await?.read(&args.path) };
        self.answer(result.await)
    }

    #[tool(
        description = "Create or update one concept in the bank, then list it in its folder's `index.md` and log the change in `log.md`. Every peer gets it in a few seconds. Fails if the frontmatter has no `type`."
    )]
    async fn write(&self, Parameters(args): Parameters<WriteArgs>) -> CallToolResult {
        let result = async {
            let written = self.bank().await?.write(&args.path, &args.content, &bank::today())?;
            let verb = match written {
                Written::Created => "created",
                Written::Updated => "updated",
            };
            Ok(format!("{verb} {}; peers get it in a few seconds", args.path.trim_start_matches('/')))
        };
        self.answer(result.await)
    }

    #[tool(
        description = "Move one concept to a new path, fix both folder indexes, and log it. Only when the user asks. Returns the concepts that still link to the old path."
    )]
    async fn rename(&self, Parameters(args): Parameters<RenameArgs>) -> CallToolResult {
        let result = async {
            let links = self.bank().await?.rename(&args.from, &args.to, &bank::today())?;
            Ok(with_links(format!("moved {} to {}", args.from, args.to), &links))
        };
        self.answer(result.await)
    }

    #[tool(
        description = "Delete one concept from the bank and from every peer's copy, take it out of its folder index, and log it. Only when the user asks and confirms. Returns the concepts that still link to it."
    )]
    async fn delete(&self, Parameters(args): Parameters<PathArgs>) -> CallToolResult {
        let result = async {
            let links = self.bank().await?.delete(&args.path, &bank::today())?;
            Ok(with_links(format!("deleted {}", args.path), &links))
        };
        self.answer(result.await)
    }

    #[tool(
        description = "Check the bank against OKF v0.2. Returns one line per problem (`<severity> <path> <message>`) and a summary. Never changes a file."
    )]
    async fn lint(&self, Parameters(_): Parameters<NoArgs>) -> CallToolResult {
        let result = async {
            let bank = self.bank().await?;
            let report = lint::lint(bank.root())?;
            let mut lines: Vec<String> = report.findings.iter().map(ToString::to_string).collect();
            lines.push(report.summary());
            Ok(lines.join("\n"))
        };
        self.answer(result.await)
    }
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        config.server_info = Implementation::new("agent-knowledge", env!("CARGO_PKG_VERSION"));
        config.instructions = Some(INSTRUCTIONS.to_owned());
        config
    }
}

/// The name of every tool, for the harnesses that grant each one by name.
pub fn tool_names() -> Vec<String> {
    Server::tool_router().list_all().into_iter().map(|tool| tool.name.into_owned()).collect()
}

/// Serve MCP on stdin and stdout until the client goes, then stop the bank.
pub async fn run(registry: PathBuf) -> Result<()> {
    let server = Server::new(registry);
    let running = server.clone().serve(stdio()).await?;
    let served = running.waiting().await;
    let stopped = server.shutdown().await;
    served?;
    stopped
}

/// The running bank, while its sync runs. A sync that ended on its own (a failed watcher, a lost folder) is
/// taken out and its error returned, so no tool writes to a folder that no longer syncs.
async fn live(slot: &mut Option<Running>) -> Result<&Running> {
    if slot.as_ref().is_some_and(|running| running.task.is_finished())
        && let Some(ended) = slot.take()
    {
        let why = match ended.stop().await {
            Ok(()) => "it ended".to_owned(),
            Err(error) => format!("{error:#}"),
        };
        bail!("the bank stopped syncing ({why}); start it again with share or mount");
    }
    slot.as_ref().ok_or_else(|| anyhow!("this session runs no bank; start one with share or mount"))
}

fn outcome(ended: Result<Result<()>, tokio::task::JoinError>) -> Result<()> {
    match ended {
        Ok(result) => result,
        Err(error) => Err(anyhow!("the sync task failed: {error}")),
    }
}

/// The error of a sync that ended before the mesh came up.
fn ended_early(ended: Result<Result<()>, tokio::task::JoinError>) -> anyhow::Error {
    match outcome(ended) {
        Ok(()) => anyhow!("the sync ended before the mesh came up"),
        Err(error) => error,
    }
}

fn push_notice(notices: &StdMutex<VecDeque<String>>, presence: &Presence) {
    let line = match presence {
        Presence::Joined(nick) => format!("📚 {nick} joined"),
        Presence::Left(nick) => format!("📚 {nick} left"),
    };
    let mut notices = notices.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if notices.len() == MAX_NOTICES {
        notices.pop_front();
    }
    notices.push_back(line);
}

fn absolute_dir(text: &str) -> Result<PathBuf> {
    let path = expand_home(text.trim());
    if !path.is_absolute() {
        bail!("{text:?} is not an absolute path");
    }
    Ok(path)
}

fn expand_home(text: &str) -> PathBuf {
    match (text.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(text),
    }
}

/// Whether `dir` holds files other than a bank's own state: a folder mounted before can be mounted again.
fn holds_other_files(dir: &Path) -> Result<bool> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", dir.display())),
    };
    for item in listing {
        let name = item?.file_name();
        if name != ".agent-knowledge" && name != ".DS_Store" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn with_links(mut text: String, links: &[String]) -> String {
    if !links.is_empty() {
        text.push_str("\nthese concepts still link to the old path:\n");
        for link in links {
            text.push_str(&format!("- {link}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_keep_the_newest() {
        let notices = StdMutex::new(VecDeque::new());
        for index in 0..MAX_NOTICES + 3 {
            push_notice(&notices, &Presence::Joined(format!("p{index}")));
        }
        let notices = notices.into_inner().unwrap();
        assert_eq!(notices.len(), MAX_NOTICES);
        assert_eq!(notices.front().unwrap(), "📚 p3 joined");
    }

    #[test]
    fn a_mount_folder_with_only_bank_state_counts_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!holds_other_files(&dir.path().join("missing")).unwrap());
        std::fs::create_dir(dir.path().join(".agent-knowledge")).unwrap();
        assert!(!holds_other_files(dir.path()).unwrap());
        std::fs::write(dir.path().join("a.md"), "x").unwrap();
        assert!(holds_other_files(dir.path()).unwrap());
    }

    #[test]
    fn folders_must_be_absolute() {
        assert!(absolute_dir("relative/x").is_err());
        assert!(absolute_dir("/tmp/x").is_ok());
    }
}
