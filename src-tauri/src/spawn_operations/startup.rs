//! One durable launch attempt until its runtime is published.
//!
//! The code that joins a process reports it here. A missing slot, a dropped
//! future or elapsed time is never evidence that a process has gone.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::watch;
use wardian_core::agent_spawn::startup::{self as ledger, StartupCancellation};

pub(crate) const CANCELLED: &str = "The spawn attempt was cancelled before publication";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupProcess {
    /// The app-server and its Job Object.
    Owner,
    /// The provider terminal and its Job Object.
    Terminal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Progress {
    #[default]
    NotReached,
    Held,
    Joined,
}

#[derive(Clone, Copy, Debug, Default)]
struct Processes {
    owner: Progress,
    terminal: Progress,
    /// The launch ended, so no further process can begin.
    closed: bool,
    cancelled: bool,
}

impl Processes {
    fn slot(&mut self, process: StartupProcess) -> &mut Progress {
        match process {
            StartupProcess::Owner => &mut self.owner,
            StartupProcess::Terminal => &mut self.terminal,
        }
    }

    fn stopped(&self) -> Option<StartupCancellation> {
        match (self.closed, self.owner, self.terminal) {
            (false, _, _) | (_, Progress::Held, _) | (_, _, Progress::Held) => None,
            (true, Progress::NotReached, Progress::NotReached) => {
                Some(StartupCancellation::NoStart)
            }
            (true, _, _) => Some(StartupCancellation::ProcessesJoined),
        }
    }
}

#[derive(Debug)]
pub(crate) struct StartupAttempt {
    pub(crate) operation_id: String,
    pub(crate) attempt_id: String,
    processes: watch::Sender<Processes>,
}

fn registry() -> &'static Mutex<HashMap<String, Weak<StartupAttempt>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Weak<StartupAttempt>>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

impl StartupAttempt {
    /// Register before the operation enters `launching`, so every attempt that
    /// can be cancelled can also be signalled.
    pub(crate) fn register(operation_id: &str, attempt_id: &str) -> Arc<Self> {
        let attempt = Arc::new(Self {
            operation_id: operation_id.into(),
            attempt_id: attempt_id.into(),
            processes: watch::channel(Processes::default()).0,
        });
        let mut attempts = registry().lock().unwrap_or_else(|error| error.into_inner());
        attempts.retain(|_, attempt| attempt.strong_count() > 0);
        attempts.insert(attempt_id.into(), Arc::downgrade(&attempt));
        attempt
    }

    fn find(attempt_id: &str) -> Option<Arc<Self>> {
        registry()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(attempt_id)?
            .upgrade()
    }

    /// Call immediately before the first effect that can create the process.
    pub(crate) fn begin(&self, process: StartupProcess) -> Result<(), String> {
        let mut allowed = false;
        self.processes.send_modify(|state| {
            allowed = !state.closed && !state.cancelled;
            if allowed {
                *state.slot(process) = Progress::Held;
            }
        });
        allowed.then_some(()).ok_or_else(|| CANCELLED.into())
    }

    /// Call only after the exact process tree was observed to exit.
    pub(crate) fn joined(&self, process: StartupProcess) {
        self.processes.send_modify(|state| {
            let slot = state.slot(process);
            if *slot == Progress::Held {
                *slot = Progress::Joined;
            }
        });
    }

    /// Nothing can begin after the launch itself has ended.
    pub(crate) fn close(&self) {
        self.processes.send_modify(|state| state.closed = true);
    }

    pub(crate) fn cancel(&self) {
        self.processes.send_modify(|state| state.cancelled = true);
    }

    /// Positive closure evidence, or nothing while any process may remain.
    pub(crate) fn evidence(&self) -> Option<StartupCancellation> {
        self.processes.borrow().stopped()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.processes.borrow().cancelled
    }

    pub(crate) async fn cancelled(&self) {
        let _ = self
            .processes
            .subscribe()
            .wait_for(|state| state.cancelled)
            .await;
    }

    async fn stopped(&self) -> StartupCancellation {
        let mut state = self.processes.subscribe();
        loop {
            state.mark_unchanged();
            if let Some(evidence) = self.evidence() {
                return evidence;
            }
            // This attempt owns the sender, so the channel stays open.
            let _ = state.changed().await;
        }
    }

    /// Win publication before the runtime first enters the roster.
    pub(crate) async fn claim_publication(&self) -> Result<(), String> {
        let (operation_id, attempt_id) = (self.operation_id.clone(), self.attempt_id.clone());
        match tokio::task::spawn_blocking(move || {
            ledger::claim_publication(&operation_id, &attempt_id)
        })
        .await
        .map_err(|error| error.to_string())??
        {
            true => Ok(()),
            false => {
                // Cleanup can start before the cancelling caller signals.
                self.cancel();
                Err(CANCELLED.into())
            }
        }
    }
}

/// Signal an attempt whose cancellation is already durable, and record closure
/// when it is proved. The recorder outlives the caller that asked for it.
pub(super) fn signal_cancelled(
    operation_id: String,
    attempt_id: String,
) -> Option<tokio::task::JoinHandle<()>> {
    let attempt = StartupAttempt::find(&attempt_id)?;
    attempt.cancel();
    Some(tokio::spawn(async move {
        let evidence = attempt.stopped().await;
        let recorded = tokio::task::spawn_blocking(move || {
            ledger::record_stopped(&operation_id, &attempt_id, evidence)
        })
        .await;
        if !matches!(recorded, Ok(Ok(_))) {
            crate::manager::log_debug("[WARDIAN] spawn cancellation evidence was not recorded");
        }
    }))
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
