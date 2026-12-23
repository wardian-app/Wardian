//! Shared pre-submission decision for a registered agent's conversation.
//!
//! Callers still own their transport, durable queue, and provider evidence.
//! A decision never conveys a lease or authorizes a provider write by itself.

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::time::Instant;

/// A bounded live-task permit owned by its admitting host. A restart cannot
/// recreate this permit from the durable mailbox row.
#[derive(Debug, Clone)]
pub(crate) struct AutomationTaskFence {
    pub generation: u64,
    deadline: Instant,
    cancellation_marker: Option<PathBuf>,
    closed: Arc<AtomicBool>,
}

impl AutomationTaskFence {
    pub(crate) fn new(
        generation: u64,
        deadline: Instant,
        cancellation_marker: Option<PathBuf>,
    ) -> Self {
        Self {
            generation,
            deadline,
            cancellation_marker,
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
            && Instant::now() < self.deadline
            && self
                .cancellation_marker
                .as_ref()
                .is_none_or(|path| matches!(path.try_exists(), Ok(false)))
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Checked while the selected transport owns its last pre-write boundary.
#[derive(Clone)]
pub(crate) enum ProviderWriteAuthority {
    Remote(crate::remote::client_messages::ClientSendAuthority),
    Automation(AutomationTaskFence),
}

impl std::fmt::Debug for ProviderWriteAuthority {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Remote(_) => "Remote",
            Self::Automation(_) => "Automation",
        })
    }
}

impl From<crate::remote::client_messages::ClientSendAuthority> for ProviderWriteAuthority {
    fn from(authority: crate::remote::client_messages::ClientSendAuthority) -> Self {
        Self::Remote(authority)
    }
}

impl ProviderWriteAuthority {
    pub(crate) async fn acquire(
        &self,
    ) -> Result<Option<crate::remote::client_messages::ClientSendAuthorityPermit>, &'static str>
    {
        match self {
            Self::Remote(authority) => authority.acquire().await.map(Some),
            Self::Automation(fence) if fence.is_open() => Ok(None),
            Self::Automation(_) => Err("automation_task_closed"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAdmission {
    Ready,
    Busy,
    ApprovalRequired,
    Dormant,
    Failed,
    Leased,
    LeaseUnavailable,
    NotReady,
}

impl AgentAdmission {
    pub(crate) fn decide(status: &str, leased: bool, input_blocked: bool) -> Self {
        if leased || status == "headless" {
            return Self::Leased;
        }
        match status {
            "idle" if !input_blocked => Self::Ready,
            "processing" => Self::Busy,
            "action_required" => Self::ApprovalRequired,
            "off" => Self::Dormant,
            "error" => Self::Failed,
            _ => Self::NotReady,
        }
    }

    pub(crate) fn failure_code(self) -> &'static str {
        match self {
            Self::Busy => "target_processing",
            Self::ApprovalRequired => "target_action_required",
            Self::Dormant => "target_not_live",
            Self::Failed => "target_failed",
            Self::Leased => "conversation_leased",
            Self::LeaseUnavailable => "lease_unavailable",
            Self::NotReady | Self::Ready => "not_input_ready",
        }
    }
}
