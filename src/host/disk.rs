//! The engine's hands on a real folder: scan, read chunks, stage, commit, remove.
//!
//! Everything the engine asks for is checked against the disk first (`Expect`), so a local edit
//! made after the engine decided is never overwritten. Partial files live in
//! `<folder>/.agent-knowledge/staging/` until they are complete and verified.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_sync::engine::{Expect, Observed, Outcome, is_safe_path};
use agent_sync::file::{Digest, FileKind};
use agent_sync::index::Index;
use habilis_network_chunks::{CHUNK_BYTES_USIZE, ChunkMapBuilder};

/// The engine's own dir inside a synced folder. Hidden, so it never syncs.
pub const META_DIR: &str = ".agent-knowledge";

pub struct Disk {
    root: PathBuf,
}

/// What a scan saw, and how much of it had to be hashed.
pub struct Scan {
    pub observed: Vec<Observed>,
    pub walked: usize,
    pub rehashed: usize,
}

impl Disk {
    /// A disk over `root`, with the metadata dirs created and leftover staging files from a
    /// crash removed.
    pub fn open(root: PathBuf) -> io::Result<Self> {
        let disk = Self { root };
        let staging = disk.staging_dir();
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;
        Ok(disk)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.root.join(META_DIR)
    }

    fn staging_dir(&self) -> PathBuf {
        self.meta_dir().join("staging")
    }

    /// The staging file for `path`: a hash of the path, so any name fits.
    fn staging_path(&self, path: &str) -> PathBuf {
        let digest = Digest::from(habilis_network_chunks::chunk_hash(path.as_bytes()));
        self.staging_dir().join(digest.to_hex())
    }

    /// The real path for a relative engine path, or `None` if it could leave the folder: a path
    /// with an unsafe component, or one that passes through a symlink (a symlinked dir inside the
    /// folder would point a write or a read outside it).
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        if !is_safe_path(path) {
            return None;
        }
        let mut current = self.root.clone();
        for part in path.split('/') {
            current.push(part);
            match fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() => return None,
                Ok(_) => {}
                // Nothing exists from here down, so nothing below can be a symlink.
                Err(_) => break,
            }
        }
        Some(self.root.join(path))
    }

    /// Walk the folder. A file whose size and mtime match its entry in `index` keeps that entry's
    /// chunks without being read again: the index doubles as the stat cache. Hidden entries are
    /// skipped (the engine ignores them anyway), and so are symlinks.
    pub fn scan(&self, index: &Index) -> io::Result<Scan> {
        let mut scan = Scan {
            observed: Vec::new(),
            walked: 0,
            rehashed: 0,
        };
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                // A dir can vanish between the listing and the read.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let Some(name) = self.relative(&path) else { continue };
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.is_dir() {
                    stack.push(path);
                    scan.observed.push(Observed {
                        name,
                        kind: FileKind::Dir,
                        size: 0,
                        mtime_ns: 0,
                        executable: false,
                        chunks: Vec::new(),
                        root: Digest([0; 32]),
                    });
                } else if meta.is_file() {
                    scan.walked += 1;
                    let mtime_ns = mtime_ns(&meta);
                    let executable = is_executable(&meta);
                    let cached = index
                        .get(&name)
                        .filter(|info| !info.deleted && info.size == meta.len() && info.mtime_ns == mtime_ns);
                    let (chunks, root, size) = match cached {
                        Some(info) => (info.chunks.clone(), info.root, info.size),
                        None => {
                            let Ok((chunks, root, size)) = hash_file(&path) else {
                                continue;
                            };
                            scan.rehashed += 1;
                            (chunks, root, size)
                        }
                    };
                    scan.observed.push(Observed {
                        name,
                        kind: FileKind::File,
                        size,
                        mtime_ns,
                        executable,
                        chunks,
                        root,
                    });
                }
            }
        }
        Ok(scan)
    }

    fn relative(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let parts: Vec<&str> = rel
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<_>>()?;
        Some(parts.join("/"))
    }

    pub fn read_chunk(&self, path: &str, offset: u64, len: u64) -> Option<Vec<u8>> {
        let mut file = File::open(self.resolve(path)?).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::with_capacity(len as usize);
        file.take(len).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    pub fn stage(&self, path: &str, size: u64) -> io::Result<()> {
        let file = File::create(self.staging_path(path))?;
        file.set_len(size)
    }

    pub fn write(&self, path: &str, offset: u64, data: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).open(self.staging_path(path))?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(data)
    }

    pub fn unstage(&self, path: &str) {
        let _ = fs::remove_file(self.staging_path(path));
    }

    /// True if `path` holds what `expect` says. `known` is the size and mtime the index holds for
    /// the expected file: a file that still has them is taken as unchanged without rehashing it,
    /// as a scan would.
    fn matches(&self, path: &Path, expect: &Expect, known: Option<(u64, i128)>) -> bool {
        let meta = fs::symlink_metadata(path);
        match expect {
            Expect::Absent => meta.is_err(),
            Expect::Dir => meta.is_ok_and(|meta| meta.is_dir()),
            Expect::File(root) => {
                let Ok(meta) = meta else { return false };
                if !meta.is_file() {
                    return false;
                }
                if known.is_some_and(|(size, mtime)| meta.len() == size && mtime_ns(&meta) == mtime) {
                    return true;
                }
                hash_file(path).is_ok_and(|(_, got, _)| &got == root)
            }
        }
    }

    /// Move the staged file into place, after checking `expect`. A conflict copy takes the
    /// current file first.
    pub fn commit(
        &self,
        path: &str,
        expect: &Expect,
        conflict_copy: Option<&str>,
        mtime_ns: i128,
        executable: bool,
        known: Option<(u64, i128)>,
    ) -> Outcome {
        let Some(target) = self.resolve(path) else {
            return Outcome::Failed;
        };
        let copy = match conflict_copy {
            None => None,
            Some(copy) => match self.resolve(copy) {
                Some(copy) => Some(copy),
                None => return Outcome::Failed,
            },
        };
        if !self.matches(&target, expect, known) {
            return Outcome::Changed;
        }
        let staged = self.staging_path(path);
        let result = (|| -> io::Result<()> {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if *expect == Expect::Dir {
                // Fails on a non-empty dir: a file created inside it since keeps it.
                fs::remove_dir(&target)?;
            }
            if let Some(copy) = &copy {
                fs::rename(&target, unused(copy))?;
            }
            let file = OpenOptions::new().write(true).open(&staged)?;
            set_executable(&file, executable)?;
            file.set_modified(system_time(mtime_ns))?;
            drop(file);
            fs::rename(&staged, &target)
        })();
        match result {
            Ok(()) => Outcome::Done,
            Err(_) => Outcome::Failed,
        }
    }

    pub fn make_dir(&self, path: &str, expect: &Expect, conflict_copy: Option<&str>) -> Outcome {
        let Some(target) = self.resolve(path) else {
            return Outcome::Failed;
        };
        let copy = match conflict_copy {
            None => None,
            Some(copy) => match self.resolve(copy) {
                Some(copy) => Some(copy),
                None => return Outcome::Failed,
            },
        };
        if !self.matches(&target, expect, None) {
            return Outcome::Changed;
        }
        let result = (|| -> io::Result<()> {
            if matches!(expect, Expect::File(_)) {
                // A file losing a conflict to a dir is kept as its conflict copy.
                match &copy {
                    Some(copy) => fs::rename(&target, unused(copy))?,
                    None => fs::remove_file(&target)?,
                }
            }
            fs::create_dir_all(&target)
        })();
        if result.is_ok() { Outcome::Done } else { Outcome::Failed }
    }

    pub fn remove(&self, path: &str, expect: &Expect, known: Option<(u64, i128)>) -> Outcome {
        let Some(target) = self.resolve(path) else {
            return Outcome::Failed;
        };
        if !self.matches(&target, expect, known) {
            return Outcome::Changed;
        }
        let result = match expect {
            Expect::Dir => fs::remove_dir(&target),
            Expect::File(_) => fs::remove_file(&target),
            Expect::Absent => Ok(()),
        };
        if result.is_ok() { Outcome::Done } else { Outcome::Failed }
    }
}

/// `path`, or the first `stem-N.ext` beside it that does not exist: a conflict copy never
/// overwrites a file that is already there.
fn unused(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name.as_str(), ""),
    };
    (1..)
        .map(|n| path.with_file_name(format!("{stem}-{n}{ext}")))
        .find(|candidate| fs::symlink_metadata(candidate).is_err())
        .expect("some suffix is free")
}

/// The chunk addresses, root and size of a file, read in 64 KiB pieces.
pub fn hash_file(path: &Path) -> io::Result<(Vec<Digest>, Digest, u64)> {
    let mut file = File::open(path)?;
    let mut builder = ChunkMapBuilder::new();
    let mut buffer = vec![0u8; CHUNK_BYTES_USIZE];
    loop {
        let mut filled = 0;
        while filled < buffer.len() {
            let read = file.read(&mut buffer[filled..])?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if filled == 0 {
            break;
        }
        builder.push(&buffer[..filled]);
        if filled < buffer.len() {
            break;
        }
    }
    let map = builder.finish();
    Ok((
        map.leaves().iter().copied().map(Digest::from).collect(),
        map.root().into(),
        map.size(),
    ))
}

fn mtime_ns(meta: &fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos() as i128)
}

fn system_time(mtime_ns: i128) -> SystemTime {
    let nanos = u64::try_from(mtime_ns.max(0)).unwrap_or(u64::MAX);
    UNIX_EPOCH + Duration::from_nanos(nanos)
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_executable(file: &File, executable: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = file.metadata()?.permissions();
    let mode = permissions.mode();
    permissions.set_mode(if executable { mode | 0o111 } else { mode & !0o111 });
    file.set_permissions(permissions)
}

#[cfg(not(unix))]
fn set_executable(_: &File, _: bool) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_sync::model::DeviceId;

    fn disk() -> (tempfile::TempDir, Disk) {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::open(dir.path().to_path_buf()).unwrap();
        (dir, disk)
    }

    #[test]
    fn scan_skips_hidden_and_reports_dirs_and_files() {
        let (dir, disk) = disk();
        fs::create_dir_all(dir.path().join("sub/.git")).unwrap();
        fs::write(dir.path().join("sub/a.md"), "a").unwrap();
        fs::write(dir.path().join("sub/.git/x"), "x").unwrap();
        fs::write(dir.path().join(".swp"), "x").unwrap();
        let index = Index::new(DeviceId::new("a").unwrap(), 1);
        let scan = disk.scan(&index).unwrap();
        let mut names: Vec<_> = scan.observed.iter().map(|o| (o.name.as_str(), o.kind)).collect();
        names.sort_by_key(|(name, _)| *name);
        assert_eq!(names, [("sub", FileKind::Dir), ("sub/a.md", FileKind::File)]);
        assert_eq!((scan.walked, scan.rehashed), (1, 1));
    }

    #[test]
    fn commit_checks_expect_and_keeps_a_conflict_copy() {
        let (dir, disk) = disk();
        fs::write(dir.path().join("x.md"), "local").unwrap();
        let (_, local_root, _) = hash_file(&dir.path().join("x.md")).unwrap();

        disk.stage("x.md", 6).unwrap();
        disk.write("x.md", 0, b"remote").unwrap();
        assert_eq!(
            disk.commit("x.md", &Expect::Absent, None, 1, false, None),
            Outcome::Changed
        );
        assert_eq!(
            disk.commit(
                "x.md",
                &Expect::File(local_root),
                Some("x.copy.md"),
                1_000_000_000,
                true,
                None
            ),
            Outcome::Done
        );
        assert_eq!(fs::read_to_string(dir.path().join("x.md")).unwrap(), "remote");
        assert_eq!(fs::read_to_string(dir.path().join("x.copy.md")).unwrap(), "local");
        let meta = fs::metadata(dir.path().join("x.md")).unwrap();
        assert_eq!(mtime_ns(&meta), 1_000_000_000);
        assert!(is_executable(&meta));
    }

    #[test]
    fn remove_refuses_a_changed_file_and_a_full_dir() {
        let (dir, disk) = disk();
        fs::create_dir_all(dir.path().join("d")).unwrap();
        fs::write(dir.path().join("d/f"), "f").unwrap();
        assert_eq!(
            disk.remove("d/f", &Expect::File(Digest([0; 32])), None),
            Outcome::Changed
        );
        assert_eq!(disk.remove("d", &Expect::Dir, None), Outcome::Failed);
        let (_, root, _) = hash_file(&dir.path().join("d/f")).unwrap();
        assert_eq!(disk.remove("d/f", &Expect::File(root), None), Outcome::Done);
        assert_eq!(disk.remove("d", &Expect::Dir, None), Outcome::Done);
        assert!(disk.read_chunk("../etc/passwd", 0, 10).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_symlink_is_refused() {
        let (dir, disk) = disk();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        assert!(disk.read_chunk("link/secret", 0, 1).is_none());
        disk.stage("link/new", 1).unwrap();
        assert_eq!(
            disk.commit("link/new", &Expect::Absent, None, 0, false, None),
            Outcome::Failed
        );
        assert!(!outside.path().join("new").exists());
    }

    #[test]
    fn a_conflict_copy_never_overwrites_an_existing_file() {
        let (dir, disk) = disk();
        fs::write(dir.path().join("x.md"), "local").unwrap();
        fs::write(dir.path().join("x.copy.md"), "already here").unwrap();
        let (_, root, _) = hash_file(&dir.path().join("x.md")).unwrap();
        disk.stage("x.md", 6).unwrap();
        disk.write("x.md", 0, b"remote").unwrap();
        let outcome = disk.commit("x.md", &Expect::File(root), Some("x.copy.md"), 0, false, None);
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(
            fs::read_to_string(dir.path().join("x.copy.md")).unwrap(),
            "already here"
        );
        assert_eq!(fs::read_to_string(dir.path().join("x.copy-1.md")).unwrap(), "local");
    }

    #[test]
    fn open_clears_leftover_staging() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join(META_DIR).join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("partial"), "half").unwrap();
        Disk::open(dir.path().to_path_buf()).unwrap();
        assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
    }

    #[test]
    fn hash_file_matches_the_chunk_map() {
        let dir = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        fs::write(dir.path().join("f"), &bytes).unwrap();
        let (chunks, root, size) = hash_file(&dir.path().join("f")).unwrap();
        let map = habilis_network_chunks::ChunkMap::build(&bytes);
        assert_eq!(size, 200_000);
        assert_eq!(chunks.len(), 4);
        assert_eq!(root, Digest::from(map.root()));
    }
}
