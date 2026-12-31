use fs2::FileExt;
mod hold_release;
mod removal_hold;
pub use hold_release::{
    release_previous_provider_hold_after_exit, release_previous_provider_hold_exact,
};
use once_cell::sync::Lazy;
pub use removal_hold::{try_hold_lifecycle_lease, LifecycleLeaseHold, LifecycleLeaseHoldError};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    sync::{Mutex, TryLockError},
};

static LEASE_FILE_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
const REGISTERED_DISPATCH_MODE: &str = "registered_dispatch";

/// Process-local coordination avoids redundant attempts to acquire the OS lock
/// in one runtime. The lock file itself is authoritative across Wardian
/// processes sharing a home.
struct ConversationLeaseFileLock {
    file: File,
}

impl Drop for ConversationLeaseFileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationLease {
    pub agent_id: String,
    pub provider: String,
    pub resume_session: String,
    pub owner_kind: String,
    pub owner_id: String,
    /// Unique for each successful acquisition attempt. A stale process must
    /// never be able to renew or release a later lease that reused the same
    /// human-readable owner id (for example after an automation run resumes).
    #[serde(default)]
    pub acquisition_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_node_id: Option<String>,
    pub mode: String,
    pub started_at: String,
    pub heartbeat_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationLeaseOwner {
    pub owner_kind: String,
    pub owner_id: String,
    pub acquisition_id: String,
}

impl ConversationLease {
    pub fn owner(&self) -> ConversationLeaseOwner {
        ConversationLeaseOwner {
            owner_kind: self.owner_kind.clone(),
            owner_id: self.owner_id.clone(),
            acquisition_id: self.acquisition_id.clone(),
        }
    }

    /// Matches immutable lifecycle ownership. Heartbeats may change the expiry.
    pub fn same_lifecycle_transition_acquisition(&self, expected: &Self) -> bool {
        self.mode == "lifecycle_transition"
            && self.owner_kind == expected.owner_kind
            && self.owner_id == expected.owner_id
            && self.acquisition_id == expected.acquisition_id
            && self.started_at == expected.started_at
            && self.agent_id == expected.agent_id
            && self.provider == expected.provider
            && self.resume_session == expected.resume_session
            && self.owner_node_id == expected.owner_node_id
    }
}

/// Releases a persisted lease when its owning operation ends or is cancelled.
///
/// The guard deliberately performs a best-effort release in `Drop`: dropping an
/// async request must not leave a provider conversation blocked until expiry.
#[derive(Debug)]
pub struct PersistedConversationLeaseGuard {
    owner: ConversationLeaseOwner,
    released: bool,
    retain_on_drop: bool,
}

impl PersistedConversationLeaseGuard {
    pub fn new(lease: &ConversationLease) -> Self {
        Self {
            owner: lease.owner(),
            released: false,
            retain_on_drop: false,
        }
    }

    pub fn owner(&self) -> &ConversationLeaseOwner {
        &self.owner
    }

    pub fn release(&mut self) -> Result<(), String> {
        release_lease_owner_persisted(&self.owner)?;
        self.released = true;
        Ok(())
    }

    /// Once a provider may exist, cancellation or a setup error leaves its
    /// exact acquisition persisted until expiry instead of freeing a writer.
    pub fn retain_on_drop(&mut self) {
        self.retain_on_drop = true;
    }

    /// Stop owning renewal without removing an uncertain provider's persisted
    /// exclusion. A later acquisition must wait for expiry and recheck liveness.
    pub fn retain_until_expiry(mut self) {
        self.released = true;
    }
}

impl Drop for PersistedConversationLeaseGuard {
    fn drop(&mut self) {
        if !self.released && !self.retain_on_drop {
            let _ = release_lease_owner_persisted(&self.owner);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationLeaseAcquireOutcome {
    Acquired,
    Conflict(Box<ConversationLease>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationLeaseRetargetOutcome {
    Retargeted,
    Conflict(Box<ConversationLease>),
    NotActive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderSpawnLeaseValidationOutcome {
    Valid,
    Conflict(Box<ConversationLease>),
    NotActive,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ConversationLeaseFile {
    #[serde(default = "default_schema")]
    pub schema: u8,
    #[serde(default)]
    pub leases: Vec<ConversationLease>,
}

fn default_schema() -> u8 {
    1
}

fn validate_lease(lease: &ConversationLease, index: usize) -> Result<(), String> {
    for (field, value) in [
        ("agent_id", lease.agent_id.as_str()),
        ("provider", lease.provider.as_str()),
        ("owner_kind", lease.owner_kind.as_str()),
        ("owner_id", lease.owner_id.as_str()),
    ] {
        if value.trim().is_empty() {
            return Err(format!("conversation lease {index} has empty {field}"));
        }
    }
    if !matches!(
        lease.mode.as_str(),
        "background_resume"
            | "background_fresh"
            | "lifecycle_transition"
            | "uncertain_previous_provider"
            | REGISTERED_DISPATCH_MODE
    ) {
        return Err(format!("conversation lease {index} has unknown mode"));
    }
    if lease.mode == "background_resume" && lease.resume_session.trim().is_empty() {
        return Err(format!(
            "conversation lease {index} has empty resume_session"
        ));
    }
    if lease.mode == "uncertain_previous_provider"
        && (lease.owner_kind != "prior_provider_hold" || lease.resume_session.trim().is_empty())
    {
        return Err(format!(
            "conversation lease {index} has invalid previous provider hold"
        ));
    }
    for (field, value) in [
        ("started_at", lease.started_at.as_str()),
        ("heartbeat_at", lease.heartbeat_at.as_str()),
        ("expires_at", lease.expires_at.as_str()),
    ] {
        if parse_rfc3339_utc(value).is_none() {
            return Err(format!("conversation lease {index} has invalid {field}"));
        }
    }
    // Legacy leases have no acquisition_id, but still exclude by agent and expiry.
    Ok(())
}

pub fn find_active_conflict<'a>(
    leases: &'a [ConversationLease],
    agent_id: &str,
    resume_session: &str,
    now_rfc3339: &str,
) -> Option<&'a ConversationLease> {
    let now = parse_rfc3339_utc(now_rfc3339).unwrap_or_else(chrono::Utc::now);
    leases
        .iter()
        .find(|lease| lease_conflicts(lease, agent_id, resume_session, now))
}

/// Finds an active provider-execution lease. Lifecycle transition leases use
/// the same exclusion mechanism but must not make an agent appear purple
/// `headless` while it is merely being restarted, cleared, paused, or removed.
pub fn find_active_execution_conflict<'a>(
    leases: &'a [ConversationLease],
    agent_id: &str,
    resume_session: &str,
    now_rfc3339: &str,
) -> Option<&'a ConversationLease> {
    let now = parse_rfc3339_utc(now_rfc3339).unwrap_or_else(chrono::Utc::now);
    leases.iter().find(|lease| {
        is_headless_execution_lease(lease) && lease_conflicts(lease, agent_id, resume_session, now)
    })
}

/// Whether a lease represents a provider process actively using the saved
/// conversation, rather than a short lifecycle transition that excludes such a
/// process from starting.
pub fn is_headless_execution_lease(lease: &ConversationLease) -> bool {
    matches!(
        lease.mode.as_str(),
        "background_resume" | "background_fresh" | REGISTERED_DISPATCH_MODE
    )
}

fn lease_conflicts(
    lease: &ConversationLease,
    agent_id: &str,
    resume_session: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    // An uncertain previous provider may outlive Wardian or a lease TTL. Its
    // old conversation stays excluded until an operator verifies exit.
    if lease.mode == "uncertain_previous_provider" {
        return !resume_session.trim().is_empty() && lease.resume_session == resume_session;
    }
    (lease.mode == REGISTERED_DISPATCH_MODE
        || parse_rfc3339_utc(&lease.expires_at).is_some_and(|expires_at| expires_at > now))
        && (lease.agent_id == agent_id
            || (!resume_session.trim().is_empty() && lease.resume_session == resume_session))
}

/// Fence a previous provider identity before attempting to stop its runtime.
/// This hold is session-only and survives the lifecycle guard, retarget, and
/// process restart. Release requires explicit verification of provider exit.
pub fn hold_previous_provider_session_persisted(
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    provider: &str,
    resume_session: &str,
    now_rfc3339: &str,
) -> Result<ConversationLeaseOwner, String> {
    let now = parse_rfc3339_utc(now_rfc3339)
        .ok_or_else(|| "invalid previous provider hold timestamp".to_string())?;
    if resume_session.trim().is_empty() {
        return Err("previous provider hold requires a session identity".to_string());
    }
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let owned = leases
        .iter()
        .find(|lease| lease_matches_owner(lease, owner));
    if !owned.is_some_and(|lease| {
        owner.owner_kind == "agent_lifecycle"
            && lease.mode == "lifecycle_transition"
            && lease.agent_id == agent_id
            && lease.provider == provider
            && lease.resume_session == resume_session
            && parse_rfc3339_utc(&lease.expires_at).is_some_and(|end| end > now)
    }) {
        return Err("exact lifecycle lease no longer owns the previous provider session".into());
    }
    let hold = ConversationLease {
        agent_id: agent_id.to_string(),
        provider: provider.to_string(),
        resume_session: resume_session.to_string(),
        owner_kind: "prior_provider_hold".to_string(),
        owner_id: uuid::Uuid::new_v4().to_string(),
        acquisition_id: uuid::Uuid::new_v4().to_string(),
        owner_node_id: None,
        mode: "uncertain_previous_provider".to_string(),
        started_at: now_rfc3339.to_string(),
        heartbeat_at: now_rfc3339.to_string(),
        expires_at: "9999-12-31T23:59:59Z".to_string(),
    };
    let hold_owner = hold.owner();
    leases.push(hold);
    save_leases(&leases)
        .map_err(|error| format!("failed to save previous provider hold: {error}"))?;
    Ok(hold_owner)
}

fn parse_rfc3339_utc(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|datetime| datetime.with_timezone(&chrono::Utc))
}

pub fn add_or_replace_owner(leases: &mut Vec<ConversationLease>, lease: ConversationLease) {
    release_owner(leases, &lease.owner_kind, &lease.owner_id);
    leases.push(lease);
}

pub fn release_owner(leases: &mut Vec<ConversationLease>, owner_kind: &str, owner_id: &str) {
    leases.retain(|lease| {
        lease.mode == REGISTERED_DISPATCH_MODE
            || lease.owner_kind != owner_kind
            || lease.owner_id != owner_id
    });
}

fn release_lease_owner(leases: &mut Vec<ConversationLease>, owner: &ConversationLeaseOwner) {
    leases.retain(|lease| !lease_matches_owner(lease, owner));
}

fn lease_matches_owner(lease: &ConversationLease, owner: &ConversationLeaseOwner) -> bool {
    lease.owner_kind == owner.owner_kind
        && lease.owner_id == owner.owner_id
        && lease.acquisition_id == owner.acquisition_id
}

pub fn lease_path() -> Option<std::path::PathBuf> {
    crate::paths::wardian_home().map(|home| home.join("runtime").join("conversation-leases.json"))
}

fn lease_lock_path() -> Option<std::path::PathBuf> {
    lease_path().map(|path| path.with_file_name("conversation-leases.lock"))
}

fn open_lease_lock_file() -> Result<File, String> {
    let path = lease_lock_path()
        .ok_or_else(|| "failed to resolve conversation lease lock path".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!("failed to create conversation lease lock directory: {error}")
        })?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| format!("failed to open conversation lease lock: {error}"))
}

fn acquire_lease_file_lock() -> Result<ConversationLeaseFileLock, String> {
    let file = open_lease_lock_file()?;
    FileExt::lock_exclusive(&file)
        .map_err(|error| format!("failed to lock conversation leases: {error}"))?;
    Ok(ConversationLeaseFileLock { file })
}

pub fn load_leases() -> Vec<ConversationLease> {
    load_leases_checked().unwrap_or_default()
}

/// Loads persisted leases without treating unreadable or malformed ownership
/// state as an empty lease set. Startup recovery must fail closed on errors.
pub fn load_leases_checked() -> Result<Vec<ConversationLease>, String> {
    load_leases_checked_with_limit(None)
}

fn load_leases_checked_with_limit(limit: Option<u64>) -> Result<Vec<ConversationLease>, String> {
    let Some(path) = lease_path() else {
        return Err("failed to resolve conversation lease path".to_string());
    };
    let content = match limit.map_or_else(
        || std::fs::read_to_string(&path),
        |limit| {
            let mut content = String::new();
            File::open(&path)?
                .take(limit + 1)
                .read_to_string(&mut content)?;
            if content.len() as u64 > limit {
                return Err(std::io::Error::other(
                    "conversation lease store exceeds inspection limit",
                ));
            }
            Ok(content)
        },
    ) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("failed to read conversation leases: {error}")),
    };
    let file = serde_json::from_str::<ConversationLeaseFile>(&content)
        .map_err(|error| format!("failed to parse conversation leases: {error}"))?;
    if file.schema != default_schema() {
        return Err(format!(
            "unsupported conversation lease schema {}",
            file.schema
        ));
    }
    for (index, lease) in file.leases.iter().enumerate() {
        validate_lease(lease, index)?;
    }
    Ok(file.leases)
}

/// Run a read-only inspection while the ordinary cross-process lease writers
/// are excluded. The callback must not acquire a conversation lease.
pub(crate) fn inspect_leases_locked<T>(
    inspect: impl FnOnce(&[ConversationLease]) -> T,
) -> Result<T, String> {
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    Ok(inspect(&load_leases_checked()?))
}

/// Try a short, fail-closed inspection for observers already holding a roster
/// barrier. A busy writer is never interpreted as an empty lease set.
pub(crate) fn try_inspect_leases_locked<T>(
    max_bytes: u64,
    inspect: impl FnOnce(&[ConversationLease]) -> T,
) -> Result<T, String> {
    let _process_guard = LEASE_FILE_LOCK
        .try_lock()
        .map_err(|_| "conversation lease store is busy or poisoned".to_string())?;
    let file = open_lease_lock_file()?;
    FileExt::try_lock_exclusive(&file)
        .map_err(|error| format!("conversation lease store is unavailable: {error}"))?;
    let _file_guard = ConversationLeaseFileLock { file };
    Ok(inspect(&load_leases_checked_with_limit(Some(max_bytes))?))
}

pub fn save_leases(leases: &[ConversationLease]) -> std::io::Result<()> {
    let path = lease_path()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no wardian home"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = ConversationLeaseFile {
        schema: 1,
        leases: leases.to_vec(),
    };
    let body = serde_json::to_string_pretty(&file)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn try_acquire_lease(
    lease: ConversationLease,
    now_rfc3339: &str,
) -> Result<ConversationLeaseAcquireOutcome, String> {
    try_acquire_lease_inner(lease, now_rfc3339, None, |_| false)
}

/// Try the local and persisted lease locks without waiting. `None` means a
/// writer had the store lock. A conflict identifies a current lease owner.
/// Both outcomes let admission callers return their reservation and park.
pub fn try_acquire_lease_for_admission(
    lease: ConversationLease,
    now_rfc3339: &str,
) -> Result<Option<ConversationLeaseAcquireOutcome>, String> {
    validate_acquisition(&lease)?;
    let _process_guard = match LEASE_FILE_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Poisoned(_)) => return Err("conversation lease lock poisoned".into()),
    };
    let file = open_lease_lock_file()?;
    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            return Ok(None);
        }
        Err(error) => return Err(format!("failed to lock conversation leases: {error}")),
    }
    let _file_guard = ConversationLeaseFileLock { file };
    acquire_lease_locked(lease, now_rfc3339, None, |_| false).map(Some)
}

/// Acquires a startup restore lease, reclaiming only a structurally valid
/// provider-spawn transition for the same agent whose owning Wardian process
/// is confirmed gone. The liveness callback runs while both lease locks are
/// held and must not access the lease store.
pub fn try_acquire_restore_lease(
    lease: ConversationLease,
    now_rfc3339: &str,
    expected_transition: Option<&ConversationLease>,
    mut process_is_gone: impl FnMut(u32) -> bool,
) -> Result<ConversationLeaseAcquireOutcome, String> {
    if reclaimable_provider_spawn_pid(&lease).is_none() {
        return Err("restore lease must have a valid provider-spawn owner identity".to_string());
    }
    try_acquire_lease_inner(lease, now_rfc3339, expected_transition, |pid| {
        process_is_gone(pid)
    })
}

/// Prunes expired ordinary leases while retaining expired clear acquisitions
/// that still fence an in-flight retry, and uncertain previous-provider holds
/// that require operator verification.
pub fn prune_expired_leases_persisted(now_rfc3339: &str) -> Result<usize, String> {
    let now = parse_rfc3339_utc(now_rfc3339)
        .ok_or_else(|| "invalid conversation lease pruning time".to_string())?;
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let removed = prune_expired_lease_records(&mut leases, now);
    if removed > 0 {
        save_leases(&leases)
            .map_err(|error| format!("failed to save pruned conversation leases: {error}"))?;
    }
    Ok(removed)
}

/// Rejects a retargeted or replaced transition, including a newer retained
/// clear, even if it expired before this locked acquisition.
pub fn try_acquire_lease_after_lifecycle_transition(
    lease: ConversationLease,
    now_rfc3339: &str,
    expected: &ConversationLease,
) -> Result<ConversationLeaseAcquireOutcome, String> {
    try_acquire_lease_inner(lease, now_rfc3339, Some(expected), |_| false)
}

/// Finds a changed acquisition for the observed operation or a strictly newer
/// local clear for the same agent. An expired clear can still supersede the
/// retry intent. Its timestamp establishes ordering only.
pub fn find_changed_lifecycle_acquisition<'a>(
    leases: &'a [ConversationLease],
    expected: &ConversationLease,
) -> Option<&'a ConversationLease> {
    let expected_clear_start = local_clear_started_at(expected);
    leases.iter().find(|lease| {
        if lease.owner_kind == expected.owner_kind && lease.owner_id == expected.owner_id {
            return !lease.same_lifecycle_transition_acquisition(expected);
        }
        lease.agent_id == expected.agent_id
            && expected_clear_start.is_some_and(|expected_start| {
                local_clear_started_at(lease).is_some_and(|start| start > expected_start)
            })
    })
}

fn local_clear_started_at(lease: &ConversationLease) -> Option<chrono::DateTime<chrono::Utc>> {
    if lease.mode != "lifecycle_transition"
        || lease.owner_kind != "agent_lifecycle"
        || lease.owner_node_id.is_some()
        || lease.acquisition_id.trim().is_empty()
    {
        return None;
    }
    uuid::Uuid::parse_str(lease.owner_id.strip_prefix("clear:")?).ok()?;
    parse_rfc3339_utc(&lease.started_at)
}

fn try_acquire_lease_inner(
    lease: ConversationLease,
    now_rfc3339: &str,
    expected_transition: Option<&ConversationLease>,
    process_is_gone: impl FnMut(u32) -> bool,
) -> Result<ConversationLeaseAcquireOutcome, String> {
    validate_acquisition(&lease)?;
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    acquire_lease_locked(lease, now_rfc3339, expected_transition, process_is_gone)
}

fn acquire_lease_locked(
    lease: ConversationLease,
    now_rfc3339: &str,
    expected_transition: Option<&ConversationLease>,
    mut process_is_gone: impl FnMut(u32) -> bool,
) -> Result<ConversationLeaseAcquireOutcome, String> {
    let mut leases = load_leases_checked()?;
    let now = parse_rfc3339_utc(now_rfc3339).unwrap_or_else(chrono::Utc::now);
    let mut changed = prune_expired_lease_records(&mut leases, now) > 0;
    if let Some(conflict) = expected_transition
        .and_then(|expected| find_changed_lifecycle_acquisition(&leases, expected))
    {
        if changed {
            save_leases(&leases)
                .map_err(|error| format!("failed to save pruned conversation leases: {error}"))?;
        }
        return Ok(ConversationLeaseAcquireOutcome::Conflict(Box::new(
            conflict.clone(),
        )));
    }
    while let Some(conflict) =
        find_active_conflict(&leases, &lease.agent_id, &lease.resume_session, now_rfc3339)
    {
        if conflict.agent_id != lease.agent_id {
            if changed {
                save_leases(&leases).map_err(|error| {
                    format!("failed to save pruned conversation leases: {error}")
                })?;
            }
            return Ok(ConversationLeaseAcquireOutcome::Conflict(Box::new(
                conflict.clone(),
            )));
        }
        let Some(pid) = reclaimable_provider_spawn_pid(conflict) else {
            if changed {
                save_leases(&leases).map_err(|error| {
                    format!("failed to save pruned conversation leases: {error}")
                })?;
            }
            return Ok(ConversationLeaseAcquireOutcome::Conflict(Box::new(
                conflict.clone(),
            )));
        };
        if !process_is_gone(pid) {
            if changed {
                save_leases(&leases).map_err(|error| {
                    format!("failed to save pruned conversation leases: {error}")
                })?;
            }
            return Ok(ConversationLeaseAcquireOutcome::Conflict(Box::new(
                conflict.clone(),
            )));
        }
        let Some(index) = leases.iter().position(|lease| lease == conflict) else {
            return Err("conversation lease changed during locked reclaim".to_string());
        };
        leases.remove(index);
        changed = true;
    }
    add_or_replace_owner(&mut leases, lease);
    save_leases(&leases).map_err(|error| format!("failed to save conversation lease: {error}"))?;
    Ok(ConversationLeaseAcquireOutcome::Acquired)
}

fn validate_acquisition(lease: &ConversationLease) -> Result<(), String> {
    if lease.mode == REGISTERED_DISPATCH_MODE {
        return Err("registered dispatch leases require exact prepared ownership".into());
    }
    if lease.acquisition_id.trim().is_empty() {
        return Err("conversation lease acquisition id is required".to_string());
    }
    validate_lease(lease, 0)
}

fn reclaimable_provider_spawn_pid(lease: &ConversationLease) -> Option<u32> {
    if lease.owner_kind != "provider_spawn"
        || lease.mode != "lifecycle_transition"
        || lease.owner_node_id.is_some()
        || uuid::Uuid::parse_str(&lease.acquisition_id).is_err()
    {
        return None;
    }
    let (pid, instance_id) = lease.owner_id.split_once(':')?;
    let pid = pid.parse::<u32>().ok().filter(|pid| *pid != 0)?;
    uuid::Uuid::parse_str(instance_id).ok()?;
    Some(pid)
}

fn prune_expired_lease_records(
    leases: &mut Vec<ConversationLease>,
    now: chrono::DateTime<chrono::Utc>,
) -> usize {
    let original_len = leases.len();
    leases.retain(|lease| {
        if matches!(
            lease.mode.as_str(),
            "uncertain_previous_provider" | REGISTERED_DISPATCH_MODE
        ) || local_clear_started_at(lease).is_some()
        {
            return true;
        }
        parse_rfc3339_utc(&lease.expires_at).is_none_or(|expires_at| expires_at > now)
    });
    original_len - leases.len()
}

pub fn acquire_lease(lease: ConversationLease, now_rfc3339: &str) -> Result<(), String> {
    let agent_id = lease.agent_id.clone();
    match try_acquire_lease(lease, now_rfc3339)? {
        ConversationLeaseAcquireOutcome::Acquired => Ok(()),
        ConversationLeaseAcquireOutcome::Conflict(conflict) => Err(format!(
            "agent {agent_id} saved conversation is already leased by {} {}",
            conflict.owner_kind, conflict.owner_id
        )),
    }
}

pub fn release_owner_persisted(owner_kind: &str, owner_id: &str) -> Result<(), String> {
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    release_owner(&mut leases, owner_kind, owner_id);
    save_leases(&leases)
        .map_err(|error| format!("failed to save conversation lease release: {error}"))
}

/// Releases exactly one acquisition attempt. Unlike the legacy owner-id-only
/// cleanup helper, this cannot remove a newer lease that reused the same owner
/// id after the earlier attempt expired.
pub fn release_lease_owner_persisted(owner: &ConversationLeaseOwner) -> Result<(), String> {
    release_exact_lease(owner, false)
}

pub(crate) fn release_registered_dispatch_lease(
    owner: &ConversationLeaseOwner,
) -> Result<(), String> {
    release_exact_lease(owner, true)
}

fn release_exact_lease(
    owner: &ConversationLeaseOwner,
    verified_dispatch_closure: bool,
) -> Result<(), String> {
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    if !verified_dispatch_closure
        && leases.iter().any(|lease| {
            lease_matches_owner(lease, owner) && lease.mode == REGISTERED_DISPATCH_MODE
        })
    {
        return Err("registered dispatch ownership awaits exact closure".into());
    }
    release_lease_owner(&mut leases, owner);
    save_leases(&leases)
        .map_err(|error| format!("failed to save conversation lease release: {error}"))
}

/// Keep the exact execution acquisition exclusive if its heartbeat lapses.
/// The standalone attempt must durably fence later effects before releasing it.
pub(crate) fn pin_registered_dispatch_lease(
    expected: &ConversationLease,
    now_rfc3339: &str,
) -> Result<(), String> {
    let now =
        parse_rfc3339_utc(now_rfc3339).ok_or_else(|| "invalid dispatch lease clock".to_string())?;
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let lease = leases
        .iter_mut()
        .find(|lease| {
            lease_matches_owner(lease, &expected.owner())
                && lease.agent_id == expected.agent_id
                && lease.provider == expected.provider
                && lease.resume_session == expected.resume_session
                && lease.owner_node_id == expected.owner_node_id
                && matches!(
                    lease.mode.as_str(),
                    "background_resume" | "background_fresh"
                )
                && parse_rfc3339_utc(&lease.expires_at).is_some_and(|expires| expires > now)
        })
        .ok_or_else(|| "exact registered conversation lease is unavailable".to_string())?;
    lease.mode = REGISTERED_DISPATCH_MODE.to_string();
    save_leases(&leases).map_err(|error| format!("failed to pin dispatch lease: {error}"))
}

/// Renews exactly one acquisition attempt without ever reviving an expired
/// lease.
///
/// Returning `Ok(false)` means the owner no longer has an active lease and the
/// caller must stop using the provider conversation before another operation
/// can overlap it.
pub fn renew_lease_owner_persisted(
    owner: &ConversationLeaseOwner,
    heartbeat_at: &str,
    expires_at: &str,
) -> Result<bool, String> {
    let now = parse_rfc3339_utc(heartbeat_at)
        .ok_or_else(|| "invalid conversation lease heartbeat_at".to_string())?;
    if parse_rfc3339_utc(expires_at).is_none() {
        return Err("invalid conversation lease expires_at".to_string());
    }
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let Some(lease) = leases
        .iter_mut()
        .find(|lease| lease_matches_owner(lease, owner))
    else {
        return Ok(false);
    };
    let active = parse_rfc3339_utc(&lease.expires_at).is_some_and(|expires| expires > now);
    if !active {
        return Ok(false);
    }

    lease.heartbeat_at = heartbeat_at.to_string();
    lease.expires_at = expires_at.to_string();
    save_leases(&leases)
        .map_err(|error| format!("failed to save conversation lease renewal: {error}"))?;
    Ok(true)
}

/// The witnessed launch can change native scope once, from empty to its new
/// rollout. Clock and conflict checks share the file-locked renewal.
pub enum CodexRecoveryLeaseScope<'a> {
    Current,
    Exact {
        agent_id: &'a str,
        native_id: &'a str,
    },
    Attach {
        agent_id: &'a str,
        native_id: &'a str,
    },
}

pub fn refresh_codex_recovery_lease_persisted(
    owner: &ConversationLeaseOwner,
    duration: chrono::Duration,
    scope: CodexRecoveryLeaseScope<'_>,
) -> Result<bool, String> {
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let now = chrono::Utc::now();
    let Some((index, target)) = active_codex_recovery_lease(&leases, owner, scope, now) else {
        return Ok(false);
    };
    let target = target.to_owned();
    let lease = &mut leases[index];
    lease.resume_session = target;
    lease.heartbeat_at = now.to_rfc3339();
    lease.expires_at = (now + duration).to_rfc3339();
    save_leases(&leases)
        .map_err(|error| format!("failed to save Codex recovery lease refresh: {error}"))?;
    Ok(true)
}

/// Fence synchronous publication until its commit. The callback must not
/// acquire a conversation lease.
pub fn with_exact_codex_recovery_lease<T>(
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    native_id: &str,
    publish: impl FnOnce(chrono::DateTime<chrono::Utc>) -> T,
) -> Result<Option<T>, String> {
    inspect_leases_locked(|leases| {
        active_codex_recovery_lease(
            leases,
            owner,
            CodexRecoveryLeaseScope::Exact {
                agent_id,
                native_id,
            },
            chrono::Utc::now(),
        )
        .and_then(|(index, _)| parse_rfc3339_utc(&leases[index].expires_at))
        .map(publish)
    })
}

fn active_codex_recovery_lease<'a>(
    leases: &'a [ConversationLease],
    owner: &ConversationLeaseOwner,
    scope: CodexRecoveryLeaseScope<'a>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<(usize, &'a str)> {
    let index = leases
        .iter()
        .position(|lease| lease_matches_owner(lease, owner))?;
    let current = &leases[index];
    if current.owner_kind != "agent_lifecycle"
        || current.mode != "lifecycle_transition"
        || current.provider != "codex"
        || !parse_rfc3339_utc(&current.expires_at).is_some_and(|expiry| expiry > now)
    {
        return None;
    }
    let target = match scope {
        CodexRecoveryLeaseScope::Current => current.resume_session.as_str(),
        CodexRecoveryLeaseScope::Exact {
            agent_id,
            native_id,
        } if current.agent_id == agent_id && current.resume_session == native_id => native_id,
        CodexRecoveryLeaseScope::Attach {
            agent_id,
            native_id,
        } if current.agent_id == agent_id
            && current.resume_session.is_empty()
            && !native_id.is_empty() =>
        {
            native_id
        }
        _ => return None,
    };
    if leases.iter().enumerate().any(|(other_index, other)| {
        other_index != index
            && (lease_conflicts(other, &current.agent_id, target, now)
                || (other.mode == "uncertain_previous_provider"
                    && other.agent_id == current.agent_id))
    }) {
        return None;
    }
    Some((index, target))
}

/// Atomically retarget an exact active lifecycle acquisition to the provider
/// identity selected at spawn. A different active owner of either the agent or
/// the new session excludes the retarget, even when the session rotated after
/// the lifecycle operation began.
pub fn retarget_lifecycle_lease_persisted(
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    provider: &str,
    resume_session: &str,
    heartbeat_at: &str,
    expires_at: &str,
) -> Result<ConversationLeaseRetargetOutcome, String> {
    let now = parse_rfc3339_utc(heartbeat_at)
        .ok_or_else(|| "invalid conversation lease heartbeat_at".to_string())?;
    let expiry = parse_rfc3339_utc(expires_at)
        .ok_or_else(|| "invalid conversation lease expires_at".to_string())?;
    if expiry <= now {
        return Err("conversation lease expiry must follow heartbeat".to_string());
    }
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let mut leases = load_leases_checked()?;
    let Some(owned_index) = leases
        .iter()
        .position(|lease| lease_matches_owner(lease, owner))
    else {
        return Ok(ConversationLeaseRetargetOutcome::NotActive);
    };
    let owned = &leases[owned_index];
    if owner.owner_kind != "agent_lifecycle"
        || owned.mode != "lifecycle_transition"
        || owned.agent_id != agent_id
        || owned.provider != provider
        || !parse_rfc3339_utc(&owned.expires_at).is_some_and(|end| end > now)
    {
        return Ok(ConversationLeaseRetargetOutcome::NotActive);
    }
    if let Some(conflict) = leases.iter().enumerate().find_map(|(index, lease)| {
        (index != owned_index && lease_conflicts(lease, agent_id, resume_session, now))
            .then_some(lease)
    }) {
        return Ok(ConversationLeaseRetargetOutcome::Conflict(Box::new(
            conflict.clone(),
        )));
    }
    let owned = &mut leases[owned_index];
    owned.resume_session = resume_session.to_string();
    owned.heartbeat_at = heartbeat_at.to_string();
    owned.expires_at = expires_at.to_string();
    save_leases(&leases)
        .map_err(|error| format!("failed to save conversation lease retarget: {error}"))?;
    Ok(ConversationLeaseRetargetOutcome::Retargeted)
}

/// Validates an exact active provider-spawn acquisition without retargeting or
/// extending it. A competing owner of the agent or provider session keeps the
/// inherited reservation from crossing the launch boundary.
pub fn validate_provider_spawn_lease_persisted(
    owner: &ConversationLeaseOwner,
    agent_id: &str,
    provider: &str,
    resume_session: &str,
    now_rfc3339: &str,
) -> Result<ProviderSpawnLeaseValidationOutcome, String> {
    let now = parse_rfc3339_utc(now_rfc3339)
        .ok_or_else(|| "invalid conversation lease validation time".to_string())?;
    let _process_guard = LEASE_FILE_LOCK
        .lock()
        .map_err(|_| "conversation lease lock poisoned".to_string())?;
    let _file_guard = acquire_lease_file_lock()?;
    let leases = load_leases_checked()?;
    let Some(owned_index) = leases
        .iter()
        .position(|lease| lease_matches_owner(lease, owner))
    else {
        return Ok(ProviderSpawnLeaseValidationOutcome::NotActive);
    };
    let owned = &leases[owned_index];
    if owner.owner_kind != "provider_spawn"
        || owned.mode != "lifecycle_transition"
        || owned.agent_id != agent_id
        || owned.provider != provider
        || owned.resume_session != resume_session
        || !parse_rfc3339_utc(&owned.expires_at).is_some_and(|end| end > now)
    {
        return Ok(ProviderSpawnLeaseValidationOutcome::NotActive);
    }
    if let Some(conflict) = leases.iter().enumerate().find_map(|(index, lease)| {
        (index != owned_index && lease_conflicts(lease, agent_id, resume_session, now))
            .then_some(lease)
    }) {
        return Ok(ProviderSpawnLeaseValidationOutcome::Conflict(Box::new(
            conflict.clone(),
        )));
    }
    Ok(ProviderSpawnLeaseValidationOutcome::Valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct WardianHomeEnv(Option<std::ffi::OsString>);

    impl WardianHomeEnv {
        fn set(path: &std::path::Path) -> Self {
            let previous = std::env::var_os("WARDIAN_HOME");
            std::env::set_var("WARDIAN_HOME", path);
            Self(previous)
        }
    }

    impl Drop for WardianHomeEnv {
        fn drop(&mut self) {
            match self.0.take() {
                Some(home) => std::env::set_var("WARDIAN_HOME", home),
                None => std::env::remove_var("WARDIAN_HOME"),
            }
        }
    }

    fn lease(agent_id: &str, resume_session: &str) -> ConversationLease {
        ConversationLease {
            agent_id: agent_id.to_string(),
            provider: "gemini".to_string(),
            resume_session: resume_session.to_string(),
            owner_kind: "automation_run".to_string(),
            owner_id: "wf/run-1".to_string(),
            acquisition_id: "test-acquisition".to_string(),
            owner_node_id: Some("agent-1".to_string()),
            mode: "background_resume".to_string(),
            started_at: "2026-06-01T00:00:00Z".to_string(),
            heartbeat_at: "2026-06-01T00:00:00Z".to_string(),
            expires_at: "2026-06-01T00:10:00Z".to_string(),
        }
    }

    #[test]
    fn active_lease_conflicts_by_agent_id() {
        let leases = vec![lease("agent-1", "resume-1")];
        let conflict = find_active_conflict(&leases, "agent-1", "resume-2", "2026-06-01T00:05:00Z");
        assert!(conflict.is_some());
    }

    #[test]
    fn active_lease_conflicts_by_resume_session() {
        let leases = vec![lease("agent-1", "resume-1")];
        let conflict = find_active_conflict(&leases, "agent-2", "resume-1", "2026-06-01T00:05:00Z");
        assert!(conflict.is_some());
    }

    #[test]
    fn expired_lease_does_not_conflict() {
        let leases = vec![lease("agent-1", "resume-1")];
        let conflict = find_active_conflict(&leases, "agent-1", "resume-1", "2026-06-01T00:11:00Z");
        assert!(conflict.is_none());
    }

    #[test]
    fn registered_dispatch_recovery_releases_only_a_fenced_or_closed_attempt() {
        use crate::agent_lifecycle_intent::{
            advance_agent_lifecycle_intent, load_agent_lifecycle_intent,
            record_agent_pause_with_vacant_roster, AgentLifecycleIntent, PauseTarget,
        };
        use crate::db::registered_dispatch::{
            recover_standalone_dispatches, DispatchClosure, DispatchStopState, StandaloneDispatch,
        };

        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = WardianHomeEnv::set(dir.path());
        let db_path = dir.path().join("state.db");
        let schema = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&schema).unwrap();
        schema
            .execute("VACUUM INTO ?1", [db_path.to_str().unwrap()])
            .unwrap();
        crate::db::init_db_at_path(&db_path).unwrap();
        let now = "2026-06-01T00:05:00Z";
        let later = "2026-06-01T00:11:00Z";
        let first = lease("target", "saved-conversation");
        acquire_lease(first.clone(), now).unwrap();
        let prepared =
            StandaloneDispatch::prepare("pre-spawn".into(), "request", &first, [1; 16], None)
                .unwrap();
        // Rows written before host incarnations were introduced can still
        // release their exact acquisition when startup proves the fence.
        crate::db::get_db_conn(|conn| {
            Ok(conn.execute(
                "UPDATE registered_dispatch_attempts SET owner_incarnation = NULL WHERE id = ?1",
                ["pre-spawn"],
            )?)
        })
        .unwrap();
        recover_standalone_dispatches().unwrap();
        assert!(crate::db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT released FROM registered_dispatch_attempts WHERE id = ?1",
                ["pre-spawn"],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .unwrap());
        assert!(prepared.begin_effect(&first, now).is_err());

        let mut second = first.clone();
        second.acquisition_id = "second-acquisition".into();
        acquire_lease(second.clone(), now).unwrap();
        let admitted =
            StandaloneDispatch::prepare("at-spawn".into(), "request", &second, [1; 16], None)
                .unwrap();
        assert!(admitted.begin_effect(&second, now).unwrap());
        assert!(
            admitted.begin_effect(&second, now).is_err(),
            "the same attempt cannot start twice"
        );
        assert!(release_lease_owner_persisted(&second.owner()).is_err());
        prune_expired_leases_persisted(later).unwrap();
        recover_standalone_dispatches().unwrap();
        let leases = load_leases_checked().unwrap();
        assert!(find_active_conflict(&leases, "target", "", later).is_some());
        assert!(
            find_active_conflict(&leases, "replacement", "saved-conversation", later).is_some()
        );
        assert!(
            !renew_lease_owner_persisted(&second.owner(), later, "2026-06-01T00:20:00Z",).unwrap()
        );

        admitted
            .record_closure(DispatchClosure::ProcessClosed)
            .unwrap();
        assert!(!load_leases_checked().unwrap().is_empty());
        // Model interruption before releasing the acquisition.
        recover_standalone_dispatches().unwrap();
        assert!(load_leases_checked().unwrap().is_empty());

        let mut stale = first.clone();
        stale.owner_id = "stale-revision-owner".into();
        stale.acquisition_id = "stale-revision-acquisition".into();
        acquire_lease(stale.clone(), now).unwrap();
        let stale_dispatch = StandaloneDispatch::prepare(
            "stale-revision".into(),
            "stale-request",
            &stale,
            [1; 16],
            None,
        )
        .unwrap();
        let target = PauseTarget {
            host_incarnation: [1; 16],
            runtime_generation: None,
        };
        let pause = record_agent_pause_with_vacant_roster("target", None, target).unwrap();
        let active = advance_agent_lifecycle_intent(
            "target",
            Some(pause.revision),
            AgentLifecycleIntent::Active,
        )
        .unwrap();
        assert!(!stale_dispatch.begin_effect(&stale, now).unwrap());
        assert_eq!(
            stale_dispatch.pause_stop_state().unwrap(),
            DispatchStopState::Closed
        );
        recover_standalone_dispatches().unwrap();
        assert!(load_leases_checked().unwrap().is_empty());

        let mut pending = first;
        pending.owner_id = "pending-pause-owner".into();
        pending.acquisition_id = "pending-pause-acquisition".into();
        acquire_lease(pending.clone(), now).unwrap();
        let pending = StandaloneDispatch::prepare(
            "pending-pause".into(),
            "pending-request",
            &pending,
            [1; 16],
            Some(active.revision),
        )
        .unwrap();
        let pause =
            record_agent_pause_with_vacant_roster("target", Some(active.revision), target).unwrap();
        crate::db::init_db_at_path(&db_path).unwrap();
        recover_standalone_dispatches().unwrap();
        assert_eq!(
            pending.pause_stop_state().unwrap(),
            DispatchStopState::Closed
        );
        assert!(load_leases_checked().unwrap().is_empty());
        assert_eq!(load_agent_lifecycle_intent("target").unwrap(), Some(pause));
        assert!(pause.pause_stop_confirmed);
        advance_agent_lifecycle_intent(
            "target",
            Some(pause.revision),
            AgentLifecycleIntent::Active,
        )
        .unwrap();
    }

    #[test]
    fn startup_prunes_expired_leases_but_keeps_retry_fences_and_holds() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = WardianHomeEnv::set(dir.path());

        let mut expired_spawn = lease("agent-old", "resume-old");
        expired_spawn.owner_kind = "provider_spawn".into();
        expired_spawn.owner_id = format!("12345:{}", uuid::Uuid::new_v4());
        expired_spawn.acquisition_id = uuid::Uuid::new_v4().to_string();
        expired_spawn.mode = "lifecycle_transition".into();
        expired_spawn.expires_at = "2026-06-01T00:04:00Z".into();

        let mut expired_clear = lease("agent-clear", "resume-clear");
        expired_clear.owner_kind = "agent_lifecycle".into();
        expired_clear.owner_id = format!("clear:{}", uuid::Uuid::new_v4());
        expired_clear.acquisition_id = uuid::Uuid::new_v4().to_string();
        expired_clear.owner_node_id = None;
        expired_clear.mode = "lifecycle_transition".into();
        expired_clear.expires_at = "2026-06-01T00:04:00Z".into();

        let mut old_hold = lease("agent-held", "resume-held");
        old_hold.owner_kind = "prior_provider_hold".into();
        old_hold.owner_id = "hold-owner".into();
        old_hold.acquisition_id = uuid::Uuid::new_v4().to_string();
        old_hold.mode = "uncertain_previous_provider".into();
        old_hold.expires_at = "2026-06-01T00:04:00Z".into();

        let mut still_active = lease("agent-active", "resume-active");
        still_active.owner_id = "active-owner".into();
        still_active.acquisition_id = uuid::Uuid::new_v4().to_string();
        still_active.expires_at = "2026-06-01T00:10:00Z".into();

        let mut expires_after_startup_prune = lease("agent-later", "resume-later");
        expires_after_startup_prune.owner_id = "later-owner".into();
        expires_after_startup_prune.acquisition_id = uuid::Uuid::new_v4().to_string();
        expires_after_startup_prune.expires_at = "2026-06-01T00:05:30Z".into();

        save_leases(&[
            expired_spawn.clone(),
            expired_clear.clone(),
            old_hold.clone(),
            still_active.clone(),
            expires_after_startup_prune.clone(),
        ])
        .unwrap();
        assert_eq!(
            prune_expired_leases_persisted("2026-06-01T00:05:00Z").unwrap(),
            1
        );
        assert!(load_leases_checked()
            .unwrap()
            .contains(&expires_after_startup_prune));
        let mut next = lease("agent-new", "resume-new");
        next.owner_id = "new-owner".into();
        next.acquisition_id = uuid::Uuid::new_v4().to_string();
        next.started_at = "2026-06-01T00:06:00Z".into();
        next.heartbeat_at = next.started_at.clone();
        next.expires_at = "2026-06-01T00:15:00Z".into();

        assert_eq!(
            try_acquire_lease(next.clone(), "2026-06-01T00:06:00Z").unwrap(),
            ConversationLeaseAcquireOutcome::Acquired
        );
        let leases = load_leases_checked().unwrap();
        assert!(!leases.contains(&expired_spawn));
        assert!(!leases.contains(&expires_after_startup_prune));
        assert!(leases.contains(&expired_clear));
        assert!(leases.contains(&old_hold));
        assert!(leases.contains(&still_active));
        assert!(leases.contains(&next));
    }

    fn provider_spawn_lease(agent_id: &str, resume_session: &str, pid: u32) -> ConversationLease {
        let mut lease = lease(agent_id, resume_session);
        lease.owner_kind = "provider_spawn".into();
        lease.owner_id = format!("{pid}:{}", uuid::Uuid::new_v4());
        lease.acquisition_id = uuid::Uuid::new_v4().to_string();
        lease.owner_node_id = None;
        lease.mode = "lifecycle_transition".into();
        lease
    }

    #[test]
    fn restore_acquisition_reclaims_only_a_confirmed_dead_provider_spawn_owner() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = WardianHomeEnv::set(dir.path());
        let stale = provider_spawn_lease("agent-1", "resume-1", 12345);
        save_leases(std::slice::from_ref(&stale)).unwrap();
        let incoming = provider_spawn_lease("agent-1", "resume-1", 23456);

        assert_eq!(
            try_acquire_restore_lease(incoming.clone(), "2026-06-01T00:05:00Z", None, |pid| pid
                == 12345,)
            .unwrap(),
            ConversationLeaseAcquireOutcome::Acquired
        );
        let leases = load_leases_checked().unwrap();
        assert!(!leases.contains(&stale));
        assert!(leases.contains(&incoming));
    }

    #[test]
    fn restore_acquisition_keeps_live_or_unverifiable_owners_fenced() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = WardianHomeEnv::set(dir.path());
        let stale = provider_spawn_lease("agent-1", "resume-1", 12345);
        save_leases(std::slice::from_ref(&stale)).unwrap();
        let incoming = provider_spawn_lease("agent-1", "resume-1", 23456);

        assert_eq!(
            try_acquire_restore_lease(incoming.clone(), "2026-06-01T00:05:00Z", None, |_| false,)
                .unwrap(),
            ConversationLeaseAcquireOutcome::Conflict(Box::new(stale.clone()))
        );
        assert_eq!(load_leases_checked().unwrap(), vec![stale.clone()]);

        let mut unverifiable = stale.clone();
        unverifiable.owner_id = "legacy-provider-owner".into();
        save_leases(std::slice::from_ref(&unverifiable)).unwrap();
        let mut liveness_called = false;
        assert_eq!(
            try_acquire_restore_lease(incoming, "2026-06-01T00:05:00Z", None, |_| {
                liveness_called = true;
                true
            },)
            .unwrap(),
            ConversationLeaseAcquireOutcome::Conflict(Box::new(unverifiable.clone()))
        );
        assert!(!liveness_called);
        assert_eq!(load_leases_checked().unwrap(), vec![unverifiable]);

        let foreign_agent_lease = provider_spawn_lease("agent-other", "shared-resume", 12345);
        let same_session_restore = provider_spawn_lease("agent-1", "shared-resume", 23456);
        save_leases(std::slice::from_ref(&foreign_agent_lease)).unwrap();
        let mut foreign_liveness_called = false;
        assert_eq!(
            try_acquire_restore_lease(same_session_restore, "2026-06-01T00:05:00Z", None, |_| {
                foreign_liveness_called = true;
                true
            },)
            .unwrap(),
            ConversationLeaseAcquireOutcome::Conflict(Box::new(foreign_agent_lease.clone()))
        );
        assert!(!foreign_liveness_called);
        assert_eq!(load_leases_checked().unwrap(), vec![foreign_agent_lease]);
    }

    #[test]
    fn lifecycle_transition_excludes_execution_without_reporting_headless() {
        let mut lifecycle = lease("agent-1", "resume-1");
        lifecycle.owner_kind = "agent_lifecycle".to_string();
        lifecycle.mode = "lifecycle_transition".to_string();
        let leases = vec![lifecycle];

        assert!(
            find_active_conflict(&leases, "agent-1", "resume-1", "2026-06-01T00:05:00Z").is_some()
        );
        assert!(find_active_execution_conflict(
            &leases,
            "agent-1",
            "resume-1",
            "2026-06-01T00:05:00Z"
        )
        .is_none());
    }

    #[test]
    fn active_lease_conflict_uses_timestamp_order_not_string_order() {
        let mut lease = lease("agent-1", "resume-1");
        lease.expires_at = "2026-06-01T00:10:00+00:00".to_string();
        let leases = vec![lease];

        let conflict = find_active_conflict(&leases, "agent-1", "resume-1", "2026-06-01T00:05:00Z");

        assert!(conflict.is_some());
    }

    #[test]
    fn add_or_replace_owner_records_background_resume_lease() {
        let mut leases = Vec::new();
        let lease = lease("agent-1", "resume-1");

        add_or_replace_owner(&mut leases, lease.clone());

        assert_eq!(leases, vec![lease]);
    }

    #[test]
    fn release_owner_removes_only_matching_automation_owner() {
        let mut leases = vec![lease("agent-1", "resume-1"), lease("agent-2", "resume-2")];
        leases[1].owner_id = "other/run-2".to_string();

        release_owner(&mut leases, "automation_run", "wf/run-1");

        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].agent_id, "agent-2");
    }

    #[test]
    fn acquire_lease_rejects_existing_active_owner() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let first = lease("agent-1", "resume-1");
        acquire_lease(first, "2026-06-01T00:05:00Z").expect("first lease");

        let err = acquire_lease(lease("agent-1", "resume-2"), "2026-06-01T00:05:00Z")
            .expect_err("second lease should conflict");

        assert!(err.contains("already leased"));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn try_acquire_lease_reports_conflicting_owner_without_error() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        acquire_lease(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z").expect("first lease");

        let outcome = try_acquire_lease(lease("agent-1", "resume-2"), "2026-06-01T00:05:00Z")
            .expect("conflict is a routing outcome");

        assert!(matches!(
            outcome,
            ConversationLeaseAcquireOutcome::Conflict(ref conflict)
                if conflict.owner_id == "wf/run-1"
        ));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn admission_reports_busy_without_taking_a_lease() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let try_once = || {
            try_acquire_lease_for_admission(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z")
                .unwrap()
        };

        let file_lock = acquire_lease_file_lock().unwrap();
        assert!(try_once().is_none());
        drop(file_lock);
        assert!(load_leases_checked().unwrap().is_empty());

        let process_lock = LEASE_FILE_LOCK.lock().unwrap();
        assert!(try_once().is_none());
        drop(process_lock);
        assert!(matches!(
            try_once(),
            Some(ConversationLeaseAcquireOutcome::Acquired)
        ));
        assert!(matches!(
            try_once(),
            Some(ConversationLeaseAcquireOutcome::Conflict(_))
        ));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn admission_saturated_background_starts_leave_the_conversation_available_to_foreground() {
        use crate::resource_admission::{
            admission_db_path, AdmissionRequest, AdmissionStore, CapacityClosure, Lane,
            Measurements, ResourcePolicy, Selection, Submission, WaitingReason,
        };

        const NOW: &str = "2026-06-01T00:05:00Z";
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let mut store = AdmissionStore::open(&admission_db_path(dir.path())).unwrap();
        store
            .set_policy(&ResourcePolicy {
                max_active: 2,
                ..ResourcePolicy::default()
            })
            .unwrap();
        for (key, lane, queued_at) in [
            ("temporary", Lane::Background, 0),
            ("registered", Lane::Background, 0),
            ("foreground", Lane::Interactive, 1),
        ] {
            store
                .enroll(
                    &AdmissionRequest {
                        key: key.into(),
                        owner: "local_owner".into(),
                        project: "fixture".into(),
                        provider: "codex".into(),
                        input_digest: "a".repeat(64),
                        lane,
                    },
                    queued_at,
                )
                .unwrap();
        }
        let sample = Measurements::default();
        let Selection::Reserved(temporary) = store.select("temporary", 0, sample).unwrap() else {
            panic!("temporary should take the background slot");
        };
        let Submission::Admitted(temporary) = store
            .submit(&temporary, "temporary-dispatch", 0, sample)
            .unwrap()
        else {
            panic!("temporary start must bind its dispatch");
        };
        assert_eq!(
            store.select("registered", 1, sample).unwrap(),
            Selection::Waiting(WaitingReason::InteractiveReserve)
        );
        assert!(load_leases_checked().unwrap().is_empty());
        let Selection::Reserved(foreground) = store.select("foreground", 1, sample).unwrap() else {
            panic!("foreground should have the reserved slot");
        };

        let conversation = lease("agent-1", "resume-1");
        assert_eq!(
            try_acquire_lease_for_admission(conversation.clone(), NOW).unwrap(),
            Some(ConversationLeaseAcquireOutcome::Acquired)
        );
        let Submission::Admitted(foreground) = store
            .submit(&foreground, "foreground-dispatch", 2, sample)
            .unwrap()
        else {
            panic!("foreground start must bind its dispatch");
        };
        store
            .reconcile_terminal(&temporary, CapacityClosure::ProcessClosed, false)
            .unwrap();
        let Selection::Reserved(registered) = store.select("registered", 3, sample).unwrap() else {
            panic!("registering should now have capacity to try the lease");
        };
        assert!(matches!(
            try_acquire_lease_for_admission(lease("agent-1", "resume-1"), NOW).unwrap(),
            Some(ConversationLeaseAcquireOutcome::Conflict(_))
        ));
        store
            .park(&registered, WaitingReason::ConversationBusy, 3)
            .unwrap();
        assert_eq!(load_leases_checked().unwrap(), vec![conversation.clone()]);
        release_lease_owner_persisted(&conversation.owner()).unwrap();
        store
            .reconcile_terminal(&foreground, CapacityClosure::ProcessClosed, false)
            .unwrap();
        assert_eq!(
            store.select("registered", 4, sample).unwrap(),
            Selection::Waiting(WaitingReason::ConversationBusy)
        );
        assert!(load_leases_checked().unwrap().is_empty());
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn lease_file_lock_blocks_mutation_from_another_process() {
        const CHILD_ENV: &str = "WARDIAN_TEST_CONVERSATION_LEASE_LOCK_CHILD";
        const TEST_NAME: &str =
            "conversation_lease::tests::lease_file_lock_blocks_mutation_from_another_process";

        if std::env::var_os(CHILD_ENV).is_some() {
            try_acquire_lease(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z")
                .expect("child should acquire after parent releases the file lock");
            return;
        }

        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", dir.path());
        let file_lock = acquire_lease_file_lock().expect("parent file lock");
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("current test executable"))
                .arg("--exact")
                .arg(TEST_NAME)
                .env(CHILD_ENV, "1")
                .env("WARDIAN_HOME", dir.path())
                .spawn()
                .expect("spawn child lease attempt");

        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(
            child
                .try_wait()
                .expect("poll child lease attempt")
                .is_none(),
            "a second Wardian process acquired the lease while the file lock was held"
        );

        drop(file_lock);
        assert!(
            child
                .wait()
                .expect("wait for child lease attempt")
                .success(),
            "child should complete once the parent releases the file lock"
        );
        assert_eq!(load_leases().len(), 1);
        match previous_home {
            Some(home) => std::env::set_var("WARDIAN_HOME", home),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[test]
    fn fenced_renewal_extends_only_its_active_lease() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let lease = lease("agent-1", "resume-1");
        let owner = lease.owner();
        acquire_lease(lease, "2026-06-01T00:05:00Z").expect("lease");

        assert!(renew_lease_owner_persisted(
            &owner,
            "2026-06-01T00:06:00Z",
            "2026-06-01T00:16:00Z",
        )
        .expect("renewal"));
        assert_eq!(load_leases()[0].expires_at, "2026-06-01T00:16:00Z");

        assert!(!renew_lease_owner_persisted(
            &owner,
            "2026-06-01T00:17:00Z",
            "2026-06-01T00:27:00Z",
        )
        .expect("expired lease is not revived"));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn retarget_rejects_cross_agent_session_collision_without_losing_old_exclusion() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let mut lifecycle = lease("agent-1", "old-session");
        lifecycle.owner_kind = "agent_lifecycle".into();
        lifecycle.owner_id = "resume-1".into();
        lifecycle.mode = "lifecycle_transition".into();
        lifecycle.expires_at = "2026-06-01T00:20:00Z".into();
        let owner = lifecycle.owner();
        acquire_lease(lifecycle, "2026-06-01T00:05:00Z").unwrap();

        let mut other = lease("agent-2", "fresh-session");
        other.owner_id = "other-run".into();
        other.acquisition_id = "other-acquisition".into();
        other.expires_at = "2026-06-01T00:20:00Z".into();
        let other_owner = other.owner();
        acquire_lease(other, "2026-06-01T00:05:00Z").unwrap();

        assert!(matches!(
            retarget_lifecycle_lease_persisted(
                &owner, "agent-1", "gemini", "fresh-session",
                "2026-06-01T00:06:00Z", "2026-06-01T00:26:00Z",
            ).unwrap(),
            ConversationLeaseRetargetOutcome::Conflict(conflict) if conflict.agent_id == "agent-2"
        ));
        let leases = load_leases_checked().unwrap();
        assert_eq!(
            leases
                .iter()
                .find(|lease| lease.owner() == owner)
                .unwrap()
                .resume_session,
            "old-session"
        );
        assert!(
            find_active_conflict(&leases, "agent-1", "unrelated", "2026-06-01T00:06:00Z").is_some()
        );

        release_lease_owner_persisted(&other_owner).unwrap();
        assert_eq!(
            retarget_lifecycle_lease_persisted(
                &owner,
                "agent-1",
                "gemini",
                "fresh-session",
                "2026-06-01T00:07:00Z",
                "2026-06-01T00:27:00Z",
            )
            .unwrap(),
            ConversationLeaseRetargetOutcome::Retargeted
        );
        let leases = load_leases_checked().unwrap();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].owner(), owner);
        assert_eq!(leases[0].resume_session, "fresh-session");
        assert!(
            find_active_conflict(&leases, "agent-2", "fresh-session", "2026-06-01T00:08:00Z")
                .is_some()
        );
        assert!(
            find_active_conflict(&leases, "agent-1", "other-session", "2026-06-01T00:08:00Z")
                .is_some()
        );
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn provider_spawn_validation_requires_the_exact_active_lease() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let now = chrono::Utc::now();
        let now_text = now.to_rfc3339();
        let mut spawn = lease("agent-1", "resume-1");
        spawn.owner_kind = "provider_spawn".into();
        spawn.owner_id = "spawn-1".into();
        spawn.acquisition_id = "spawn-acquisition".into();
        spawn.mode = "lifecycle_transition".into();
        spawn.heartbeat_at = now_text.clone();
        spawn.expires_at = (now + chrono::Duration::minutes(5)).to_rfc3339();
        let owner = spawn.owner();
        acquire_lease(spawn.clone(), &now_text).unwrap();

        assert_eq!(
            validate_provider_spawn_lease_persisted(
                &owner, "agent-1", "gemini", "resume-1", &now_text,
            )
            .unwrap(),
            ProviderSpawnLeaseValidationOutcome::Valid
        );

        let mut wrong_owner_kind = owner.clone();
        wrong_owner_kind.owner_kind = "agent_lifecycle".into();
        let mut wrong_owner_id = owner.clone();
        wrong_owner_id.owner_id = "reused-owner".into();
        let mut wrong_acquisition = owner.clone();
        wrong_acquisition.acquisition_id = "reused-acquisition".into();
        let expired_check_time = (now + chrono::Duration::minutes(6)).to_rfc3339();
        for (candidate_owner, agent_id, provider, resume_session, check_time) in [
            (
                &wrong_owner_kind,
                "agent-1",
                "gemini",
                "resume-1",
                now_text.as_str(),
            ),
            (
                &wrong_owner_id,
                "agent-1",
                "gemini",
                "resume-1",
                now_text.as_str(),
            ),
            (
                &wrong_acquisition,
                "agent-1",
                "gemini",
                "resume-1",
                now_text.as_str(),
            ),
            (&owner, "agent-2", "gemini", "resume-1", now_text.as_str()),
            (&owner, "agent-1", "codex", "resume-1", now_text.as_str()),
            (&owner, "agent-1", "gemini", "resume-2", now_text.as_str()),
            (
                &owner,
                "agent-1",
                "gemini",
                "resume-1",
                expired_check_time.as_str(),
            ),
        ] {
            assert_eq!(
                validate_provider_spawn_lease_persisted(
                    candidate_owner,
                    agent_id,
                    provider,
                    resume_session,
                    check_time,
                )
                .unwrap(),
                ProviderSpawnLeaseValidationOutcome::NotActive
            );
        }
        assert_eq!(load_leases_checked().unwrap(), vec![spawn.clone()]);
        release_lease_owner_persisted(&owner).unwrap();
        let mut wrong_mode = spawn;
        wrong_mode.mode = "background_resume".into();
        acquire_lease(wrong_mode, &now_text).unwrap();
        assert_eq!(
            validate_provider_spawn_lease_persisted(
                &owner, "agent-1", "gemini", "resume-1", &now_text,
            )
            .unwrap(),
            ProviderSpawnLeaseValidationOutcome::NotActive
        );
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn provider_spawn_validation_rejects_an_active_conflicting_owner() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let now = chrono::Utc::now();
        let now_text = now.to_rfc3339();
        let mut spawn = lease("agent-1", "resume-1");
        spawn.owner_kind = "provider_spawn".into();
        spawn.owner_id = "spawn-1".into();
        spawn.acquisition_id = "spawn-acquisition".into();
        spawn.mode = "lifecycle_transition".into();
        spawn.heartbeat_at = now_text.clone();
        spawn.expires_at = (now + chrono::Duration::minutes(5)).to_rfc3339();
        let owner = spawn.owner();
        acquire_lease(spawn, &now_text).unwrap();

        let mut conflict = lease("agent-2", "resume-1");
        conflict.owner_id = "other-owner".into();
        conflict.acquisition_id = "other-acquisition".into();
        conflict.heartbeat_at = now_text.clone();
        conflict.expires_at = (now + chrono::Duration::minutes(5)).to_rfc3339();
        let mut leases = load_leases_checked().unwrap();
        leases.push(conflict);
        save_leases(&leases).unwrap();

        assert!(matches!(
            validate_provider_spawn_lease_persisted(
                &owner,
                "agent-1",
                "gemini",
                "resume-1",
                &now_text,
            )
            .unwrap(),
            ProviderSpawnLeaseValidationOutcome::Conflict(conflict)
                if conflict.owner_id == "other-owner"
        ));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn previous_provider_hold_survives_retarget_and_restart_until_exact_repair() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let mut lifecycle = lease("agent-1", "old-session");
        lifecycle.owner_kind = "agent_lifecycle".into();
        lifecycle.owner_id = "clear-1".into();
        lifecycle.mode = "lifecycle_transition".into();
        lifecycle.expires_at = "2026-06-01T00:20:00Z".into();
        let owner = lifecycle.owner();
        acquire_lease(lifecycle, "2026-06-01T00:05:00Z").unwrap();

        let hold = hold_previous_provider_session_persisted(
            &owner,
            "agent-1",
            "gemini",
            "old-session",
            "2026-06-01T00:06:00Z",
        )
        .unwrap();
        assert!(matches!(
            retarget_lifecycle_lease_persisted(
                &owner,
                "agent-1",
                "gemini",
                "old-session",
                "2026-06-01T00:06:30Z",
                "2026-06-01T00:26:30Z",
            )
            .unwrap(),
            ConversationLeaseRetargetOutcome::Conflict(_)
        ));
        assert_eq!(
            retarget_lifecycle_lease_persisted(
                &owner,
                "agent-1",
                "gemini",
                "fresh-session",
                "2026-06-01T00:07:00Z",
                "2026-06-01T00:27:00Z",
            )
            .unwrap(),
            ConversationLeaseRetargetOutcome::Retargeted
        );
        release_lease_owner_persisted(&owner).unwrap();
        let reloaded = load_leases_checked().unwrap();
        assert!(find_active_execution_conflict(
            &reloaded,
            "agent-2",
            "old-session",
            "2026-06-01T00:08:00Z"
        )
        .is_none());
        assert!(
            find_active_conflict(&reloaded, "agent-2", "old-session", "2027-06-01T00:08:00Z")
                .is_some()
        );
        assert!(find_active_conflict(
            &reloaded,
            "agent-1",
            "fresh-session",
            "2027-06-01T00:08:00Z"
        )
        .is_none());
        let mut wrong = hold.clone();
        wrong.acquisition_id = "later-owner".into();
        release_lease_owner_persisted(&wrong).unwrap();
        assert!(find_active_conflict(
            &load_leases_checked().unwrap(),
            "agent-2",
            "old-session",
            "2027-06-01T00:08:00Z"
        )
        .is_some());
        release_lease_owner_persisted(&hold).unwrap();
        assert!(find_active_conflict(
            &load_leases_checked().unwrap(),
            "agent-2",
            "old-session",
            "2027-06-01T00:08:00Z"
        )
        .is_none());
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn spawn_guard_releases_before_spawn_and_retains_after_spawn_until_explicit_release() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let mut spawn = lease("agent-1", "session-1");
        spawn.owner_kind = "provider_spawn".into();
        spawn.mode = "lifecycle_transition".into();
        let owner = spawn.owner();
        acquire_lease(spawn.clone(), "2026-06-01T00:05:00Z").unwrap();
        drop(PersistedConversationLeaseGuard::new(&spawn));
        assert!(load_leases_checked().unwrap().is_empty());

        acquire_lease(spawn.clone(), "2026-06-01T00:05:00Z").unwrap();
        let mut after_spawn = PersistedConversationLeaseGuard::new(&spawn);
        after_spawn.retain_on_drop();
        drop(after_spawn);
        assert!(load_leases_checked()
            .unwrap()
            .iter()
            .any(|lease| lease.owner() == owner));
        let mut ready = PersistedConversationLeaseGuard::new(&spawn);
        ready.retain_on_drop();
        ready.release().unwrap();
        drop(ready);
        assert!(load_leases_checked().unwrap().is_empty());
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn uncertain_owner_retains_fence_until_expiry_then_retry_can_acquire() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let mut uncertain = lease("agent-1", "resume-1");
        uncertain.owner_kind = "agent_lifecycle".into();
        uncertain.owner_id = "resume".into();
        uncertain.mode = "lifecycle_transition".into();
        uncertain.expires_at = "2026-06-01T00:20:00Z".into();
        acquire_lease(uncertain.clone(), "2026-06-01T00:05:00Z").unwrap();
        PersistedConversationLeaseGuard::new(&uncertain).retain_until_expiry();
        assert!(matches!(
            try_acquire_lease(lease("agent-1", "resume-2"), "2026-06-01T00:06:00Z").unwrap(),
            ConversationLeaseAcquireOutcome::Conflict(_)
        ));
        let mut retry = lease("agent-1", "resume-2");
        retry.owner_id = "retry".into();
        retry.acquisition_id = "retry-acquisition".into();
        retry.started_at = "2026-06-01T00:21:00Z".into();
        retry.heartbeat_at = retry.started_at.clone();
        retry.expires_at = "2026-06-01T00:41:00Z".into();
        assert!(matches!(
            try_acquire_lease(retry.clone(), "2026-06-01T00:21:00Z").unwrap(),
            ConversationLeaseAcquireOutcome::Acquired
        ));
        release_lease_owner_persisted(&uncertain.owner()).unwrap();
        assert!(load_leases_checked()
            .unwrap()
            .iter()
            .any(|lease| lease.owner() == retry.owner()));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn stale_acquisition_cannot_renew_or_release_a_replacement_lease() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());

        let mut stale = lease("agent-1", "resume-1");
        stale.acquisition_id = "attempt-old".to_string();
        stale.expires_at = "2026-06-01T00:04:00Z".to_string();
        let stale_owner = stale.owner();
        acquire_lease(stale, "2026-06-01T00:05:00Z").expect("expired predecessor lease");

        let mut replacement = lease("agent-1", "resume-1");
        replacement.acquisition_id = "attempt-new".to_string();
        replacement.started_at = "2026-06-01T00:05:00Z".to_string();
        replacement.heartbeat_at = "2026-06-01T00:05:00Z".to_string();
        replacement.expires_at = "2026-06-01T00:15:00Z".to_string();
        let replacement_owner = replacement.owner();
        acquire_lease(replacement, "2026-06-01T00:05:00Z").expect("replacement lease");

        assert!(!renew_lease_owner_persisted(
            &stale_owner,
            "2026-06-01T00:06:00Z",
            "2026-06-01T00:16:00Z",
        )
        .expect("stale renewal should be a clean loss"));
        release_lease_owner_persisted(&stale_owner).expect("stale release is harmless");

        let leases = load_leases();
        assert_eq!(leases.len(), 1);
        assert!(lease_matches_owner(&leases[0], &replacement_owner));
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn guard_releases_lease_when_dropped() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WARDIAN_HOME", dir.path());
        let lease = lease("agent-1", "resume-1");
        acquire_lease(lease.clone(), "2026-06-01T00:05:00Z").expect("lease");

        drop(PersistedConversationLeaseGuard::new(&lease));

        assert!(load_leases().is_empty());
        std::env::remove_var("WARDIAN_HOME");
    }

    #[test]
    fn malformed_lease_store_blocks_acquisition_without_overwriting_it() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", dir.path());
        let path = lease_path().expect("isolated lease path");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not json").unwrap();

        assert!(load_leases_checked().is_err());
        assert!(try_acquire_lease(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");

        match previous_home {
            Some(home) => std::env::set_var("WARDIAN_HOME", home),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[test]
    fn semantically_invalid_lease_store_blocks_acquisition_without_overwriting_it() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", dir.path());
        let path = lease_path().expect("isolated lease path");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        for (field, bad_value) in [
            ("agent_id", " "),
            ("provider", ""),
            ("resume_session", ""),
            ("owner_kind", ""),
            ("owner_id", ""),
            ("mode", "unknown"),
            ("started_at", "not-a-date"),
            ("heartbeat_at", "not-a-date"),
            ("expires_at", "not-a-date"),
        ] {
            let mut file = serde_json::to_value(ConversationLeaseFile {
                schema: 1,
                leases: vec![lease("agent-1", "resume-1")],
            })
            .unwrap();
            file["leases"][0][field] = serde_json::Value::String(bad_value.to_string());
            let body = serde_json::to_string(&file).unwrap();
            std::fs::write(&path, &body).unwrap();

            let error = load_leases_checked().expect_err("invalid lease must fail closed");
            assert!(error.contains(field), "{error}");
            assert!(
                try_acquire_lease(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z").is_err(),
                "invalid {field} must block acquisition"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        }

        let body = serde_json::to_string(&ConversationLeaseFile {
            schema: 2,
            leases: vec![lease("agent-1", "resume-1")],
        })
        .unwrap();
        std::fs::write(&path, &body).unwrap();
        assert!(load_leases_checked().unwrap_err().contains("schema"));
        assert!(try_acquire_lease(lease("agent-1", "resume-1"), "2026-06-01T00:05:00Z").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);

        match previous_home {
            Some(home) => std::env::set_var("WARDIAN_HOME", home),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }

    #[test]
    fn legacy_lease_without_acquisition_id_still_excludes_a_second_owner() {
        let _guard = crate::tests::env_lock();
        let dir = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("WARDIAN_HOME");
        std::env::set_var("WARDIAN_HOME", dir.path());
        let path = lease_path().expect("isolated lease path");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = serde_json::to_value(ConversationLeaseFile {
            schema: 1,
            leases: vec![lease("agent-1", "resume-1")],
        })
        .unwrap();
        file["leases"][0]
            .as_object_mut()
            .unwrap()
            .remove("acquisition_id");
        std::fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();

        assert_eq!(load_leases_checked().unwrap()[0].acquisition_id, "");
        assert!(matches!(
            try_acquire_lease(lease("agent-1", "resume-2"), "2026-06-01T00:05:00Z"),
            Ok(ConversationLeaseAcquireOutcome::Conflict(_))
        ));

        match previous_home {
            Some(home) => std::env::set_var("WARDIAN_HOME", home),
            None => std::env::remove_var("WARDIAN_HOME"),
        }
    }
}
