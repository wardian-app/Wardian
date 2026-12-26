//! Retained stop fences for captured Codex and Pi PTY/background runtimes.
//! Lifecycle callers register synchronously before their first await. A waiter
//! never owns the child handles; only observed exit releases the process fence.
use crate::spawn_operations::startup::{StartupAttempt, StartupProcess};
use crate::state::terminal_session::{TerminalBrokerError, TerminalSessionBroker};
use crate::state::ActiveAgent;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use wardian_core::agent_lifecycle_intent::{confirm_agent_pause_stop, PauseTarget};

#[cfg(test)]
#[path = "codex_stop/tests.rs"]
mod tests;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key(PathBuf, String);

type Registry = HashMap<Key, Vec<Arc<Entry>>>;
fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

#[derive(Clone)]
enum Status {
    Captured,
    Running,
    Failed(String),
    Exited,
}

struct Entry {
    keys: Vec<Key>,
    runtime: Mutex<Option<ActiveAgent>>,
    status: watch::Sender<Status>,
    timeout: Duration,
    terminal: Option<TerminalCleanup>,
    provider: &'static str,
    generation: Option<u64>,
    status_arc: Arc<Mutex<String>>,
    terminal_complete: std::sync::atomic::AtomicBool,
    prior_hold: Option<wardian_core::conversation_lease::ConversationLeaseOwner>,
    pause_confirmation: Option<(i64, PauseTarget)>,
    tree_exited: std::sync::atomic::AtomicBool,
    codex_owner: Option<crate::delivery::native_broker::CapturedCodexStop>,
    recovery_owner: Option<RecoveryOwner>,
    startup: Option<Arc<StartupAttempt>>,
    writer_exit: Mutex<Option<Arc<crate::delivery::codex_shared::CodexThreadExit>>>,
    thread_id: Option<String>,
    executor: Option<tokio::runtime::Handle>,
}

struct RecoveryOwner {
    broker: Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
    generation: u64,
}

struct TerminalCleanup {
    broker: Arc<TerminalSessionBroker>,
    executor: tokio::runtime::Handle,
    generation: u64,
    remove: bool,
}

impl TerminalCleanup {
    fn terminate(&self, agent_id: &str) -> Result<(), String> {
        match self.executor.block_on(async {
            if self.remove {
                self.broker
                    .terminate_and_remove_runtime(agent_id, self.generation)
                    .await
            } else {
                self.broker
                    .terminate_runtime(agent_id, self.generation)
                    .await
            }
        }) {
            Ok(()) | Err(TerminalBrokerError::SessionNotFound) => Ok(()),
            Err(TerminalBrokerError::StaleRuntimeGeneration { .. }) if self.remove => Ok(()),
            Err(error) => Err(format!(
                "Cannot terminate captured Codex terminal generation {}; fence retained: {error}",
                self.generation
            )),
        }
    }
}

/// Validate while the runtime is still in the roster. No ownership has moved
/// if this fails. Caller retains per-agent lifecycle exclusion through capture.
pub(crate) fn prepare_stop(home: &Path, agent_id: &str) -> Result<StopRegistration, String> {
    prepare_with_timeout(home, agent_id, Duration::from_secs(5))
}

/// Pi cleanup uses only captured child handles, never a discovered PID tree.
pub(crate) fn prepare_pi_stop(home: &Path, agent_id: &str) -> Result<StopRegistration, String> {
    let mut registration = prepare_stop(home, agent_id)?;
    registration.provider = "pi";
    Ok(registration)
}

fn prepare_with_timeout(
    home: &Path,
    agent_id: &str,
    timeout: Duration,
) -> Result<StopRegistration, String> {
    Ok(StopRegistration {
        key: key(home, agent_id)?,
        timeout,
        terminal: None,
        remove_terminal: false,
        provider: "codex",
        prior_hold: None,
        pause_confirmation: None,
        codex_owner: None,
        recovery_owner: None,
        startup: None,
        executor: tokio::runtime::Handle::try_current().ok(),
    })
}

#[must_use = "validate before roster removal, then capture synchronously"]
pub(crate) struct StopRegistration {
    key: Key,
    timeout: Duration,
    terminal: Option<(Arc<TerminalSessionBroker>, tokio::runtime::Handle)>,
    remove_terminal: bool,
    provider: &'static str,
    prior_hold: Option<wardian_core::conversation_lease::ConversationLeaseOwner>,
    pause_confirmation: Option<(i64, PauseTarget)>,
    codex_owner: Option<crate::delivery::native_broker::CapturedCodexStop>,
    recovery_owner: Option<RecoveryOwner>,
    startup: Option<Arc<StartupAttempt>>,
    executor: Option<tokio::runtime::Handle>,
}

impl StopRegistration {
    /// Report this runtime's exact exit to its cancellable launch attempt.
    pub(crate) fn with_startup(mut self, startup: Arc<StartupAttempt>) -> Self {
        self.startup = Some(startup);
        self
    }

    /// Dispose the exact provisional daemon only after this captured TUI joins.
    /// A failed join retains this obligation with the same retryable stop.
    pub(crate) fn with_recovery_owner(
        mut self,
        broker: Arc<crate::delivery::native_broker::NativeDeliveryBroker>,
        generation: u64,
    ) -> Self {
        self.recovery_owner = Some(RecoveryOwner { broker, generation });
        self
    }

    /// Transfer the exact native owner and creation gate before runtime capture.
    pub(crate) fn with_codex_owner(
        mut self,
        owner: crate::delivery::native_broker::CapturedCodexStop,
    ) -> Result<Self, String> {
        if self.executor.is_none() {
            return Err("Cannot retain Codex owner cleanup without its async executor".into());
        }
        self.codex_owner = Some(owner);
        Ok(self)
    }
    /// Bind only the acquisition created immediately before this exact capture.
    pub(crate) fn with_prior_hold(
        mut self,
        hold: Option<wardian_core::conversation_lease::ConversationLeaseOwner>,
    ) -> Self {
        self.prior_hold = hold;
        self
    }

    pub(crate) fn with_pause_confirmation(mut self, pause: Option<(i64, PauseTarget)>) -> Self {
        self.pause_confirmation = pause;
        self
    }

    /// An uninstalled candidate has no roster owner to clean its terminal actor.
    /// Capture the executor before spawn so cancellation cleanup can await the
    /// exact broker generation from the retained stop worker's own thread.
    pub(crate) fn with_terminal_cleanup(
        mut self,
        broker: Arc<TerminalSessionBroker>,
    ) -> Result<Self, String> {
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|error| format!("Cannot reserve Codex terminal cleanup executor: {error}"))?;
        self.terminal = Some((broker, executor));
        Ok(self)
    }

    pub(crate) fn with_recovery_terminal_cleanup(
        mut self,
        broker: Arc<TerminalSessionBroker>,
    ) -> Result<Self, String> {
        self.remove_terminal = true;
        self.with_terminal_cleanup(broker)
    }

    /// Recovery's detached cleanup removes the exact terminal under the
    /// lifecycle gate, independently of the retained child join.
    pub(crate) fn without_terminal_cleanup(mut self) -> Self {
        self.terminal = None;
        self
    }

    /// Infallible, synchronous handoff immediately after roster removal. This
    /// must precede EVERY fallible operation/await after taking ActiveAgent.
    /// The returned guard starts cleanup on Drop, including broker-await abort.
    pub(crate) fn capture(self, agent: ActiveAgent) -> StopGuard {
        let (status, _) = watch::channel(Status::Captured);
        let thread_id = agent
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .resume_session
            .clone()
            .filter(|id| !id.is_empty());
        // Keep the terminal identity independently: process exit clears the
        // ActiveAgent field, but must not discard its pending broker cleanup.
        let terminal = self.terminal.and_then(|(broker, executor)| {
            agent.runtime_generation.map(|generation| TerminalCleanup {
                broker,
                executor,
                generation,
                remove: self.remove_terminal,
            })
        });
        let entry = Arc::new(Entry {
            keys: vec![self.key],
            generation: agent.runtime_generation,
            status_arc: agent.current_status.clone(),
            runtime: Mutex::new(Some(agent)),
            status,
            timeout: self.timeout,
            terminal,
            provider: self.provider,
            terminal_complete: std::sync::atomic::AtomicBool::new(false),
            prior_hold: self.prior_hold,
            pause_confirmation: self.pause_confirmation,
            tree_exited: std::sync::atomic::AtomicBool::new(false),
            codex_owner: self.codex_owner,
            recovery_owner: self.recovery_owner,
            startup: self.startup,
            writer_exit: Mutex::new(None),
            thread_id,
            executor: self.executor,
        });
        let guard = StopGuard(Some(entry.clone()));
        let mut map = registry().lock().unwrap_or_else(|error| error.into_inner());
        for key in &entry.keys {
            map.entry(key.clone()).or_default().push(entry.clone());
        }
        guard
    }
}

#[must_use = "hold across broker shutdown, then begin_stop and wait"]
pub(crate) struct StopGuard(Option<Arc<Entry>>);

impl StopGuard {
    pub(crate) fn begin_stop(mut self) -> StopHandle {
        let entry = self.0.take().expect("captured stop guard");
        start(&entry, true);
        StopHandle(entry)
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        if let Some(entry) = self.0.take() {
            start(&entry, true);
        }
    }
}

#[derive(Clone)]
pub(crate) struct StopHandle(Arc<Entry>);

impl StopHandle {
    pub(crate) fn provider_label(&self) -> &'static str {
        if self.0.provider == "pi" {
            "Pi"
        } else {
            "Codex"
        }
    }

    /// Cancellation only drops this observer. The registry and cleanup worker
    /// retain the runtime, including after timeout, kill/wait error or panic.
    pub(crate) async fn wait(&self) -> Result<(), String> {
        wait(&self.0).await?;
        // A cancelled Pi registration can await cleanup before its startup
        // owner observes capture. Preserve the exact exit receipt for that owner.
        if self.0.provider != "pi" {
            release(&self.0);
        }
        Ok(())
    }

    /// Observe exact thread-writer closure after the captured stop finished.
    pub(crate) async fn wait_for_writer_exit(&self) -> Result<bool, String> {
        self.wait().await?;
        let receipt = self
            .0
            .writer_exit
            .lock()
            .map_err(|_| "Codex writer exit receipt lock poisoned")?;
        Ok(receipt.is_some())
    }

    /// Observe a later exit after an uncertain stop, without issuing another
    /// kill. Failed terminal cleanup still requires an explicit lifecycle retry.
    pub(crate) fn observe_exit(&self) -> Result<bool, String> {
        let entry = &self.0;
        if matches!(*entry.status.borrow(), Status::Exited) {
            release(entry);
            return Ok(true);
        }
        if !matches!(*entry.status.borrow(), Status::Failed(_))
            || !entry
                .terminal_complete
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(false);
        }
        // Direct-child exit cannot upgrade a failed tree join into a receipt.
        if entry.prior_hold.is_some() || entry.codex_owner.is_some() {
            return Ok(false);
        }
        let mut runtime = match entry.runtime.try_lock() {
            Ok(runtime) => runtime,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
        };
        if let Some(agent) = runtime.as_mut() {
            if !poll_exited(agent)? {
                return Ok(false);
            }
        }
        drop(runtime.take());
        release(entry);
        entry.status.send_replace(Status::Exited);
        Ok(true)
    }
}

/// Cancellation can capture before the startup observer sees roster publication.
/// Match the retained incarnation even after exit cleared its runtime fields.
pub(crate) fn matching_pi_stop(
    home: &Path,
    agent_id: &str,
    generation: u64,
    status_arc: &Arc<Mutex<String>>,
) -> Result<Option<StopHandle>, String> {
    Ok(entries(&key(home, agent_id)?)
        .into_iter()
        .find(|entry| {
            entry.provider == "pi"
                && entry.generation == Some(generation)
                && Arc::ptr_eq(&entry.status_arc, status_arc)
        })
        .map(StopHandle))
}

/// Call before new launch/migration/deletion under existing lifecycle exclusion.
/// Captured/running stops wait; failed stops remain fenced and return their error.
/// No stop is implicitly retried, and no native message or provider work is replayed.
pub(crate) async fn await_quiescent(home: &Path, agent_id: &str) -> Result<(), String> {
    quiescence_check(home, agent_id)?.wait().await
}

pub(crate) struct QuiescenceCheck(Key);

/// Resolve the filesystem identity before polling the in-memory stop registry.
pub(crate) fn quiescence_check(home: &Path, agent_id: &str) -> Result<QuiescenceCheck, String> {
    key(home, agent_id).map(QuiescenceCheck)
}

impl QuiescenceCheck {
    pub(crate) async fn wait(self) -> Result<(), String> {
        loop {
            let entries = entries(&self.0);
            if entries.is_empty() {
                return Ok(());
            }
            for entry in entries {
                wait(&entry).await?;
                release(&entry);
            }
            // Re-read after waiting so another captured incarnation is not erased.
        }
    }
}

/// Explicit retry against the SAME retained handles; call await_quiescent next.
/// A still-captured guard belongs to its lifecycle caller and is not preempted.
pub(crate) fn retry_stop(home: &Path, agent_id: &str) -> Result<(), String> {
    for entry in entries(&key(home, agent_id)?) {
        start(&entry, false);
    }
    Ok(())
}

/// Online lifecycle recovery uses only an acquisition already bound to retained
/// runtime handles. An older persisted hold without that binding stays fenced.
pub(crate) async fn recover_prior_hold(home: &Path, agent_id: &str) -> Result<(), String> {
    recover_matching_hold(home, agent_id, None).await
}

/// Retry the retained worker for the exact hold attached to a Pause revision.
pub(crate) async fn recover_pause_hold(
    home: &Path,
    agent_id: &str,
    acquisition_id: &str,
) -> Result<(), String> {
    recover_matching_hold(home, agent_id, Some(acquisition_id)).await
}

async fn recover_matching_hold(
    home: &Path,
    agent_id: &str,
    acquisition_id: Option<&str>,
) -> Result<(), String> {
    for entry in entries(&key(home, agent_id)?) {
        if entry
            .prior_hold
            .as_ref()
            .is_some_and(|hold| acquisition_id.is_none_or(|id| hold.acquisition_id == id))
        {
            start(&entry, false);
            wait(&entry).await?;
            release(&entry);
        }
    }
    Ok(())
}

/// Operator fallback must not replace an existing retained-handle stop owner.
/// Call while holding the per-agent lifecycle gate; do not retry or consume it.
pub(crate) fn has_retained_stop(home: &Path, agent_id: &str) -> Result<bool, String> {
    Ok(!entries(&key(home, agent_id)?).is_empty())
}

fn entries(key: &Key) -> Vec<Arc<Entry>> {
    registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(key)
        .cloned()
        .unwrap_or_default()
}

fn key(home: &Path, id: &str) -> Result<Key, String> {
    if !home.is_absolute()
        || id.trim() != id
        || id.contains(['/', '\\'])
        || !matches!(
            Path::new(id).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err("Codex stop requires an absolute home and one complete agent ID".into());
    }
    let home = std::fs::canonicalize(home)
        .map_err(|error| format!("Cannot identify Codex stop home: {error}"))?;
    #[cfg(windows)]
    let home = PathBuf::from(crate::utils::fs::strip_windows_verbatim_prefix(
        home.to_str().ok_or("Codex stop home is not UTF-8")?,
    ));
    Ok(Key(home, id.to_owned()))
}

async fn wait(entry: &Arc<Entry>) -> Result<(), String> {
    let mut status = entry.status.subscribe();
    loop {
        match status.borrow_and_update().clone() {
            Status::Exited => return Ok(()),
            Status::Failed(error) => return Err(error),
            Status::Captured | Status::Running => {}
        }
        status
            .changed()
            .await
            .map_err(|_| "Codex stop observer closed without exit evidence".to_owned())?;
    }
}

fn start(entry: &Arc<Entry>, allow_captured: bool) {
    let started = entry.status.send_if_modified(|status| {
        if matches!(status, Status::Failed(_))
            || (allow_captured && matches!(status, Status::Captured))
        {
            *status = Status::Running;
            true
        } else {
            false
        }
    });
    if !started {
        return;
    }
    let worker = entry.clone();
    let spawned = std::thread::Builder::new().name("codex-stop".into()).spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut runtime = worker.runtime.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(agent) = runtime.as_mut() {
                {
                    let config = agent.config.lock().unwrap_or_else(|error| error.into_inner());
                    if config.session_id != worker.keys[0].1 || config.provider != worker.provider {
                        return Err("Captured runtime does not match the reserved Codex identity; runtime retained".into());
                    }
                }
                if let Some(terminal) = &worker.terminal {
                    terminal.terminate(&worker.keys[0].1)?;
                }
                worker.terminal_complete.store(true, std::sync::atomic::Ordering::Release);
                if worker.recovery_owner.is_some()
                    || worker.startup.is_some()
                {
                    stop_recovery_runtime(&worker, agent)?;
                } else if worker.prior_hold.is_some() || worker.codex_owner.is_some() {
                    stop_held_runtime(&worker, agent)?;
                } else {
                    stop_and_join(agent, worker.timeout, worker.provider == "pi")?;
                }
            }
            if let Some(owner) = &worker.recovery_owner {
                let executor = worker.executor.as_ref().ok_or("Codex recovery cleanup executor unavailable")?;
                executor.block_on(owner.broker.dispose_codex_generation(&worker.keys[0].1, owner.generation))
                    .map_err(|error| error.to_string())?;
            }
            let mut writer_exit = worker.writer_exit.lock().unwrap_or_else(|error| error.into_inner());
            if writer_exit.is_none() {
                if let Some(owner) = &worker.codex_owner {
                    let executor = worker.executor.as_ref().ok_or("Codex owner cleanup executor unavailable")?;
                    *writer_exit = executor.block_on(owner.finish(
                        worker.thread_id.as_deref().filter(|_| worker.prior_hold.is_some()),
                        worker.tree_exited.load(std::sync::atomic::Ordering::Acquire),
                    )).map_err(|error| error.to_string())?;
                }
            }
            if let Some(owner) = &worker.prior_hold {
                if let (Some(receipt), Some(captured_owner)) = (writer_exit.as_ref(), worker.codex_owner.as_ref()) {
                    let leases = wardian_core::conversation_lease::load_leases_checked()?;
                    let hold = leases.iter().find(|hold| hold.owner() == *owner)
                        .ok_or("Bound Codex hold is missing; writer receipt retained")?;
                    // The private receipt validates agent/owner-generation/thread and
                    // compares the entire acquisition under both lease locks.
                    captured_owner.release_hold(receipt, hold, |exact| {
                        if let Some((revision, target)) = worker.pause_confirmation {
                            confirm_agent_pause_stop(&exact.agent_id, revision, target)
                                .map_err(|error| error.to_string())?;
                        }
                        Ok(())
                    })?;
                } else {
                    log_retained_writer_hold();
                }
            }
            // Terminal cleanup (when captured) and every child exit completed
            // before ActiveAgent Drop and release of the retained stop fence.
            drop(runtime.take());
            if let Some(startup) = &worker.startup {
                // Windows proves the whole tree through its Job Object. Elsewhere
                // the joined child is the terminal's session leader.
                if !cfg!(windows) || worker.tree_exited.load(std::sync::atomic::Ordering::Acquire) {
                    startup.joined(StartupProcess::Terminal);
                }
            }
            Ok(())
        })).unwrap_or_else(|_| Err("Codex stop worker panicked; runtime and fence retained".into()));
        match result {
            Ok(()) => {
                // Remove only this exact entry; a later capture is independent.
                // Pi startup may observe a cancelled registration after its
                // worker exits. Preserve that exact completion until observed.
                if worker.provider != "pi" {
                    release(&worker);
                }
                worker.status.send_replace(Status::Exited);
            }
            Err(error) => { worker.status.send_replace(Status::Failed(error)); }
        }
    });
    if let Err(error) = spawned {
        entry.status.send_replace(Status::Failed(format!(
            "Cannot start Codex stop worker; runtime retained: {error}"
        )));
    }
}

fn log_retained_writer_hold() {
    crate::manager::log_debug(
        "[WARDIAN] Codex prior-session hold retained: terminal exit does not prove the exact thread writer exited; inspect writer ownership before operator release",
    );
}

fn stop_recovery_runtime(entry: &Entry, agent: &mut ActiveAgent) -> Result<(), String> {
    #[cfg(windows)]
    if !entry.tree_exited.load(std::sync::atomic::Ordering::Acquire)
        && agent.job_object.as_ref().is_some_and(|job| {
            !job.contained_from_launch()
                || agent.child_process.is_none()
                || !agent.background_processes.is_empty()
                || entry.executor.is_none()
        })
    {
        return Err("Could not verify the captured Codex tree; runtime and owner retained".into());
    }
    stop_held_runtime(entry, agent)
}

fn stop_held_runtime(entry: &Entry, agent: &mut ActiveAgent) -> Result<(), String> {
    if entry.tree_exited.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    #[cfg(windows)]
    if let (Some(job), Some(child), Some(executor)) = (
        agent
            .job_object
            .as_ref()
            .filter(|job| job.contained_from_launch()),
        agent.child_process.as_mut(),
        entry.executor.as_ref(),
    ) {
        if agent.background_processes.is_empty() {
            // Reuse the established handle-based tree verifier. Do not drop
            // the job or child before its receipt; retain that receipt if the
            // subsequent lease release fails.
            executor.block_on(job.stop_and_join(child.as_mut()))?;
            entry
                .tree_exited
                .store(true, std::sync::atomic::Ordering::Release);
            agent.process_id = None;
            agent.runtime_generation = None;
            agent.child_process.take();
            agent.job_object.take();
            return Ok(());
        }
    }
    // Completing an uncontained stop permits fresh rotation. It does not
    // establish tree exit or authorize reuse of the held old session.
    stop_and_join(agent, entry.timeout, false)
}

fn release(entry: &Arc<Entry>) {
    let mut map = registry().lock().unwrap_or_else(|error| error.into_inner());
    for key in &entry.keys {
        if let Some(entries) = map.get_mut(key) {
            entries.retain(|current| !Arc::ptr_eq(current, entry));
        }
        if map.get(key).is_some_and(Vec::is_empty) {
            map.remove(key);
        }
    }
}

fn stop_and_join(
    agent: &mut ActiveAgent,
    timeout: Duration,
    retained_only: bool,
) -> Result<(), String> {
    // Preserve Pi's retained-child policy on retries as well as initial cleanup.
    #[cfg(not(windows))]
    let _ = retained_only;
    if poll_exited(agent)? {
        return Ok(());
    }
    let mut failure = None;
    if let Some(child) = agent.child_process.as_mut() {
        #[cfg(windows)]
        if let Some(pid) = child.process_id().filter(|_| !retained_only) {
            if let Err(error) = crate::utils::process::force_kill_process_tree(pid) {
                failure = Some(error);
            }
        }
        if let Err(error) = child.kill() {
            failure = Some(error.to_string());
        }
    }
    for child in &mut agent.background_processes {
        #[cfg(windows)]
        if !retained_only {
            if let Err(error) = crate::utils::process::force_kill_process_tree(child.id()) {
                failure = Some(error);
            }
        }
        if let Err(error) = child.kill() {
            failure = Some(error.to_string());
        }
    }
    #[cfg(windows)]
    {
        if !retained_only {
            agent.job_object.take();
        }
    }
    let deadline = Instant::now() + timeout;
    loop {
        if poll_exited(agent)? {
            return Ok(());
        }
        if let Some(error) = failure {
            return Err(format!(
                "Codex kill failed before observed exit; runtime retained: {error}"
            ));
        }
        if Instant::now() >= deadline {
            return Err("Timed out joining Codex children; runtime and fence retained; explicit retry required".into());
        }
        std::thread::sleep(
            Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn poll_exited(agent: &mut ActiveAgent) -> Result<bool, String> {
    // Every exit observer must reject a missing retained TUI handle. Empty
    // fields alone cannot prove a runtime with a live identity has exited.
    if agent.child_process.is_none()
        && (agent.process_id.is_some() || agent.runtime_generation.is_some())
    {
        return Err(
            "Cannot prove provider TUI exit: captured child handle is missing; fence retained"
                .into(),
        );
    }
    if let Some(child) = agent.child_process.as_mut() {
        if child
            .try_wait()
            .map_err(|error| format!("Cannot observe Codex TUI exit; fence retained: {error}"))?
            .is_some()
        {
            agent.child_process.take();
            agent.process_id = None;
            agent.runtime_generation = None;
        }
    }
    let mut index = 0;
    while index < agent.background_processes.len() {
        if agent.background_processes[index]
            .try_wait()
            .map_err(|error| {
                format!("Cannot observe Codex background exit; fence retained: {error}")
            })?
            .is_some()
        {
            // try_wait already observed/reaped exit; consume its cached status
            // explicitly before releasing the retained child handle.
            agent
                .background_processes
                .remove(index)
                .wait()
                .map_err(|error| {
                    format!("Cannot finalize observed Codex background exit: {error}")
                })?;
        } else {
            index += 1;
        }
    }
    Ok(agent.child_process.is_none() && agent.background_processes.is_empty())
}
