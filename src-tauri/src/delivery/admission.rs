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
    target: Option<crate::control::LiveConversation>,
    deadline_ms: i64,
    detached: bool,
    claim: Option<(String, String)>,
    contention: Arc<tokio::sync::Notify>,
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
            target: None,
            deadline_ms: i64::MAX,
            detached: false,
            claim: None,
            contention: Arc::default(),
        }
    }

    pub(crate) fn bind(
        mut self,
        target: crate::control::LiveConversation,
        deadline_ms: i64,
    ) -> Self {
        self.deadline_ms = deadline_ms;
        self.target = Some(target);
        self
    }

    pub(crate) fn for_claim(
        mut self,
        claim: &wardian_core::db::agent_messaging::TaskClaim,
    ) -> Self {
        self.claim = Some((claim.record.id.clone(), claim.token.clone()));
        self
    }

    /// Only at a physical write, outside the database transactions that
    /// create and select the interaction.
    pub(crate) fn still_owned(&self) -> bool {
        use wardian_core::db::agent_messaging as store;
        self.claim.as_ref().is_none_or(|(id, token)| {
            store::with_db(|conn| {
                store::host_write_current(conn, id, token, self.generation, self.deadline_ms)
            })
            .unwrap_or(false)
        }) && self.permitted()
    }

    pub(crate) fn detached(mut self) -> Self {
        self.detached = true;
        self
    }

    pub(crate) fn window(
        &self,
        mode: wardian_core::db::agent_messaging::HostTaskMode,
    ) -> Result<wardian_core::db::agent_messaging::HostAdmission, &'static str> {
        let revision = match &self.target {
            Some(target) => target
                .revision
                .clone()
                .map_err(|_| "Lifecycle unavailable")?,
            #[cfg(test)]
            None => None,
            #[cfg(not(test))]
            None => return Err("Missing selected live conversation"),
        };
        Ok(wardian_core::db::agent_messaging::HostAdmission {
            mode,
            deadline_ms: self.deadline_ms,
            revision,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.write_allowed(None)
    }

    pub(crate) fn write_allowed(&self, fenced_generation: Option<u64>) -> bool {
        self.acquire_write(fenced_generation).is_ok()
    }

    pub(crate) fn acquire_write(
        &self,
        fenced_generation: Option<u64>,
    ) -> Result<Option<crate::control::LiveWritePermit>, &'static str> {
        if !self.permitted() {
            return Err("automation_task_closed");
        }
        let Some(target) = &self.target else {
            return Ok(None);
        };
        match target.acquire_write(self.detached, fenced_generation) {
            Ok(permit) if self.still_owned() => Ok(Some(permit)),
            Err("automation_task_contended") => {
                // Wake is only a hint. The monitor must see this exact ID at
                // the durable pending head after a proven prewrite release.
                self.contention.notify_one();
                Err("automation_task_contended")
            }
            _ => Err("automation_task_closed"),
        }
    }

    /// Called under the mailbox transaction. The store checks the persisted
    /// revision and deadline on this same connection, never recursively.
    pub(crate) fn claimable(&self) -> bool {
        if !self.permitted() {
            return false;
        }
        let Some(target) = self.target.as_ref() else {
            return true;
        };
        match target.current() {
            Ok(true) => true,
            Ok(false) => {
                // The worker may otherwise exit with an empty queue while
                // the recipient stays Idle. Preserve one wake across the race
                // between scheduling that worker and awaiting its decision.
                self.contention.notify_one();
                false
            }
            Err(_) => false,
        }
    }

    pub(crate) async fn wait_for_contention(&self) {
        self.contention.notified().await;
    }

    // The admission transaction already owns the exact configuration guard.
    pub(crate) fn permitted(&self) -> bool {
        !self.is_closed()
            && Instant::now() < self.deadline
            && chrono::Utc::now().timestamp_millis() < self.deadline_ms
            && self
                .cancellation_marker
                .as_ref()
                .is_none_or(|path| matches!(path.try_exists(), Ok(false)))
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// OpenCode's native dispatch record is single-use. A contended automation
/// must defer while it is still Queued, before reserving the HTTP message ID.
pub(crate) enum HttpWriteAuthority<'a> {
    Remote(&'a crate::remote::client_messages::ClientSendAuthority),
    Automation(
        &'a AutomationTaskFence,
        Option<crate::control::LiveWritePermit>,
    ),
}

impl<'a> HttpWriteAuthority<'a> {
    pub(crate) fn prepare(authority: &'a ProviderWriteAuthority) -> Result<Self, &'static str> {
        match authority {
            ProviderWriteAuthority::Remote(client) => Ok(Self::Remote(client)),
            ProviderWriteAuthority::Automation(fence) => {
                Ok(Self::Automation(fence, fence.acquire_write(None)?))
            }
        }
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
