//! The per-event receipt for listener runs. Admission and dispatch are separate
//! because a restart cannot tell whether a handed-off run reached a provider.

use crate::durability::Durable;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryPhase {
    /// The driver has never been given this attempt.
    Preparing,
    /// The driver may have been given this attempt. Only inspection is safe.
    Dispatching,
    /// The app handed the attempt to the driver.
    Accepted,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    pub phase: DeliveryPhase,
    pub blueprint_id: String,
    pub run_id: String,
}

/// Exclusivity for one stable event, independent of its current blueprint.
/// A receipt replacement is durable before the corresponding state is used.
pub struct EventClaim {
    _lock: File,
    path: PathBuf,
    receipt: Option<DeliveryReceipt>,
}

/// Why a saved listener run must not be resumed.
#[derive(Debug, PartialEq, Eq)]
pub enum ResumeRefusal {
    /// Another request holds this event.
    InProgress,
    /// The delivery was sent again, and this later attempt took its place.
    Replaced(String),
    /// Nothing proves that this run is the delivery's only attempt.
    Unverified(String),
}

impl std::fmt::Display for ResumeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InProgress => {
                f.write_str("this delivery is being handled by another request; try again shortly")
            }
            Self::Replaced(run_id) => write!(
                f,
                "this delivery was sent again as run {run_id}, so this earlier run cannot be resumed"
            ),
            Self::Unverified(reason) => {
                write!(f, "could not verify this run's delivery: {reason}")
            }
        }
    }
}

impl EventClaim {
    /// Claim an event on behalf of a run that already exists. Success means the
    /// receipt names that run, so no other attempt of the delivery has replaced
    /// it, and none can while the claim is held.
    pub fn claim_for_run(
        runs: &Path,
        event_id: &str,
        blueprint_id: &str,
        run_id: &str,
    ) -> Result<Self, ResumeRefusal> {
        let claim = Self::try_open(runs, event_id)
            .map_err(|error| ResumeRefusal::Unverified(error.to_string()))?
            .ok_or(ResumeRefusal::InProgress)?;
        match claim.receipt() {
            None => Err(ResumeRefusal::Unverified("its receipt is missing".into())),
            Some(receipt) if receipt.run_id != run_id => {
                Err(ResumeRefusal::Replaced(receipt.run_id.clone()))
            }
            Some(receipt) if receipt.blueprint_id != blueprint_id => Err(
                ResumeRefusal::Unverified("its receipt names another automation".into()),
            ),
            Some(_) => Ok(claim),
        }
    }

    /// Claim one event, or return `None` while another request holds it.
    /// `InvalidData` means a receipt exists but cannot be read as one.
    pub fn try_open(runs: &Path, event_id: &str) -> io::Result<Option<Self>> {
        let path = receipt_path(runs, event_id)?;
        if let Some(parent) = path.parent() {
            crate::atomic_file::create_dir_all_durable(parent, home_of(runs))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        match FileExt::try_lock_exclusive(&lock) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        let receipt = read_receipt(&path)?;
        Ok(Some(Self {
            _lock: lock,
            path,
            receipt,
        }))
    }

    pub fn receipt(&self) -> Option<&DeliveryReceipt> {
        self.receipt.as_ref()
    }

    pub fn prepare(&mut self, blueprint_id: String, run_id: String) -> io::Result<()> {
        if self.receipt.as_ref().is_some_and(|receipt| {
            receipt.phase != DeliveryPhase::Preparing || receipt.run_id == run_id
        }) {
            return Err(io::Error::other(
                "listener event cannot start another attempt",
            ));
        }
        self.persist(DeliveryReceipt {
            phase: DeliveryPhase::Preparing,
            blueprint_id,
            run_id,
        })
    }

    /// Check the replacement on disk after a failed marker write. The in-memory
    /// copy alone cannot tell whether the atomic replacement already happened.
    pub fn verifies_no_dispatch(&self) -> bool {
        self.receipt.as_ref().is_some_and(|expected| {
            expected.phase == DeliveryPhase::Preparing
                && read_receipt(&self.path).ok().flatten().as_ref() == Some(expected)
        })
    }

    pub fn record_dispatching(&mut self) -> io::Result<()> {
        self.advance(DeliveryPhase::Preparing, DeliveryPhase::Dispatching)
    }

    pub fn record_accepted(&mut self) -> io::Result<()> {
        self.advance(DeliveryPhase::Dispatching, DeliveryPhase::Accepted)
    }

    fn advance(&mut self, from: DeliveryPhase, to: DeliveryPhase) -> io::Result<()> {
        let receipt = self
            .receipt
            .as_ref()
            .filter(|receipt| receipt.phase == from)
            .ok_or_else(|| io::Error::other("unexpected listener receipt phase"))?;
        self.persist(DeliveryReceipt {
            phase: to,
            blueprint_id: receipt.blueprint_id.clone(),
            run_id: receipt.run_id.clone(),
        })
    }

    fn persist(&mut self, receipt: DeliveryReceipt) -> io::Result<()> {
        crate::atomic_file::write_json_atomic(&self.path, &receipt)?;
        self.receipt = Some(receipt);
        Ok(())
    }
}

pub fn read_event_receipt(runs: &Path, event_id: &str) -> io::Result<Option<DeliveryReceipt>> {
    read_receipt(&receipt_path(runs, event_id)?)
}

/// The home that contains `<home>/logs/automations`.
fn home_of(runs: &Path) -> &Path {
    runs.ancestors().nth(2).unwrap_or(runs)
}

fn receipt_path(runs: &Path, event_id: &str) -> io::Result<PathBuf> {
    let valid = event_id.strip_prefix("listener-").is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    });
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid listener event id",
        ));
    }
    Ok(runs
        .with_file_name("listener-deliveries")
        .join(format!("{event_id}.json")))
}

fn read_receipt(path: &Path) -> io::Result<Option<DeliveryReceipt>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn listener_preparation_directory(run_root: &Path) -> io::Result<PathBuf> {
    let parent = run_root
        .parent()
        .ok_or_else(|| io::Error::other("listener run has no parent directory"))?;
    let directory = parent.join(".listener-preparations");
    let runs = parent.parent().unwrap_or(parent);
    crate::atomic_file::create_dir_all_durable(&directory, home_of(runs))?;
    Ok(directory)
}

/// The startup journal, invocation and checkpoint must be durable at their final path
/// before a handoff can be recorded. Keep incomplete staging out of run scans.
pub fn publish_prepared_listener_run(staged: &Path, run_root: &Path) -> io::Result<()> {
    if run_root.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "listener run already exists",
        ));
    }
    for name in ["events.jsonl", "invocation.json"] {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(staged.join(name))?
            .durable_sync_all()?;
    }
    #[cfg(not(windows))]
    File::open(staged)?.durable_sync_all()?;
    crate::atomic_file::replace_staged_atomic_durable(staged, run_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_file::{
        write_bytes_atomic_durable_with_hook, AtomicFaultHook, AtomicFaultPoint, AtomicWriteRole,
    };

    #[test]
    fn missing_invocation_prevents_prepared_run_publication() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("logs/automations/audit/run-1");
        let stage = listener_preparation_directory(&root)
            .unwrap()
            .join("attempt");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("events.jsonl"), "{}\n").unwrap();

        let failure = publish_prepared_listener_run(&stage, &root).unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::NotFound);
        assert!(!root.exists());
        assert!(stage.join("events.jsonl").exists());
    }

    struct FailAt(AtomicFaultPoint);

    impl AtomicFaultHook for FailAt {
        fn check(&mut self, point: AtomicFaultPoint) -> io::Result<()> {
            if point == self.0 {
                return Err(io::Error::other("synthetic marker write failure"));
            }
            Ok(())
        }
    }

    #[test]
    fn marker_error_reconciles_disk_instead_of_trusting_preparing_memory() {
        for (replacement_committed, point) in [
            (
                false,
                AtomicFaultPoint::BeforeReplace(AtomicWriteRole::Other),
            ),
            (true, AtomicFaultPoint::AfterReplace(AtomicWriteRole::Other)),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let runs = temp.path().join("new-home/logs/automations");
            let event_id = format!("listener-{}", "a".repeat(64));
            let mut claim = EventClaim::try_open(&runs, &event_id).unwrap().unwrap();
            claim.prepare("blueprint".into(), "run".into()).unwrap();
            let next = DeliveryReceipt {
                phase: DeliveryPhase::Dispatching,
                blueprint_id: "blueprint".into(),
                run_id: "run".into(),
            };
            let bytes = serde_json::to_vec(&next).unwrap();
            assert!(write_bytes_atomic_durable_with_hook(
                &claim.path,
                &bytes,
                AtomicWriteRole::Other,
                &mut FailAt(point),
            )
            .is_err());
            assert_eq!(claim.receipt().unwrap().phase, DeliveryPhase::Preparing);
            assert_eq!(claim.verifies_no_dispatch(), !replacement_committed);
        }
    }
}
