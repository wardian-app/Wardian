use fs2::FileExt;
use once_cell::sync::Lazy;
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Mirrors per-run file locks within one Wardian process. Advisory file locks
/// alone do not prevent another task in the same process from taking the lock.
static LOCKED_RUNS: Lazy<Mutex<HashSet<PathBuf>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// One exclusive lock file that belongs to a run.
///
/// The file lock coordinates separate Wardian processes, while `LOCKED_RUNS`
/// closes the same-process advisory-lock gap.
struct RunLock {
    path: PathBuf,
    file: File,
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
        release(&self.path);
    }
}

/// Held while a parked automation run transitions through an approval decision.
pub(crate) struct ApprovalDecisionGuard {
    _lock: RunLock,
}

/// Held while one task may execute the nodes of a saved run.
pub struct RunDriverGuard {
    _lock: RunLock,
}

#[derive(Debug)]
pub(crate) enum ApprovalDecisionLockError {
    Contended,
    Io(io::Error),
}

/// Acquires the exclusive, non-blocking approval-decision guard for one run.
///
/// A contended guard means another caller is already resolving the same parked
/// run. Callers must not read or write its checkpoint in that case.
pub(crate) fn acquire_approval_decision_guard(
    run_root: &Path,
) -> Result<ApprovalDecisionGuard, ApprovalDecisionLockError> {
    std::fs::create_dir_all(run_root).map_err(ApprovalDecisionLockError::Io)?;
    let run = run_root
        .canonicalize()
        .map_err(ApprovalDecisionLockError::Io)?;
    lock(run.join(".approval-decision.lock")).map(|_lock| ApprovalDecisionGuard { _lock })
}

/// Become the only driver of a run, or return `None` while another caller is.
/// Read the run's state after this, because the previous holder may have moved
/// it on.
///
/// The run may not be saved yet, but the directory it goes into must exist.
pub fn acquire_run_driver_guard(run_root: &Path) -> io::Result<Option<RunDriverGuard>> {
    match lock(driver_lock_path(run_root)?) {
        Ok(_lock) => Ok(Some(RunDriverGuard { _lock })),
        Err(ApprovalDecisionLockError::Contended) => Ok(None),
        Err(ApprovalDecisionLockError::Io(error)) => Err(error),
    }
}

/// The lock file sits beside the run, not in it. A scheduled run is prepared
/// elsewhere and moved into place, so its lock must exist before its directory
/// does, and Windows cannot move a directory that contains an open file.
fn driver_lock_path(run_root: &Path) -> io::Result<PathBuf> {
    let no_name = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an automation run directory",
        )
    };
    let run = match run_root.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => run_root
            .parent()
            .ok_or_else(no_name)?
            .canonicalize()?
            .join(run_root.file_name().ok_or_else(no_name)?),
        run => run?,
    };
    let mut name = run.file_name().ok_or_else(no_name)?.to_os_string();
    name.push(".lock");
    let directory = run.with_file_name(".run-drivers");
    match std::fs::create_dir(&directory) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(directory.join(name)),
    }
}

fn lock(path: PathBuf) -> Result<RunLock, ApprovalDecisionLockError> {
    reserve(&path)?;

    let file = match open_lock_file(&path) {
        Ok(file) => file,
        Err(error) => {
            release(&path);
            return Err(ApprovalDecisionLockError::Io(error));
        }
    };
    if let Err(error) = FileExt::try_lock_exclusive(&file) {
        release(&path);
        if lock_is_contended(&error) {
            return Err(ApprovalDecisionLockError::Contended);
        }
        return Err(ApprovalDecisionLockError::Io(error));
    }

    Ok(RunLock { path, file })
}

fn reserve(path: &Path) -> Result<(), ApprovalDecisionLockError> {
    let mut locked_runs = LOCKED_RUNS.lock().map_err(|_| {
        ApprovalDecisionLockError::Io(io::Error::other("automation run lock state is poisoned"))
    })?;
    if !locked_runs.insert(path.to_path_buf()) {
        return Err(ApprovalDecisionLockError::Contended);
    }
    Ok(())
}

fn release(path: &Path) {
    let Ok(mut locked_runs) = LOCKED_RUNS.lock() else {
        return;
    };
    locked_runs.remove(path);
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

fn lock_is_contended(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_decision_lock_is_exclusive_per_run() {
        let dir = tempfile::tempdir().expect("temp run directory");
        let first = acquire_approval_decision_guard(dir.path()).expect("first lock");

        assert!(matches!(
            acquire_approval_decision_guard(dir.path()),
            Err(ApprovalDecisionLockError::Contended)
        ));

        drop(first);
        acquire_approval_decision_guard(dir.path()).expect("lock after release");
    }

    #[test]
    fn a_run_has_one_driver_from_before_it_is_published() {
        let dir = tempfile::tempdir().expect("temp blueprint directory");
        let run = dir.path().join("run-1");
        let driver = acquire_run_driver_guard(&run).unwrap().unwrap();
        assert!(!run.exists());

        // Publishing moves a directory into place while the lock is open.
        let staged = dir.path().join("staged");
        std::fs::create_dir(&staged).unwrap();
        std::fs::rename(&staged, &run).unwrap();
        assert!(acquire_run_driver_guard(&run).unwrap().is_none());

        // Another run, and an approval decision for this one, are independent.
        let _other = acquire_run_driver_guard(&dir.path().join("run-2"))
            .unwrap()
            .unwrap();
        let _decision = acquire_approval_decision_guard(&run).expect("approval lock");

        drop(driver);
        assert!(acquire_run_driver_guard(&run).unwrap().is_some());
    }

    #[test]
    fn another_process_drives_a_run_until_it_is_killed() {
        const RUN_ENV: &str = "WARDIAN_TEST_RUN_DRIVER_CHILD";
        const TEST_NAME: &str =
            "automation_approval_lock::tests::another_process_drives_a_run_until_it_is_killed";

        if let Some(run) = std::env::var_os(RUN_ENV) {
            let _driver = acquire_run_driver_guard(Path::new(&run)).unwrap().unwrap();
            // The parent sees the run only once it is locked.
            std::fs::create_dir(run).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(60));
            return;
        }

        let within_five_seconds = |check: &dyn Fn() -> bool| {
            (0..500).any(|_| {
                check() || {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    false
                }
            })
        };
        let dir = tempfile::tempdir().expect("temp blueprint directory");
        let run = dir.path().join("run-1");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST_NAME])
            .env(RUN_ENV, &run)
            .spawn()
            .expect("spawn a second driver process");

        let published = within_five_seconds(&|| run.exists());
        let contended = acquire_run_driver_guard(&run).map(|driver| driver.is_none());
        child.kill().expect("kill the second driver process");
        child.wait().expect("reap the second driver process");

        assert!(published, "the second process published its run");
        assert!(contended.unwrap(), "two processes drove one run");
        // An interrupted run stays recoverable: its lock ended with its process.
        assert!(within_five_seconds(&|| {
            acquire_run_driver_guard(&run).unwrap().is_some()
        }));
    }

    #[test]
    fn approval_decision_locks_do_not_block_other_runs() {
        let first = tempfile::tempdir().expect("first run directory");
        let second = tempfile::tempdir().expect("second run directory");
        let _first = acquire_approval_decision_guard(first.path()).expect("first lock");
        let _second = acquire_approval_decision_guard(second.path()).expect("second lock");
    }
}
