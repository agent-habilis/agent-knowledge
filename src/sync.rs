//! Two-way live sync of one folder with every other member of a mesh.
//!
//! The mesh `state` document is the file list: `{"files": {"<rel/path>": {"sha256", "ticket"}}}`.
//! It is an automerge CRDT, so concurrent writes from both sides merge, and the last write to one
//! path wins. File bytes do not fit in a gossip frame, so each entry holds a blob ticket that a
//! peer redeems against the author's blob server.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use habilis_network::membership::{self, Inspect, JoinOptions, Membership, Messaging, Request};
use habilis_network::net::direct::PayloadPath;
use habilis_network::ops::blob::{self, BlobServer, BlobTicket, ContentId};
use habilis_network::protocol::{Lookup, LookupOpts, RelayChoice, Transport};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::events::emit;
use crate::scan::{self, resolve, sha256_bytes};
use crate::watch::watch;

const MESH_NAME: &str = "agent-knowledge";
/// A safety net for a `state_changed` event that never fires, for example after a backfill.
const RECONCILE_EVERY: Duration = Duration::from_secs(2);
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Sync `root` until `shutdown` resolves. With `mesh` `None`, create a new mesh; else join it.
/// `on_ready` gets the mesh id, which is the hash that `mount` takes.
pub async fn run(
    root: PathBuf,
    mesh: Option<String>,
    on_ready: impl FnOnce(&str),
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let root = std::fs::canonicalize(&root).with_context(|| format!("no folder at {}", root.display()))?;
    let (sink, mut events) = membership::json_sink();
    let network = Network::from_env()?;
    let options = JoinOptions::default()
        .mesh(mesh)
        .name(Some(MESH_NAME.to_owned()))
        .lookup(network.lookups.clone())
        .transport(network.transports());
    let member = membership::join(&options, sink)
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let (mesh_id, nick) = wait_ready(&mut events).await?;
    emit(
        "ready",
        json!({ "mesh": mesh_id, "peer_id": nick, "root": root.display().to_string() }),
    );
    on_ready(&mesh_id);

    let blobs = BlobServer::start(network.lookup_opts(), spool_dir(), None, network.payload_path())
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let (_watcher, mut ticks) = watch(&root)?;
    let mut folder = Folder {
        root,
        member,
        blobs,
        known: HashMap::new(),
    };

    folder.reconcile().await;
    folder.publish_local().await;

    let mut every = tokio::time::interval(RECONCILE_EVERY);
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            Some(event) = events.recv() => {
                emit_membership(&event);
                // Not the event's own document: events queue up while a download runs, and an
                // older snapshot that lacks a path would delete a file that a newer one has.
                if is_remote_state_change(&event) {
                    folder.reconcile().await;
                }
            }
            Some(()) = ticks.recv() => folder.publish_local().await,
            _ = every.tick() => folder.reconcile().await,
        }
    }
    folder.blobs.shutdown().await;
    let departed = membership::depart(folder.member.node)
        .await
        .map_err(|error| anyhow!("{error}"));
    emit("stopped", json!({}));
    departed
}

/// Which lookups and transports the mesh uses. `AGENT_KNOWLEDGE_LOOKUP` overrides the public
/// default, for tests: `loopback` keeps the mesh on this machine, or a comma list of
/// `mdns`, `dht`, `relay`.
struct Network {
    lookups: Vec<Lookup>,
}

impl Network {
    fn from_env() -> Result<Self> {
        let Ok(spec) = std::env::var("AGENT_KNOWLEDGE_LOOKUP") else {
            return Ok(Self {
                lookups: vec![Lookup::Mdns, Lookup::Dht, Lookup::Relay],
            });
        };
        if spec.trim() == "loopback" {
            return Ok(Self { lookups: Vec::new() });
        }
        let lookups = spec
            .split(',')
            .map(|name| {
                name.trim()
                    .parse::<Lookup>()
                    .map_err(|error| anyhow!("AGENT_KNOWLEDGE_LOOKUP: {error}"))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { lookups })
    }

    fn has_relay(&self) -> bool {
        self.lookups.contains(&Lookup::Relay)
    }

    /// The engine default plus `Relay` when the relay is a lookup. Without it, 2 peers whose hole
    /// punch fails find each other through the relay but never link, because the relay is kept
    /// for lookup alone. `Relay` as a transport needs `Relay` as a lookup.
    fn transports(&self) -> Vec<Transport> {
        let mut transports = vec![
            Transport::Udp,
            Transport::WebRtc,
            Transport::Multihop,
            Transport::Gossip,
        ];
        if self.has_relay() {
            transports.push(Transport::Relay);
        }
        transports
    }

    fn lookup_opts(&self) -> LookupOpts {
        let relay = if self.has_relay() {
            RelayChoice::Pinned
        } else {
            RelayChoice::Disabled
        };
        LookupOpts::new(relay)
            .mdns(self.lookups.contains(&Lookup::Mdns))
            .dht(self.lookups.contains(&Lookup::Dht))
    }

    fn payload_path(&self) -> PayloadPath {
        if self.has_relay() {
            PayloadPath::RelayAllowed
        } else {
            PayloadPath::DirectOnly
        }
    }
}

/// Mirror the membership events a test cares about into the event file.
fn emit_membership(event: &str) {
    let Ok(event) = serde_json::from_str::<Value>(event) else {
        return;
    };
    match event["kind"].as_str() {
        Some("joined") => emit("peer_joined", json!({ "nick": event["nick"], "key": event["key"] })),
        Some("left") => emit("peer_left", json!({ "nick": event["nick"], "key": event["key"] })),
        _ => {}
    }
}

struct Folder {
    root: PathBuf,
    member: Membership,
    blobs: BlobServer,
    /// The sha256 of each path as both the disk and the document last agreed on it.
    /// A watcher tick or a document entry that matches it is our own echo, and is skipped.
    known: HashMap<String, String>,
}

impl Folder {
    async fn publish_local(&mut self) {
        let disk = match scan::scan(&self.root) {
            Ok(disk) => disk,
            Err(error) => {
                eprintln!("scan failed: {error}");
                return emit("error", json!({ "op": "scan", "error": error.to_string() }));
            }
        };
        for (path, sha) in &disk {
            if self.known.get(path) == Some(sha) {
                continue;
            }
            match self.publish(path, sha).await {
                Ok(()) => {
                    eprintln!("↑ {path}");
                    emit("indexed", json!({ "path": path, "deleted": false, "sha256": sha }));
                    self.known.insert(path.clone(), sha.clone());
                }
                Err(error) => {
                    eprintln!("publish {path} failed: {error:#}");
                    emit(
                        "error",
                        json!({ "op": "index", "path": path, "error": format!("{error:#}") }),
                    );
                }
            }
        }
        let gone: Vec<String> = self
            .known
            .keys()
            .filter(|path| !disk.contains_key(*path))
            .cloned()
            .collect();
        for path in gone {
            match self.merge(json!({ "files": { &path: null } })).await {
                Ok(()) => {
                    eprintln!("↑ deleted {path}");
                    emit("indexed", json!({ "path": path, "deleted": true }));
                    self.known.remove(&path);
                }
                Err(error) => {
                    eprintln!("delete {path} failed: {error:#}");
                    emit(
                        "error",
                        json!({ "op": "index_delete", "path": path, "error": format!("{error:#}") }),
                    );
                }
            }
        }
    }

    async fn publish(&self, path: &str, sha: &str) -> Result<()> {
        let ticket = self
            .blobs
            .register(&self.root.join(path), ContentId::new(sha))
            .await
            .map_err(|error| anyhow!("{error}"))?;
        self.merge(json!({ "files": { path: { "sha256": sha, "ticket": ticket.encode() } } }))
            .await
    }

    async fn merge(&self, merge: Value) -> Result<()> {
        self.member
            .request(|reply| Request::Messaging(Messaging::StateMerge { merge, reply }))
            .await
            .and_then(|sent| sent)
            .map_err(|error| anyhow!("{error}"))
    }

    async fn reconcile(&mut self) {
        let Ok(text) = self
            .member
            .request(|reply| Request::Inspect(Inspect::StateJson { reply }))
            .await
        else {
            return;
        };
        if let Ok(document) = serde_json::from_str::<Value>(&text) {
            self.apply(&document).await;
        }
    }

    /// Make the disk match the document, for every path the document or `known` names.
    async fn apply(&mut self, document: &Value) {
        let empty = serde_json::Map::new();
        let files = document.get("files").and_then(Value::as_object).unwrap_or(&empty);
        for (path, entry) in files {
            let (Some(sha), Some(ticket)) = (entry["sha256"].as_str(), entry["ticket"].as_str()) else {
                continue;
            };
            if self.known.get(path).map(String::as_str) == Some(sha) {
                continue;
            }
            match self.download(path, sha, ticket).await {
                Ok(()) => {
                    eprintln!("↓ {path}");
                    emit("committed", json!({ "path": path, "sha256": sha }));
                    self.known.insert(path.clone(), sha.to_owned());
                }
                Err(error) => {
                    eprintln!("download {path} failed: {error:#}");
                    emit(
                        "error",
                        json!({ "op": "download", "path": path, "error": format!("{error:#}") }),
                    );
                }
            }
        }
        let gone: Vec<String> = self
            .known
            .keys()
            .filter(|path| !files.contains_key(*path))
            .cloned()
            .collect();
        for path in gone {
            let synced = self.known.remove(&path);
            let Some(local) = resolve(&self.root, &path) else {
                continue;
            };
            // Keep a local edit that no peer has seen yet; the next tick publishes it again.
            if file_sha(&local).is_some() && file_sha(&local) == synced {
                let _ = std::fs::remove_file(&local);
                eprintln!("↓ deleted {path}");
                emit("removed", json!({ "path": path }));
            }
        }
    }

    async fn download(&self, path: &str, sha: &str, ticket: &str) -> Result<()> {
        let local = resolve(&self.root, path).with_context(|| format!("unsafe path {path:?}"))?;
        if file_sha(&local).as_deref() == Some(sha) {
            return Ok(());
        }
        let ticket = BlobTicket::decode(ticket).map_err(|error| anyhow!("{error}"))?;
        let mut bytes = Vec::new();
        tokio::time::timeout(FETCH_TIMEOUT, blob::fetch(&ticket, &mut bytes, None))
            .await
            .context("fetch timed out")?
            .map_err(|error| anyhow!("{error}"))?;
        if sha256_bytes(&bytes) != sha {
            bail!("content does not match its sha256");
        }
        if let Some(parent) = local.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        write_atomic(&local, &bytes).await
    }
}

/// Write through a hidden sibling and rename it, so an editor never sees half a file.
/// The scanner skips hidden names, so the temp file never gets published.
async fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.agent-knowledge"));
    tokio::fs::write(&temp, bytes).await?;
    tokio::fs::rename(&temp, path).await?;
    Ok(())
}

fn file_sha(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| sha256_bytes(&bytes))
}

/// The mesh id and this member's nickname, from the membership's `ready` event.
async fn wait_ready(events: &mut mpsc::UnboundedReceiver<String>) -> Result<(String, String)> {
    while let Some(event) = events.recv().await {
        let event: Value = serde_json::from_str(&event)?;
        if event["kind"] == "ready" {
            let mesh = event["mesh"]
                .as_str()
                .map(str::to_owned)
                .context("ready event without a mesh id")?;
            return Ok((mesh, event["nick"].as_str().unwrap_or_default().to_owned()));
        }
    }
    bail!("the mesh stopped before it was ready")
}

fn is_remote_state_change(event: &str) -> bool {
    serde_json::from_str::<Value>(event)
        .is_ok_and(|event| event["kind"] == "state_changed" && event["channel"] == "state" && event["is_self"] == false)
}

fn spool_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let instance = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("agent-knowledge-{}-{instance}", std::process::id()))
}
