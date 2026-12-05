//! The index: this device's view of every path, plus what each peer has announced.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::file::FileInfo;
use crate::model::DeviceId;

/// What one peer has announced, and how far into its change log we have read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerIndex {
    pub files: BTreeMap<String, FileInfo>,
    /// The highest sequence of that peer we have applied. On reconnect we ask for what follows.
    pub max_sequence: u64,
}

/// This device's index. Serializable as a whole, so a host can persist it and restore it after a
/// restart: the tombstones and cursors in it are what stop a deleted file coming back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    device: DeviceId,
    local: BTreeMap<String, FileInfo>,
    /// The last sequence handed out to a local entry.
    sequence: u64,
    peers: BTreeMap<DeviceId, PeerIndex>,
}

impl Index {
    pub fn new(device: DeviceId) -> Self {
        Self {
            device,
            local: BTreeMap::new(),
            sequence: 0,
            peers: BTreeMap::new(),
        }
    }

    pub fn device(&self) -> &DeviceId {
        &self.device
    }

    pub fn get(&self, name: &str) -> Option<&FileInfo> {
        self.local.get(name)
    }

    pub fn files(&self) -> impl Iterator<Item = &FileInfo> {
        self.local.values()
    }

    pub fn max_sequence(&self) -> u64 {
        self.sequence
    }

    /// Record a change this device made. `observed` carries the content and metadata a scan saw;
    /// its version, sequence and author are filled in here. Returns the new entry, or `None` if
    /// nothing that syncs changed (a touch, a rescan).
    pub fn record_local(&mut self, mut observed: FileInfo) -> Option<&FileInfo> {
        let previous = self.local.get(&observed.name);
        if previous.is_some_and(|previous| previous.same_content(&observed)) {
            return None;
        }
        if previous.is_none() && observed.deleted {
            // Deleting a path nobody ever announced needs no tombstone.
            return None;
        }
        let base = previous.map(|previous| previous.version.clone()).unwrap_or_default();
        observed.version = base.bumped(&self.device);
        observed.modified_by = self.device.clone();
        Some(self.commit(observed))
    }

    /// Adopt a peer's version of a path as ours, keeping its version vector (not bumping it), so
    /// it reaches our other peers with its causal history intact.
    pub fn adopt(&mut self, remote: FileInfo) -> &FileInfo {
        self.commit(remote)
    }

    /// Record a resolved conflict: the winner's content under a version that has seen both sides,
    /// bumped by us so it supersedes both.
    pub fn resolve(&mut self, mut winner: FileInfo, loser: &FileInfo) -> &FileInfo {
        winner.version = winner.version.merged(&loser.version).bumped(&self.device);
        self.commit(winner)
    }

    fn commit(&mut self, mut info: FileInfo) -> &FileInfo {
        self.sequence += 1;
        info.sequence = self.sequence;
        let name = info.name.clone();
        self.local.insert(name.clone(), info);
        &self.local[&name]
    }

    /// Every local entry with a sequence after `after`, in sequence order: the delta a peer that
    /// has seen up to `after` needs.
    pub fn since(&self, after: u64) -> Vec<FileInfo> {
        let mut changed: Vec<FileInfo> = self
            .local
            .values()
            .filter(|info| info.sequence > after)
            .cloned()
            .collect();
        changed.sort_by_key(|info| info.sequence);
        changed
    }

    pub fn peer(&self, device: &DeviceId) -> Option<&PeerIndex> {
        self.peers.get(device)
    }

    /// Store what a peer announced and move its cursor forward.
    pub fn record_peer(&mut self, device: &DeviceId, files: &[FileInfo]) {
        let peer = self.peers.entry(device.clone()).or_default();
        for info in files {
            peer.max_sequence = peer.max_sequence.max(info.sequence);
            peer.files.insert(info.name.clone(), info.clone());
        }
    }

    /// The peers that announced `name` with exactly this content root, so a chunk can be fetched
    /// from any of them, not only the device that made the version.
    pub fn holders(&self, name: &str, root: &crate::file::Digest) -> Vec<DeviceId> {
        self.peers
            .iter()
            .filter(|(_, peer)| {
                peer.files
                    .get(name)
                    .is_some_and(|info| !info.deleted && &info.root == root)
            })
            .map(|(device, _)| device.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::tests::file;
    use crate::model::Causality;

    fn dev(id: &str) -> DeviceId {
        DeviceId::new(id).unwrap()
    }

    #[test]
    fn local_changes_bump_version_and_sequence() {
        let a = dev("a");
        let mut index = Index::new(a.clone());
        let first = index.record_local(file("x", b"1", &a)).unwrap().clone();
        assert_eq!(first.version.get(&a), 1);
        assert_eq!(first.sequence, 1);

        let second = index.record_local(file("x", b"2", &a)).unwrap().clone();
        assert_eq!(second.version.get(&a), 2);
        assert_eq!(second.sequence, 2);
        assert_eq!(second.version.compare(&first.version), Causality::Greater);
    }

    #[test]
    fn an_unchanged_rescan_makes_no_new_version() {
        let a = dev("a");
        let mut index = Index::new(a.clone());
        index.record_local(file("x", b"1", &a));
        let mut touched = file("x", b"1", &a);
        touched.mtime_ns = 42;
        assert!(index.record_local(touched).is_none());
        assert_eq!(index.max_sequence(), 1);
    }

    #[test]
    fn a_delete_is_a_tombstone_with_a_newer_version() {
        let a = dev("a");
        let mut index = Index::new(a.clone());
        index.record_local(file("x", b"1", &a));
        let mut gone = file("x", b"", &a);
        gone.deleted = true;
        let tombstone = index.record_local(gone).unwrap().clone();
        assert!(tombstone.deleted);
        assert_eq!(tombstone.version.get(&a), 2);

        let mut never = file("never-seen", b"", &a);
        never.deleted = true;
        assert!(
            index.record_local(never).is_none(),
            "no tombstone for a path nobody announced"
        );
    }

    #[test]
    fn since_returns_the_delta_in_order() {
        let a = dev("a");
        let mut index = Index::new(a.clone());
        for name in ["a", "b", "c"] {
            index.record_local(file(name, name.as_bytes(), &a));
        }
        index.record_local(file("a", b"edited", &a));
        let names: Vec<_> = index.since(2).into_iter().map(|info| info.name).collect();
        assert_eq!(names, ["c", "a"]);
        assert!(index.since(index.max_sequence()).is_empty());
    }

    #[test]
    fn adopt_keeps_the_remote_version_and_resequences() {
        let (a, b) = (dev("a"), dev("b"));
        let mut index = Index::new(a);
        let mut remote = file("x", b"from b", &b);
        remote.version = remote.version.bumped(&b);
        remote.sequence = 77;
        let adopted = index.adopt(remote.clone()).clone();
        assert_eq!(adopted.version, remote.version);
        assert_eq!(adopted.sequence, 1, "our own log numbers it");
    }

    #[test]
    fn resolve_supersedes_both_sides() {
        let (a, b) = (dev("a"), dev("b"));
        let mut index = Index::new(a.clone());
        let base = crate::model::VersionVector::new().bumped(&a);
        let mut ours = file("x", b"ours", &a);
        ours.version = base.bumped(&a);
        let mut theirs = file("x", b"theirs", &b);
        theirs.version = base.bumped(&b);
        let resolved = index.resolve(theirs.clone(), &ours).clone();
        assert_eq!(resolved.version.compare(&ours.version), Causality::Greater);
        assert_eq!(resolved.version.compare(&theirs.version), Causality::Greater);
        assert_eq!(resolved.root, theirs.root);
    }

    #[test]
    fn peers_track_cursor_and_holders() {
        let (a, b, c) = (dev("a"), dev("b"), dev("c"));
        let mut index = Index::new(a);
        let mut on_b = file("x", b"data", &b);
        on_b.sequence = 5;
        let mut on_c = on_b.clone();
        on_c.sequence = 9;
        index.record_peer(&b, std::slice::from_ref(&on_b));
        index.record_peer(&c, std::slice::from_ref(&on_c));
        assert_eq!(index.peer(&b).unwrap().max_sequence, 5);
        assert_eq!(index.peer(&c).unwrap().max_sequence, 9);
        assert_eq!(index.holders("x", &on_b.root), vec![b, c]);
        assert!(index.holders("x", &crate::file::Digest([1; 32])).is_empty());
    }

    #[test]
    fn index_roundtrips_through_postcard() {
        let a = dev("a");
        let mut index = Index::new(a.clone());
        index.record_local(file("x", &vec![3u8; 70_000], &a));
        let bytes = postcard::to_allocvec(&index).unwrap();
        let back: Index = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back, index);
    }
}
