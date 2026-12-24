//! Coordinate Windows Codex directory moves with Wardian's observers.
use std::{fs, io, path::Path};

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::state::telemetry_ingest::worker_events::ObservationControl;
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::path::{Component, PathBuf, Prefix};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, Weak};
    use std::time::{Duration, Instant};

    type PathKey = Vec<OsString>;
    type DirectoryHandle = Mutex<Option<fs::ReadDir>>;

    #[derive(Default)]
    struct Registry {
        paused: BTreeMap<PathKey, usize>,
        revision: u64,
        reading: BTreeMap<PathKey, usize>,
        directories: Vec<(Vec<PathKey>, Weak<DirectoryHandle>)>,
        watchers: Vec<Weak<ObservationControl>>,
    }

    static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
        paused: BTreeMap::new(),
        revision: 0,
        reading: BTreeMap::new(),
        directories: Vec::new(),
        watchers: Vec::new(),
    });
    static READ_CLOSED: Condvar = Condvar::new();
    static RESUMED: tokio::sync::Notify = tokio::sync::Notify::const_new();
    // Resolving an alias can itself open a transient Windows handle. Guard
    // that lookup against the rename, even for an alias we have never seen.
    static PATH_LOOKUP: RwLock<()> = RwLock::new(());
    const RELEASE_BUDGET: Duration = Duration::from_secs(5);

    fn registry() -> MutexGuard<'static, Registry> {
        REGISTRY.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn path_key(path: &Path) -> PathKey {
        path.components()
            .map(|component| match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        format!("{}:", char::from(drive.to_ascii_lowercase())).into()
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let mut key = OsString::from(r"\\");
                        key.push(server.to_ascii_lowercase());
                        key.push(r"\");
                        key.push(share.to_ascii_lowercase());
                        key
                    }
                    _ => component.as_os_str().to_ascii_lowercase(),
                },
                _ => component.as_os_str().to_ascii_lowercase(),
            })
            .collect()
    }

    fn covers(root: &PathKey, path: &PathKey) -> bool {
        path.starts_with(root)
    }

    pub(crate) fn is_paused(path: &Path) -> bool {
        let key = path_key(path);
        registry().paused.keys().any(|root| covers(root, &key))
    }

    pub(in crate::state::telemetry_ingest) fn settled_revision() -> Option<u64> {
        let state = registry();
        state.paused.is_empty().then_some(state.revision)
    }

    fn physical_path(path: &Path) -> io::Result<PathBuf> {
        let mut candidate = path;
        let mut suffix = Vec::new();
        loop {
            match candidate.canonicalize() {
                Ok(mut path) => {
                    path.extend(suffix.into_iter().rev());
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // A rollout may be absent. Resolve its existing parent so
                    // a junction into a paused tree still counts.
                    let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name())
                    else {
                        return Err(error);
                    };
                    suffix.push(name);
                    candidate = if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    };
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub(in crate::state::telemetry_ingest) fn canonicalize(path: &Path) -> io::Result<PathBuf> {
        if is_paused(path) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let _lookup = PATH_LOOKUP
            .try_read()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        let physical = path.canonicalize()?;
        if is_paused(&physical) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(physical)
    }

    fn decrement(counts: &mut BTreeMap<PathKey, usize>, key: &PathKey) {
        if let Some(count) = counts.get_mut(key) {
            *count -= 1;
            if *count == 0 {
                counts.remove(key);
            }
        }
    }

    pub(crate) struct ReadGuard(Vec<PathKey>);

    impl Drop for ReadGuard {
        fn drop(&mut self) {
            let mut state = registry();
            for key in &self.0 {
                decrement(&mut state.reading, key);
            }
            READ_CLOSED.notify_all();
        }
    }

    /// Enter before opening a reader. The preparer waits only for readers in
    /// directories it will move. Keep this guard until the handle is closed.
    pub(crate) fn read(path: &Path) -> Option<ReadGuard> {
        if is_paused(path) {
            return None;
        }
        let _lookup = PATH_LOOKUP.try_read().ok()?;
        let logical = path_key(path);
        let physical = path_key(&physical_path(path).ok()?);
        let mut keys = vec![logical];
        if physical != keys[0] {
            keys.push(physical);
        }
        read_keys(keys)
    }

    fn read_keys(keys: Vec<PathKey>) -> Option<ReadGuard> {
        let mut state = registry();
        if state
            .paused
            .keys()
            .any(|root| keys.iter().any(|key| covers(root, key)))
        {
            return None;
        }
        for key in &keys {
            *state.reading.entry(key.clone()).or_default() += 1;
        }
        Some(ReadGuard(keys))
    }

    pub(in crate::state::telemetry_ingest) struct Directory {
        keys: Vec<PathKey>,
        handle: Arc<DirectoryHandle>,
    }

    impl Iterator for Directory {
        type Item = io::Result<fs::DirEntry>;

        fn next(&mut self) -> Option<Self::Item> {
            // Count in-flight enumeration so preparation's bounded wait can
            // fail safely even if the filesystem stalls inside ReadDir::next.
            let _reader = read_keys(self.keys.clone())?;
            let mut handle = self
                .handle
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            handle.as_mut()?.next()
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            // Keep the strong reference discoverable until ReadDir closes.
            let mut handle = self
                .handle
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            drop(handle.take());
        }
    }

    /// A discovery cursor may outlive a pass. Register its handle so a move
    /// can close it even while the observer is asleep.
    pub(in crate::state::telemetry_ingest) fn open_directory(path: &Path) -> io::Result<Directory> {
        let reader = read(path).ok_or(io::ErrorKind::WouldBlock)?;
        let handle = Arc::new(Mutex::new(Some(fs::read_dir(path)?)));
        let mut state = registry();
        state
            .directories
            .retain(|(_, entry)| entry.strong_count() != 0);
        state
            .directories
            .push((reader.0.clone(), Arc::downgrade(&handle)));
        Ok(Directory {
            keys: reader.0.clone(),
            handle,
        })
    }

    pub(in crate::state::telemetry_ingest) fn register_watcher(watcher: &Arc<ObservationControl>) {
        let mut state = registry();
        state.watchers.retain(|entry| entry.strong_count() != 0);
        state.watchers.push(Arc::downgrade(watcher));
    }

    pub(crate) struct Pause(Vec<PathKey>);

    impl Drop for Pause {
        fn drop(&mut self) {
            let watchers = {
                let mut state = registry();
                for key in &self.0 {
                    decrement(&mut state.paused, key);
                }
                state
                    .watchers
                    .iter()
                    .filter_map(Weak::upgrade)
                    .collect::<Vec<_>>()
            };
            for watcher in watchers {
                watcher.refresh();
            }
            RESUMED.notify_one();
        }
    }

    pub(in crate::state::telemetry_ingest) async fn resumed() {
        RESUMED.notified().await;
    }

    pub(crate) fn pause(paths: &[&Path]) -> Result<Pause, String> {
        let lookup = PATH_LOOKUP
            .try_read()
            .map_err(|_| "Wardian is moving a Codex home. Retry preparation shortly.")?;
        let mut keys = Vec::new();
        for path in paths {
            keys.push(path_key(path));
            if let Ok(physical) = physical_path(path) {
                keys.push(path_key(&physical));
            }
        }
        keys.sort();
        keys.dedup();
        let deadline = Instant::now() + RELEASE_BUDGET;
        let pause = Pause(keys);
        let mut state = registry();
        state.revision = state.revision.wrapping_add(1);
        for key in &pause.0 {
            *state.paused.entry(key.clone()).or_default() += 1;
        }
        drop(lookup);
        let affected = |path: &PathKey| pause.0.iter().any(|root| covers(root, path));
        while state.reading.keys().any(affected) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(
                    "Wardian is still reading this Codex home. Retry preparation shortly.".into(),
                );
            }
            state = READ_CLOSED
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner())
                .0;
        }
        state.directories.retain(|(keys, entry)| {
            let Some(entry) = entry.upgrade() else {
                return false;
            };
            if keys.iter().any(affected) {
                drop(
                    entry
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take(),
                );
                return false;
            }
            true
        });
        let watchers = state
            .watchers
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        drop(state);
        for watcher in watchers {
            watcher.release_paused_roots(deadline)?;
        }
        Ok(pause)
    }

    pub(crate) fn rename(source: &Path, target: &Path) -> io::Result<()> {
        let deadline = Instant::now() + RELEASE_BUDGET;
        loop {
            if let Ok(_lookup) = PATH_LOOKUP.try_write() {
                return fs::rename(source, target);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Wardian is still resolving a Codex session path. Retry preparation shortly.",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(test)]
    pub(in crate::state::telemetry_ingest) mod test_support {
        pub(in crate::state::telemetry_ingest) fn hold_lookup_for_test(
        ) -> std::sync::RwLockWriteGuard<'static, ()> {
            super::PATH_LOOKUP.write().unwrap()
        }
    }
}

#[cfg(all(test, windows))]
pub(super) use windows::test_support::hold_lookup_for_test;
#[cfg(windows)]
pub(super) use windows::{
    canonicalize, open_directory, register_watcher, resumed, settled_revision, Directory,
};
#[cfg(windows)]
pub(crate) use windows::{is_paused, pause, read, rename};

#[cfg(not(windows))]
pub(crate) fn is_paused(_path: &Path) -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) struct Pause;

#[cfg(not(windows))]
pub(crate) fn pause(_paths: &[&Path]) -> Result<Pause, String> {
    Ok(Pause)
}

#[cfg(not(windows))]
pub(crate) struct ReadGuard;

#[cfg(not(windows))]
pub(crate) fn read(_path: &Path) -> Option<ReadGuard> {
    Some(ReadGuard)
}

#[cfg(not(windows))]
pub(super) type Directory = fs::ReadDir;

#[cfg(not(windows))]
pub(super) fn open_directory(path: &Path) -> io::Result<Directory> {
    fs::read_dir(path)
}

#[cfg(not(windows))]
pub(super) async fn resumed() {
    std::future::pending::<()>().await;
}

#[cfg(not(windows))]
pub(super) fn settled_revision() -> Option<u64> {
    Some(0)
}

#[cfg(not(windows))]
pub(crate) use fs::rename;

#[cfg(not(windows))]
pub(super) fn canonicalize(path: &Path) -> io::Result<std::path::PathBuf> {
    path.canonicalize()
}

#[cfg(all(test, windows))]
#[test]
fn windows_preparation_waits_for_an_owned_read_and_excludes_reopening() {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    let temp = tempfile::tempdir().unwrap();
    let codex = temp.path().join(".codex");
    let record = codex.join("sessions/rollout-test.jsonl");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(&record, b"test rollout").unwrap();
    let alias = temp.path().join("alias");
    crate::utils::fs::create_directory_link(&codex, &alias).unwrap();
    let aliased_record = alias.join("sessions/rollout-test.jsonl");
    let admitted = read(&aliased_record).unwrap();
    let file = fs::File::open(&aliased_record).unwrap();
    let (ready, result) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| ready.send(pause(&[&codex])).unwrap());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !is_paused(&record) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(read(&record).is_none());
        assert!(read(&aliased_record).is_none());
        assert!(read(
            &temp
                .path()
                .join("other/.codex/sessions/rollout-other.jsonl")
        )
        .is_some());
        drop(file);
        drop(admitted);
        let observation = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(read(&record).is_none());
        assert!(read(&aliased_record).is_none());
        // Unwind the scope without moving. Retry must be able to observe and
        // read the same original after a preparation failure.
        drop(observation);
        let _resumed = read(&aliased_record).unwrap();
        assert_eq!(fs::read(&aliased_record).unwrap(), b"test rollout");
    });
}
