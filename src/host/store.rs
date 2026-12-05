//! The index on disk: `<folder>/.agent-knowledge/index`, plus the folder's device id.
//!
//! The index is what stops a deleted file from coming back after a restart, so it is written
//! atomically (a sibling file, then a rename) and loaded before the first scan.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use agent_sync::index::Index;
use agent_sync::model::DeviceId;

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The store in `meta_dir` (`<folder>/.agent-knowledge`).
    pub fn new(meta_dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(meta_dir)?;
        Ok(Self {
            dir: meta_dir.to_path_buf(),
        })
    }

    /// This folder's device id: made once, kept in `device`, and the same after every restart, so
    /// version vectors keep naming the same device.
    pub fn device(&self) -> io::Result<DeviceId> {
        let path = self.dir.join("device");
        if let Ok(text) = fs::read_to_string(&path)
            && let Some(device) = DeviceId::new(text.trim())
        {
            return Ok(device);
        }
        let id = hex::encode(random_bytes::<8>());
        write_atomic(&path, id.as_bytes())?;
        Ok(DeviceId::new(id).expect("hex is a valid device id"))
    }

    /// The persisted index, or a fresh one with a new epoch. An index that does not decode (a
    /// format change, a torn file) is replaced by a fresh one, and peers resend their indexes.
    pub fn load(&self, device: &DeviceId) -> Index {
        if let Ok(bytes) = fs::read(self.dir.join("index"))
            && let Ok(index) = postcard::from_bytes::<Index>(&bytes)
            && index.device() == device
        {
            return index;
        }
        Index::new(device.clone(), u64::from_le_bytes(random_bytes::<8>()))
    }

    pub fn save(&self, index: &Index) -> io::Result<()> {
        let bytes = postcard::to_allocvec(index).map_err(io::Error::other)?;
        write_atomic(&self.dir.join("index"), &bytes)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, bytes)?;
    fs::rename(&temp, path)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the OS has a random source");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_and_index_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let device = store.device().unwrap();
        assert_eq!(store.device().unwrap(), device);
        assert_eq!(device.as_str().len(), 16);

        let index = store.load(&device);
        let epoch = index.epoch();
        store.save(&index).unwrap();
        let back = store.load(&device);
        assert_eq!(back.epoch(), epoch);
    }

    #[test]
    fn a_torn_index_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let device = store.device().unwrap();
        fs::write(dir.path().join("index"), b"garbage").unwrap();
        assert_eq!(store.load(&device).max_sequence(), 0);
    }
}
