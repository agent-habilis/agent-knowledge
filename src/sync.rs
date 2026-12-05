//! Two-way live sync of one folder with every other member of a mesh.
//!
//! The mesh does discovery and trust: members find each other through it, and each publishes its
//! sync device id and endpoint address in its own slice of the state document. The files move
//! over the `agent-sync` protocol on a separate iroh endpoint (see `host::net`): index exchange
//! with version vectors and tombstones, then content-addressed chunks. One task owns the engine
//! and carries out what it asks for with the disk adapter.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_sync::engine::{Action, Engine, Event};
use agent_sync::ignore::Ignore;
use agent_sync::model::DeviceId;
use agent_sync::protocol::{Message, encode};
use anyhow::{Context, Result, anyhow, bail};
use habilis_network::iroh::{Endpoint, EndpointAddr, EndpointId};
use habilis_network::membership::{self, Inspect, JoinOptions, Membership, Messaging, Request};
use habilis_network::protocol::{Lookup, LookupOpts, RelayChoice, Transport};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::events::emit;
use crate::host::disk::Disk;
use crate::host::net::{self, Link};
use crate::host::store::Store;
use crate::watch::watch;

const MESH_NAME: &str = "agent-knowledge";
/// Every folder shared over one mesh is the same folder.
const FOLDER: &str = "agent-knowledge";
const IGNORE_FILE: &str = ".agentignore";
/// The safety net under the watcher: a rescan, a fresh read of the peer directory, a redial.
const TICK: Duration = Duration::from_secs(2);
/// A peer that leaves more than this many bytes of our answers unread is flooding us with
/// requests; it is disconnected. An honest peer keeps at most 16 chunk requests in flight.
const MAX_QUEUED_BYTES: usize = 32 * 1024 * 1024;
/// A published address dated further ahead than this is ignored: it would pin itself as the
/// newest entry for its device.
const MAX_CLOCK_AHEAD_MS: u64 = 60_000;
/// Persisting the index is debounced to this.
const PERSIST_EVERY: Duration = Duration::from_secs(1);

/// Sync `root` until `shutdown` resolves. With `mesh` `None`, create a new mesh; else join it.
/// `on_ready` gets the mesh id, which is the hash that `mount` takes.
pub async fn run(
    root: PathBuf,
    mesh: Option<String>,
    on_ready: impl FnOnce(&str),
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let root = std::fs::canonicalize(&root).with_context(|| format!("no folder at {}", root.display()))?;
    let disk = Disk::open(root.clone())?;
    let store = Store::new(&disk.meta_dir())?;
    let device = store.device()?;
    let index = store.load(&device);

    let (sink, mut mesh_events) = membership::json_sink();
    let network = Network::from_env()?;
    let options = JoinOptions::default()
        .mesh(mesh)
        .name(Some(MESH_NAME.to_owned()))
        .lookup(network.lookups.clone())
        .transport(network.transports());
    let member = membership::join(&options, sink)
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let mesh_id = wait_ready(&mut mesh_events).await?;
    let endpoint = net::bind(&network.lookup_opts()).await?;
    emit(
        "ready",
        json!({ "mesh": mesh_id, "peer_id": device.as_str(), "root": root.display().to_string() }),
    );
    on_ready(&mesh_id);

    let (inputs, mut input_rx) = mpsc::unbounded_channel();
    let directory = Directory::default();
    spawn_accept_loop(endpoint.clone(), device.clone(), directory.clone(), inputs.clone());

    let (_watcher, mut ticks) = watch(&root)?;
    let mut host = Host {
        engine: Engine::new(FOLDER, index, load_ignore(&disk)),
        disk,
        store,
        device,
        member,
        endpoint,
        directory,
        inputs,
        links: BTreeMap::new(),
        dialing: BTreeSet::new(),
        next_generation: 0,
        published: Value::Null,
        dirty: false,
        failed_writes: BTreeSet::new(),
    };

    host.publish_address().await;
    host.refresh_directory().await;
    host.scan();

    let mut tick = tokio::time::interval(TICK);
    let mut persist = tokio::time::interval(PERSIST_EVERY);
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            Some(()) = ticks.recv() => host.scan(),
            Some(input) = input_rx.recv() => host.input(input),
            Some(event) = mesh_events.recv() => {
                emit_membership(&event);
                if is_remote_state_change(&event) {
                    host.refresh_directory().await;
                }
            }
            _ = tick.tick() => {
                host.scan();
                host.publish_address().await;
                host.refresh_directory().await;
            }
            _ = persist.tick() => host.persist(),
        }
    }
    host.dirty = true;
    host.persist();
    host.links.clear();
    host.endpoint.close().await;
    let departed = membership::depart(host.member.node)
        .await
        .map_err(|error| anyhow!("{error}"));
    emit("stopped", json!({}));
    departed
}

/// What the network tasks tell the engine task.
enum Input {
    Linked {
        peer: DeviceId,
        link: Link,
    },
    DialFailed {
        endpoint: EndpointId,
    },
    Message {
        peer: DeviceId,
        generation: u64,
        message: Message,
    },
    Gone {
        peer: DeviceId,
        generation: u64,
    },
}

/// The peers the mesh state lists: their sync device and endpoint address. Shared with the accept
/// loop, which admits only endpoints listed here.
#[derive(Clone, Default)]
struct Directory(Arc<Mutex<BTreeMap<DeviceId, (EndpointId, EndpointAddr)>>>);

impl Directory {
    fn device_of(&self, endpoint: EndpointId) -> Option<DeviceId> {
        let map = self.0.lock().ok()?;
        map.iter()
            .find(|(_, (id, _))| *id == endpoint)
            .map(|(device, _)| device.clone())
    }

    fn snapshot(&self) -> BTreeMap<DeviceId, (EndpointId, EndpointAddr)> {
        self.0.lock().map(|map| map.clone()).unwrap_or_default()
    }

    fn replace(&self, entries: BTreeMap<DeviceId, (EndpointId, EndpointAddr)>) {
        if let Ok(mut map) = self.0.lock() {
            *map = entries;
        }
    }
}

/// One live connection: frames for it go to `send`.
struct LinkHandle {
    generation: u64,
    send: mpsc::UnboundedSender<Vec<u8>>,
    /// Bytes handed to `send` and not written to the wire yet.
    queued: Arc<AtomicUsize>,
    /// The peer's endpoint. A peer that restarts comes back on a new one.
    remote: EndpointId,
}

struct Host {
    engine: Engine,
    disk: Disk,
    store: Store,
    device: DeviceId,
    member: Membership,
    endpoint: Endpoint,
    directory: Directory,
    inputs: mpsc::UnboundedSender<Input>,
    links: BTreeMap<DeviceId, LinkHandle>,
    /// Endpoints with a dial in flight. Keyed by endpoint, so a slow dial to a peer's dead
    /// endpoint does not hold back a dial to its new one.
    dialing: BTreeSet<EndpointId>,
    next_generation: u64,
    /// The address last merged into the mesh state, so it is only rewritten when it changes.
    published: Value,
    /// The engine asked for a persist since the last save.
    dirty: bool,
    /// Paths with a staging write that failed: their next commit is refused.
    failed_writes: BTreeSet<String>,
}

impl Host {
    fn scan(&mut self) {
        let actions = self.engine.set_ignore(load_ignore(&self.disk));
        self.run(actions);
        let scan = tokio::task::block_in_place(|| self.disk.scan(self.engine.index()));
        let scan = match scan {
            Ok(scan) => scan,
            Err(error) => {
                eprintln!("scan failed: {error}");
                return emit("error", json!({ "op": "scan", "error": error.to_string() }));
            }
        };
        if scan.rehashed > 0 {
            emit("scan", json!({ "walked": scan.walked, "rehashed": scan.rehashed }));
        }
        let actions = self.engine.local_scan(scan.observed, now_secs());
        self.run(actions);
    }

    fn input(&mut self, input: Input) {
        match input {
            Input::Linked { peer, link } => {
                let remote = link.connection.remote_id();
                self.dialing.remove(&remote);
                if self
                    .directory
                    .snapshot()
                    .get(&peer)
                    .is_some_and(|(current, _)| *current != remote)
                {
                    // A slow dial that finished after the peer moved to a new endpoint.
                    link.connection.close(5u32.into(), b"stale endpoint");
                    return;
                }
                if self.links.remove(&peer).is_some() {
                    // A new link from a linked device is a reconnect: the old one is dead (its
                    // process crashed and QUIC has not timed it out yet). Only the lower id dials,
                    // so this is not a race between two live links. The new one replaces it.
                    emit("peer_disconnected", json!({ "peer": peer.as_str() }));
                    let actions = self.engine.peer_disconnected(&peer);
                    self.run(actions);
                }
                let generation = self.next_generation;
                self.next_generation += 1;
                let (send, outgoing) = mpsc::unbounded_channel();
                let queued = Arc::new(AtomicUsize::new(0));
                self.links.insert(
                    peer.clone(),
                    LinkHandle {
                        generation,
                        send,
                        queued: queued.clone(),
                        remote,
                    },
                );
                let inputs = self.inputs.clone();
                let from = peer.clone();
                tokio::spawn(async move {
                    let messages = inputs.clone();
                    let reader_peer = from.clone();
                    let result = net::drive(link, outgoing, queued, move |message| {
                        let _ = messages.send(Input::Message {
                            peer: reader_peer.clone(),
                            generation,
                            message,
                        });
                    })
                    .await;
                    if let Err(error) = result {
                        eprintln!("link to {from} ended: {error:#}");
                    }
                    let _ = inputs.send(Input::Gone { peer: from, generation });
                });
                emit("peer_connected", json!({ "peer": peer.as_str() }));
                let actions = self.engine.peer_connected(peer);
                self.run(actions);
            }
            Input::DialFailed { endpoint } => {
                self.dialing.remove(&endpoint);
            }
            Input::Message {
                peer,
                generation,
                message,
            } => {
                if self.links.get(&peer).is_some_and(|link| link.generation == generation) {
                    let actions = self.engine.message(&peer, message, now_secs());
                    self.run(actions);
                }
            }
            Input::Gone { peer, generation } => {
                if self.links.get(&peer).is_some_and(|link| link.generation == generation) {
                    self.links.remove(&peer);
                    emit("peer_disconnected", json!({ "peer": peer.as_str() }));
                    let actions = self.engine.peer_disconnected(&peer);
                    self.run(actions);
                }
            }
        }
    }

    /// Carry out the engine's actions, feeding results back until it asks for nothing more.
    fn run(&mut self, actions: Vec<Action>) {
        // Disk work runs here: tell the runtime, so the network tasks keep moving meanwhile.
        tokio::task::block_in_place(|| {
            let mut queue: VecDeque<Action> = actions.into();
            while let Some(action) = queue.pop_front() {
                queue.extend(self.act(action));
            }
        });
    }

    fn act(&mut self, action: Action) -> Vec<Action> {
        let now = now_secs();
        match action {
            Action::Send { to, message } => {
                match (self.links.get(&to), encode(&message)) {
                    (Some(link), Ok(frame)) => {
                        let queued = link.queued.fetch_add(frame.len(), Ordering::Relaxed) + frame.len();
                        let _ = link.send.send(frame);
                        if queued > MAX_QUEUED_BYTES {
                            eprintln!("disconnecting {to}: {queued} bytes of answers unread");
                            self.links.remove(&to);
                            return self.engine.peer_disconnected(&to);
                        }
                    }
                    (_, Err(error)) => eprintln!("cannot encode a message for {to}: {error}"),
                    (None, _) => {}
                }
                vec![]
            }
            Action::Disconnect { peer, reason } => {
                eprintln!("disconnecting {peer}: {reason}");
                // Dropping the sender ends the link task, which reports `Gone`.
                self.links.remove(&peer);
                self.engine.peer_disconnected(&peer)
            }
            Action::Read(read) => {
                let data = self.disk.read_chunk(&read.path, read.offset, read.len);
                self.engine.chunk_read(read, data)
            }
            Action::Stage { path, size } => {
                self.failed_writes.remove(&path);
                if let Err(error) = self.disk.stage(&path, size) {
                    emit(
                        "error",
                        json!({ "op": "stage", "path": path, "error": error.to_string() }),
                    );
                }
                vec![]
            }
            Action::Write { path, offset, data } => {
                if let Err(error) = self.disk.write(&path, offset, &data) {
                    emit(
                        "error",
                        json!({ "op": "write", "path": path, "error": error.to_string() }),
                    );
                    // The engine's contract: the next commit of this path must fail.
                    self.failed_writes.insert(path);
                }
                vec![]
            }
            Action::Commit {
                path,
                expect,
                conflict_copy,
                mtime_ns,
                executable,
            } => {
                let outcome = if self.failed_writes.remove(&path) {
                    self.disk.unstage(&path);
                    agent_sync::engine::Outcome::Failed
                } else {
                    self.disk.commit(
                        &path,
                        &expect,
                        conflict_copy.as_deref(),
                        mtime_ns,
                        executable,
                        self.known(&path, &expect),
                    )
                };
                self.engine.done(&path, outcome, now)
            }
            Action::MakeDir {
                path,
                expect,
                conflict_copy,
            } => {
                let outcome = self.disk.make_dir(&path, &expect, conflict_copy.as_deref());
                self.engine.done(&path, outcome, now)
            }
            Action::Remove { path, expect } => {
                let outcome = self.disk.remove(&path, &expect, self.known(&path, &expect));
                self.engine.done(&path, outcome, now)
            }
            Action::Unstage { path } => {
                self.disk.unstage(&path);
                vec![]
            }
            Action::Persist => {
                self.dirty = true;
                vec![]
            }
            Action::Event(event) => {
                report(&event);
                vec![]
            }
        }
    }

    /// The size and mtime the index holds for the file `expect` names, so the disk can confirm it
    /// is unchanged without rehashing it.
    fn known(&self, path: &str, expect: &agent_sync::engine::Expect) -> Option<(u64, i128)> {
        let agent_sync::engine::Expect::File(root) = expect else {
            return None;
        };
        self.engine
            .index()
            .get(path)
            .filter(|info| !info.deleted && &info.root == root)
            .map(|info| (info.size, info.mtime_ns))
    }

    fn persist(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Err(error) = self.store.save(self.engine.index()) {
            eprintln!("cannot save the index: {error}");
            emit("error", json!({ "op": "persist", "error": error.to_string() }));
        }
    }

    /// Merge this device's id and endpoint address into our slice of the mesh state, when it
    /// changed since the last merge.
    async fn publish_address(&mut self) {
        let entry = json!({ "device": self.device.as_str(), "addr": net::address_json(&self.endpoint) });
        if entry == self.published {
            return;
        }
        // `at` orders entries for one device across slices: a restarted process writes a new
        // slice, and the old process's slice (with a dead address) can linger.
        let mut stamped = entry.clone();
        stamped["at"] = json!(now_millis());
        let merge = json!({ "sync": stamped });
        let sent = self
            .member
            .request(|reply| Request::Messaging(Messaging::StateMerge { merge, reply }))
            .await;
        match sent {
            Ok(Ok(())) => self.published = entry,
            // A refused write (rate limit) is retried on the next tick.
            Ok(Err(error)) => eprintln!("cannot publish the sync address: {error}"),
            Err(error) => eprintln!("cannot publish the sync address: {error}"),
        }
    }

    /// Read every member's sync entry from the mesh state, and dial the peers we should dial.
    async fn refresh_directory(&mut self) {
        let Ok(text) = self
            .member
            .request(|reply| Request::Inspect(Inspect::StateJson { reply }))
            .await
        else {
            return;
        };
        let Ok(document) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        // The newest entry per device wins.
        let mut newest: BTreeMap<DeviceId, (u64, (EndpointId, EndpointAddr))> = BTreeMap::new();
        for slice in document.as_object().into_iter().flat_map(|slices| slices.values()) {
            let sync = &slice["sync"];
            let Some(device) = sync["device"].as_str().and_then(DeviceId::new) else {
                continue;
            };
            if device == self.device {
                continue;
            }
            let at = sync["at"].as_u64().unwrap_or(0);
            if at > now_millis() + MAX_CLOCK_AHEAD_MS {
                continue;
            }
            if let Some(address) = net::address_from_json(&sync["addr"])
                && newest.get(&device).is_none_or(|(best, _)| at > *best)
            {
                newest.insert(device, (at, address));
            }
        }
        self.directory.replace(
            newest
                .into_iter()
                .map(|(device, (_, address))| (device, address))
                .collect(),
        );
        self.dial_missing();
    }

    /// The device with the lower id dials, so two peers do not race two connections.
    fn dial_missing(&mut self) {
        for (peer, (endpoint_id, address)) in self.directory.snapshot() {
            // A link to an endpoint the peer no longer publishes is to a process that is gone.
            if self.links.get(&peer).is_some_and(|link| link.remote != endpoint_id) {
                self.links.remove(&peer);
                emit("peer_disconnected", json!({ "peer": peer.as_str() }));
                let actions = self.engine.peer_disconnected(&peer);
                self.run(actions);
            }
            if self.device > peer || self.links.contains_key(&peer) || self.dialing.contains(&endpoint_id) {
                continue;
            }
            self.dialing.insert(endpoint_id);
            let (endpoint, me, inputs) = (self.endpoint.clone(), self.device.clone(), self.inputs.clone());
            tokio::spawn(async move {
                match net::dial(&endpoint, address, &me, &peer).await {
                    Ok(link) => {
                        let _ = inputs.send(Input::Linked { peer, link });
                    }
                    Err(error) => {
                        eprintln!("dial {peer} failed: {error:#}");
                        let _ = inputs.send(Input::DialFailed { endpoint: endpoint_id });
                    }
                }
            });
        }
    }
}

fn spawn_accept_loop(endpoint: Endpoint, device: DeviceId, directory: Directory, inputs: mpsc::UnboundedSender<Input>) {
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let (device, directory, inputs) = (device.clone(), directory.clone(), inputs.clone());
            tokio::spawn(async move {
                match net::accept(incoming, &device, |endpoint| directory.device_of(endpoint)).await {
                    Ok((peer, link)) => {
                        let _ = inputs.send(Input::Linked { peer, link });
                    }
                    Err(error) => eprintln!("refused a connection: {error:#}"),
                }
            });
        }
    });
}

fn load_ignore(disk: &Disk) -> Ignore {
    std::fs::read_to_string(disk.root().join(IGNORE_FILE))
        .map(|text| Ignore::parse(&text))
        .unwrap_or_default()
}

/// Log an engine event to stderr and the event file, under the names the e2e suite reads.
fn report(event: &Event) {
    let (name, fields) = match event {
        Event::Indexed {
            path,
            deleted,
            sequence,
        } => {
            eprintln!("↑ {}{path}", if *deleted { "deleted " } else { "" });
            ("indexed", json!({ "path": path, "deleted": deleted, "seq": sequence }))
        }
        Event::IndexSent { to, count, full } => {
            ("index_sent", json!({ "to": to.as_str(), "count": count, "full": full }))
        }
        Event::ChunkFetched { path, hash, from } => (
            "chunk_fetched",
            json!({ "path": path, "hash": hash.to_hex(), "from": from.as_str() }),
        ),
        Event::ChunkReused { path, count } => ("chunk_reused", json!({ "path": path, "count": count })),
        Event::Conflict { path, copy, winner } => {
            eprintln!("conflict on {path}: {winner} wins, copy {copy:?}");
            (
                "conflict",
                json!({ "path": path, "copy": copy, "winner": winner.as_str() }),
            )
        }
        Event::Committed { path } => {
            eprintln!("↓ {path}");
            ("committed", json!({ "path": path }))
        }
        Event::Removed { path } => {
            eprintln!("↓ deleted {path}");
            ("removed", json!({ "path": path }))
        }
        Event::Refused { path, reason } => {
            eprintln!("refused {path:?}: {reason}");
            ("refused", json!({ "path": path, "reason": reason }))
        }
        Event::Error { op, path, error } => {
            eprintln!("{op} {path:?} failed: {error}");
            ("error", json!({ "op": op, "path": path, "error": error }))
        }
    };
    emit(name, fields);
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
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

async fn wait_ready(events: &mut mpsc::UnboundedReceiver<String>) -> Result<String> {
    while let Some(event) = events.recv().await {
        let event: Value = serde_json::from_str(&event)?;
        if event["kind"] == "ready" {
            return event["mesh"]
                .as_str()
                .map(str::to_owned)
                .context("ready event without a mesh id");
        }
    }
    bail!("the mesh stopped before it was ready")
}

fn is_remote_state_change(event: &str) -> bool {
    serde_json::from_str::<Value>(event)
        .is_ok_and(|event| event["kind"] == "state_changed" && event["channel"] == "state" && event["is_self"] == false)
}
