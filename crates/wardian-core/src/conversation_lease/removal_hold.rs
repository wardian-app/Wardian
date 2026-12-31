//! Keep one lifecycle lease exclusive while its owner commits a removal.
//!
//! The usual order is lease store, then SQLite: Pause, hold release and
//! recovery write a row while they hold the store. A removal needs the store
//! last, after it has waited for the SQLite writer. Waiting there would close
//! a cycle with those paths, so this module only tries the locks.

use super::*;

/// Why a removal could not keep its lease. Only `Busy` says nothing about who
/// owns the lease, so only `Busy` permits another attempt.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleLeaseHoldError {
    #[error("the conversation lease store is busy")]
    Busy,
    #[error("the exact lifecycle conversation lease was lost")]
    Lost,
    #[error("{0}")]
    Unavailable(String),
}

/// Excludes every other lease writer, in this process and in others, until it
/// is dropped. The holder must not use the lease store in any other way.
pub struct LifecycleLeaseHold {
    owner: ConversationLeaseOwner,
    agent_id: String,
    // Fields drop in this order: the file lock before the process lock.
    _file_guard: ConversationLeaseFileLock,
    _process_guard: std::sync::MutexGuard<'static, ()>,
}

/// Try both lease locks and renew exactly this acquisition for `duration`.
/// This never waits, so a caller may already own the SQLite writer.
pub fn try_hold_lifecycle_lease(
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    duration: chrono::Duration,
) -> Result<LifecycleLeaseHold, LifecycleLeaseHoldError> {
    use LifecycleLeaseHoldError::{Busy, Lost, Unavailable};
    let _process_guard = match LEASE_FILE_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::WouldBlock) => return Err(Busy),
        Err(TryLockError::Poisoned(_)) => {
            return Err(Unavailable("conversation lease lock poisoned".into()))
        }
    };
    let file = open_lease_lock_file().map_err(Unavailable)?;
    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            return Err(Busy);
        }
        Err(error) => {
            return Err(Unavailable(format!(
                "failed to lock conversation leases: {error}"
            )))
        }
    }
    let _file_guard = ConversationLeaseFileLock { file };
    let mut leases = load_leases_checked().map_err(Unavailable)?;
    let now = chrono::Utc::now();
    let index = exact_index(&leases, owner, agent_id, now).ok_or(Lost)?;
    leases[index].heartbeat_at = now.to_rfc3339();
    leases[index].expires_at = (now + duration).to_rfc3339();
    save_leases(&leases).map_err(|error| {
        Unavailable(format!(
            "failed to save conversation lease renewal: {error}"
        ))
    })?;
    Ok(LifecycleLeaseHold {
        owner: owner.clone(),
        agent_id: agent_id.to_string(),
        _file_guard,
        _process_guard,
    })
}

impl LifecycleLeaseHold {
    /// Read the store and the clock again, directly before a commit.
    pub fn still_exact(&self) -> Result<(), LifecycleLeaseHoldError> {
        let leases = load_leases_checked().map_err(LifecycleLeaseHoldError::Unavailable)?;
        exact_index(&leases, &self.owner, &self.agent_id, chrono::Utc::now())
            .map(drop)
            .ok_or(LifecycleLeaseHoldError::Lost)
    }
}

fn exact_index(
    leases: &[ConversationLease],
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<usize> {
    leases.iter().position(|lease| {
        lease_matches_owner(lease, owner)
            && lease.owner_kind == "agent_lifecycle"
            && lease.mode == "lifecycle_transition"
            && lease.agent_id == agent_id
            && parse_rfc3339_utc(&lease.expires_at).is_some_and(|end| end > now)
    })
}
