//! Stable, minimal causal lookup contract shared by the managed CLI and MCP.

use crate::control::{DeliveryTransportKind, InteractionKind, InteractionStatus, ReplyStatus};
use crate::native_transport::NativeDeliveryPhase;
use crate::temporary_workers::{TemporaryWorkerKind, TemporaryWorkerState};
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_ATTEMPT_LIMIT: u32 = 10;
pub const MAX_ATTEMPT_LIMIT: u32 = 25;
pub const MAX_REFERENCE_BYTES: usize = 192;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    Interaction,
    Worker,
}

/// One exact, previously observed execution. An attempt cursor is valid only
/// for a visible attempt belonging to the requested interaction.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CausalQuery {
    pub kind: SubjectKind,
    pub id: String,
    pub after_attempt: Option<String>,
    pub attempt_limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Interaction,
    DeliveryAttempt,
    ManagedAdmission,
    AutomationAdmission,
    RemoteUserAdmission,
    StructuredReply,
    NativeDelivery,
    TaskTurn,
    Worker,
}

/// A reference to a durable record. It is neither a credential nor permission
/// to open the underlying record or any linked record.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct EvidenceRef {
    pub kind: EvidenceKind,
    pub id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CausalOrigin {
    Unknown,
    User,
    Automation { run_id: String, node_id: String },
    Agent { agent_id: String },
    ProviderChild,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CausalSubject {
    Interaction {
        interaction_kind: Option<InteractionKind>,
        status: Option<InteractionStatus>,
        managed_delivery_state: Option<String>,
        native_phase: Option<NativeDeliveryPhase>,
    },
    Worker {
        worker_kind: Option<TemporaryWorkerKind>,
        status: Option<TemporaryWorkerState>,
        attempt_number: Option<u32>,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CausalAttempt {
    pub evidence: EvidenceRef,
    pub target_agent_id: Option<String>,
    pub transport: Option<DeliveryTransportKind>,
    pub generation: u64,
    pub status: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CausalReply {
    pub status: ReplyStatus,
    pub evidence: EvidenceRef,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Supersession {
    Unknown,
    NativeDeliverySuperseded { evidence: EvidenceRef },
    ConflictingTurnOutcomeDisregarded { evidence: EvidenceRef },
}

/// `null` means no safe, visible evidence for the field. In particular, a
/// missing parent and a parent outside the caller's view look identical.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CausalReport {
    pub schema_version: u32,
    pub subject_id: String,
    pub subject: CausalSubject,
    pub origin: CausalOrigin,
    pub authority: Option<EvidenceRef>,
    pub parent: Option<EvidenceRef>,
    pub reply: Option<CausalReply>,
    pub supersession: Supersession,
    pub evidence: Vec<EvidenceRef>,
    pub attempts: Vec<CausalAttempt>,
    pub next_attempt: Option<String>,
}

impl CausalReport {
    /// Correlate the returned version and identity with the exact requested execution.
    pub fn matches_query(&self, query: &CausalQuery) -> bool {
        self.schema_version == SCHEMA_VERSION
            && self.subject_id == query.id
            && matches!(
                (&self.subject, query.kind),
                (CausalSubject::Interaction { .. }, SubjectKind::Interaction)
                    | (CausalSubject::Worker { .. }, SubjectKind::Worker)
            )
    }
}
