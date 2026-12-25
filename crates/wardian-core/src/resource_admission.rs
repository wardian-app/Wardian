//! Durable host admission for work that may start a provider process.
//!
//! Reserve before attempting a conversation lease. Record submission intent
//! before any provider effect. Close that attempt only with exit evidence.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod store;
pub use store::AdmissionStore;

/// The per-home resource admission ledger, shared with local owner controls.
pub fn admission_db_path(wardian_home: &Path) -> PathBuf {
    wardian_home.join("resource-admission.db")
}

const MAX_CAPACITY_CONFIG: u32 = 4096;
const MAX_REFERENCE_BYTES: usize = 256;
const PROMOTE_AFTER_MS: i64 = 30_000;
const DEFAULT_PRE_EFFECT_WAIT_MS: i64 = 5 * 60 * 1_000;
pub const MEASUREMENT_FRESHNESS_MS: i64 = 2_000;

#[derive(Debug, thiserror::Error)]
pub enum AdmissionError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("This request key belongs to a different execution")]
    KeyConflict,
    #[error("The admission attempt or policy revision is stale")]
    StaleAttempt,
    #[error("Resource admission queue is full")]
    QueueFull,
    #[error("Resource admission I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Resource admission storage is unavailable: {0}")]
    Storage(#[from] rusqlite::Error),
    #[error("Resource admission record is invalid: {0}")]
    Record(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, AdmissionError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Interactive,
    Background,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRequest {
    /// Stable execution identity, for example an interaction or invocation key.
    pub key: String,
    /// Stable dispatching principal, shared by all its workers and retries.
    pub owner: String,
    pub project: String,
    pub provider: String,
    /// Immutable digest from the owning route. The ledger stores no input body.
    pub input_digest: String,
    pub lane: Lane,
}

impl AdmissionRequest {
    fn validate(&self) -> Result<()> {
        if [&self.key, &self.owner, &self.project, &self.provider]
            .into_iter()
            .any(|value| {
                value.is_empty()
                    || value.len() > MAX_REFERENCE_BYTES
                    || value.chars().any(char::is_control)
            })
            || self.input_digest.len() != 64
            || !self
                .input_digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(AdmissionError::Invalid("Execution identity is invalid"));
        }
        Ok(())
    }
}

/// Capacities count active reservations, submitted attempts and unknown owners.
/// Filesystem and memory guards are measured in bytes at the start boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourcePolicy {
    pub max_active: u32,
    pub interactive_reserve: u32,
    /// Shared queue capacity, with `interactive_reserve` extra entries available
    /// only to interactive requests when the shared queue is full.
    pub max_pending: u32,
    pub max_active_per_owner: Option<u32>,
    pub max_active_per_project: Option<u32>,
    pub max_machine_processes: Option<u32>,
    pub min_available_memory_bytes: Option<u64>,
    pub min_workspace_free_bytes: Option<u64>,
    pub providers: BTreeMap<String, ProviderPolicy>,
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        Self {
            max_active: 8,
            interactive_reserve: 1,
            max_pending: 128,
            max_active_per_owner: None,
            max_active_per_project: None,
            max_machine_processes: None,
            min_available_memory_bytes: None,
            min_workspace_free_bytes: None,
            providers: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderPolicy {
    pub max_active: Option<u32>,
    pub start_window: Option<StartWindow>,
    pub declared_cost_window: Option<DeclaredCostWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartWindow {
    pub seconds: u32,
    pub max_starts: u32,
}

/// These units are declared operator estimates. The provider's actual charges
/// may differ or be unavailable. A missing estimate cannot satisfy this limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredCostWindow {
    pub seconds: u32,
    pub max_microunits: u64,
    pub estimated_microunits_per_start: Option<u64>,
}

impl ResourcePolicy {
    /// Validate bounds before updating the host policy revision.
    pub fn validate(&self) -> Result<()> {
        if self.max_active > MAX_CAPACITY_CONFIG
            || self.max_active < self.interactive_reserve
            || self.interactive_reserve == 0
            || !(1..=MAX_CAPACITY_CONFIG).contains(&self.max_pending)
            || self.providers.len() > MAX_CAPACITY_CONFIG as usize
            || self.max_active_per_owner == Some(0)
            || self.max_active_per_project == Some(0)
            || self.max_machine_processes == Some(0)
        {
            return Err(AdmissionError::Invalid(
                "Resource policy has invalid capacities",
            ));
        }
        for (provider, policy) in &self.providers {
            if provider.is_empty()
                || provider.len() > MAX_REFERENCE_BYTES
                || policy.max_active == Some(0)
                || policy
                    .start_window
                    .is_some_and(|window| window.seconds == 0 || window.max_starts == 0)
                || policy.declared_cost_window.is_some_and(|window| {
                    window.seconds == 0
                        || window.max_microunits == 0
                        || window.max_microunits > i64::MAX as u64
                        || window
                            .estimated_microunits_per_start
                            .is_some_and(|estimate| estimate > window.max_microunits)
                })
            {
                return Err(AdmissionError::Invalid(
                    "Provider policy has invalid budget units",
                ));
            }
        }
        Ok(())
    }
}

/// Point measurements taken by the host for the specific start candidate.
/// `None` explicitly represents an unavailable measurement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measurements {
    pub machine_processes: Option<u32>,
    pub available_memory_bytes: Option<u64>,
    pub workspace_free_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionState {
    Pending,
    Reserved,
    Submitted,
    Unknown,
    Completed,
    Cancelled,
    Rejected,
}

impl AdmissionState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Reserved => "reserved",
            Self::Submitted => "submitted",
            Self::Unknown => "unknown",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingReason {
    QueueOrder,
    AwaitingOwner,
    Backoff,
    MachineCapacity,
    InteractiveReserve,
    OwnerCapacity,
    ProjectCapacity,
    ProviderCapacity,
    ProviderStartWindow,
    DeclaredCostWindow,
    ProviderBudgetUnavailable,
    CostEstimateUnavailable,
    ProcessCountUnavailable,
    ProcessPressure,
    MemoryUnavailable,
    MemoryPressure,
    DiskUnavailable,
    DiskPressure,
    MeasurementStale,
    ConversationBusy,
    LifecycleBusy,
    LeaseUnavailable,
    HeadlessExecutionBlocked,
    DeadlineExpired,
    PolicyChanged,
    ClosureUnverified,
    CancellationRequested,
}

impl WaitingReason {
    pub fn unavailable(self) -> bool {
        matches!(
            self,
            Self::ProviderBudgetUnavailable
                | Self::CostEstimateUnavailable
                | Self::ProcessCountUnavailable
                | Self::MemoryUnavailable
                | Self::DiskUnavailable
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionEntry {
    pub request: AdmissionRequest,
    pub state: AdmissionState,
    pub attempt: u64,
    pub queued_at_ms: i64,
    /// The original pre-effect wait deadline. Reattachment cannot extend it.
    #[serde(default)]
    pub deadline_at_ms: Option<i64>,
    pub eligible_at_ms: i64,
    pub reason: Option<WaitingReason>,
    pub measured: Option<Measurements>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at_ms: Option<i64>,
    pub estimated_microunits: Option<u64>,
    pub cancellation_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at_ms: Option<i64>,
    /// A temporary process start crossed the effect gate. Provider
    /// acceptance and process closure are independent of this fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_effect_possible_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure: Option<CapacityClosure>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    Reserved(Reservation),
    Waiting(WaitingReason),
    Existing(AdmissionState),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Enrollment {
    Attached,
    Existing(AdmissionState),
}

/// Durable identity for joining capacity to the dispatch journal. The
/// reservation ordinal is distinct from the execution attempt ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapacityReceipt {
    pub key: String,
    pub reservation_attempt: u64,
    pub dispatch_attempt_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Submission {
    Admitted(CapacityReceipt),
    Waiting(WaitingReason),
}

/// Exact ownership evidence supplied by the process supervisor or recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityClosure {
    NoProcess,
    ProcessClosed,
}

#[derive(Debug, Serialize)]
pub struct AdmissionSnapshot {
    pub policy: ResourcePolicy,
    pub policy_revision: u64,
    /// Attached, unblocked candidates, ordered by the current dispatch policy.
    pub dispatch_order: Vec<String>,
    /// Open records in arrival order. Terminal records remain available by key.
    pub entries: Vec<AdmissionEntry>,
}

/// Fences one acquisition attempt. The token is internal to the host; the
/// inspected queue exposes the immutable key, attempt ordinal and facts only.
#[derive(Debug, PartialEq, Eq)]
pub struct Reservation {
    key: String,
    attempt: u64,
    fence: String,
    policy_revision: u64,
}

impl Reservation {
    pub fn attempt(&self) -> u64 {
        self.attempt
    }
}
