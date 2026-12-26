use super::diagnostics::{SafeStderrDiagnostic, StderrRedactionContext};
use super::stderr_capture::CodexStderrCapture;
use super::*;
use crate::delivery::native_broker::NativeSessionSpec;
use crate::providers::ProviderFactory;
use crate::spawn_operations::startup::{StartupAttempt, StartupProcess};
use futures_util::FutureExt;
use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::process::{Child, Command};

#[path = "attachment.rs"]
mod attachment;
#[path = "initial_checkpoint.rs"]
pub(super) mod initial_checkpoint;
#[path = "policy.rs"]
mod policy;
#[cfg(test)]
#[path = "owner_preparation_tests.rs"]
mod preparation_tests;
#[cfg(windows)]
#[path = "startup_backfill.rs"]
mod startup_backfill;
#[path = "startup_resources.rs"]
mod startup_resources;
#[path = "owner_stop.rs"]
pub(super) mod stop;
pub use stop::CodexThreadExit;

const MAX_BACKFILL_EXTENSION: Duration = Duration::from_secs(60);
// Cancellation can return while a filesystem call is still running. Keep
// those jobs charged until their preparation turn has actually been released.
static OWNER_PREPARATION_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

/// Phase durations for one owner startup.
///
/// Startup crosses several process launches and an RPC handshake, so a single
/// total cannot say which one was slow. Each field is the wall time of exactly
/// one phase; `total` is the whole of `start`, which is larger than their sum
/// by the cheap bookkeeping between them.
#[derive(Default)]
pub(super) struct OwnerStartTimings {
    quiescent: std::time::Duration,
    home_preparation: std::time::Duration,
    habitat_workspace: std::time::Duration,
    codex_home: std::time::Duration,
    compact_home: std::time::Duration,
    codex_projection: std::time::Duration,
    managed_messaging: std::time::Duration,
    socket_recovery: std::time::Duration,
    launch_config: std::time::Duration,
    child_spawn: std::time::Duration,
    stderr_diagnostic: Value,
    socket_wait: std::time::Duration,
    socket_wait_diagnostic: Option<SocketWaitDiagnostic>,
    socket_wait_resources: Value,
    socket_wait_job: Value,
    socket_wait_backfill: Value,
    socket_wait_policy: &'static str,
    proxy_connect: std::time::Duration,
    initialize: std::time::Duration,
    launch_model: std::time::Duration,
    reviewer_checkpoint: std::time::Duration,
    total: std::time::Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SocketWaitOutcome {
    Ready,
    TimedOut,
    ChildExited,
    ChildStatusUnavailable,
    Cancelled,
}

impl SocketWaitOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::TimedOut => "timed_out",
            Self::ChildExited => "child_exited",
            Self::ChildStatusUnavailable => "child_status_unavailable",
            Self::Cancelled => "cancelled",
        }
    }

    pub(super) fn into_result(self) -> Result<(), CodexSharedError> {
        match self {
            Self::Ready => Ok(()),
            Self::TimedOut => Err(CodexSharedError::unsupported(
                "Codex local socket startup timed out",
            )),
            Self::ChildExited => Err(CodexSharedError::unsupported(
                "captured Codex daemon is no longer alive",
            )),
            Self::ChildStatusUnavailable => Err(CodexSharedError::unsupported(
                "captured Codex daemon liveness could not be verified",
            )),
            Self::Cancelled => Err(CodexSharedError::unsupported(
                "Codex owner startup cancelled",
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SocketPresence {
    Present,
    Missing,
    Inaccessible,
}

impl SocketPresence {
    fn as_str(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Missing => "missing",
            Self::Inaccessible => "inaccessible",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChildLiveness {
    Alive,
    Exited,
    Unavailable,
}

impl ChildLiveness {
    fn failure(self) -> Option<SocketWaitOutcome> {
        match self {
            Self::Alive => None,
            Self::Exited => Some(SocketWaitOutcome::ChildExited),
            Self::Unavailable => Some(SocketWaitOutcome::ChildStatusUnavailable),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Alive => "alive",
            Self::Exited => "exited",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SocketWaitDiagnostic {
    pub(super) elapsed: std::time::Duration,
    pub(super) outcome: SocketWaitOutcome,
    pub(super) socket_presence: SocketPresence,
    pub(super) child_liveness: ChildLiveness,
}

impl SocketWaitDiagnostic {
    pub(super) fn as_log_value(self) -> Value {
        json!({
            "elapsed_ms": self.elapsed.as_millis(),
            "outcome": self.outcome.as_str(),
            "socket_presence": self.socket_presence.as_str(),
            "child_liveness": self.child_liveness.as_str(),
        })
    }
}

/// Time one fallible phase into `slot` without disturbing its result.
fn phase<T>(slot: &mut std::time::Duration, work: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let outcome = work();
    *slot = started.elapsed();
    outcome
}

/// Emits the phase line when it goes out of scope.
///
/// Startup has many early returns that give up before the provider is ever
/// launched, and those are exactly the ones worth measuring. Reporting on drop
/// makes every exit emit, rather than only the paths that reach the end.
struct OwnerStartReport {
    agent_id: String,
    started_at: std::time::Instant,
    timings: OwnerStartTimings,
}

impl OwnerStartReport {
    fn new(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            started_at: std::time::Instant::now(),
            timings: OwnerStartTimings::default(),
        }
    }
}

impl std::ops::Deref for OwnerStartReport {
    type Target = OwnerStartTimings;
    fn deref(&self) -> &Self::Target {
        &self.timings
    }
}

impl std::ops::DerefMut for OwnerStartReport {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.timings
    }
}

impl Drop for OwnerStartReport {
    fn drop(&mut self) {
        self.timings.total = self.started_at.elapsed();
        self.timings.log(&self.agent_id);
    }
}

impl OwnerStartTimings {
    pub(super) fn record_socket_wait(&mut self, diagnostic: SocketWaitDiagnostic) {
        self.socket_wait = diagnostic.elapsed;
        self.socket_wait_diagnostic = Some(diagnostic);
    }

    pub(super) fn record_stderr_diagnostic(&mut self, diagnostic: SafeStderrDiagnostic) {
        self.stderr_diagnostic = diagnostic.as_log_value();
    }

    fn record_socket_wait_resources(
        &mut self,
        resources: Option<startup_resources::StartupResourceDelta>,
    ) {
        self.socket_wait_resources = json!(resources);
    }

    pub(super) fn socket_wait_diagnostic_value(&self) -> Value {
        self.socket_wait_diagnostic
            .map(SocketWaitDiagnostic::as_log_value)
            .unwrap_or(Value::Null)
    }

    fn log(&self, agent_id: &str) {
        let socket_wait_diagnostic = self.socket_wait_diagnostic_value();
        crate::utils::logging::log_debug(&format!(
            "[Wardian] Codex owner start agent={agent_id} total_ms={} quiescent_ms={} home_preparation_ms={} \
habitat_ms={} codex_home_ms={} compact_home_ms={} codex_projection_ms={} messaging_ms={} \
            socket_recovery_ms={} launch_config_ms={} child_spawn_ms={} \
            stderr_diagnostic={} socket_wait_ms={} \
            socket_wait_diagnostic={} socket_wait_resources={} proxy_connect_ms={} initialize_ms={} launch_model_ms={} reviewer_checkpoint_ms={} socket_wait_job={} socket_wait_backfill_advances={} socket_wait_backfill={} socket_wait_policy={}",
            self.total.as_millis(),
            self.quiescent.as_millis(),
            self.home_preparation.as_millis(),
            self.habitat_workspace.as_millis(),
            self.codex_home.as_millis(),
            self.compact_home.as_millis(),
            self.codex_projection.as_millis(),
            self.managed_messaging.as_millis(),
            self.socket_recovery.as_millis(),
            self.launch_config.as_millis(),
            self.child_spawn.as_millis(),
            self.stderr_diagnostic,
            self.socket_wait.as_millis(),
            socket_wait_diagnostic,
            self.socket_wait_resources,
            self.proxy_connect.as_millis(),
            self.initialize.as_millis(),
            self.launch_model.as_millis(),
            self.reviewer_checkpoint.as_millis(),
            self.socket_wait_job,
            self.socket_wait_backfill["advances"].as_u64().unwrap_or_default(),
            self.socket_wait_backfill,
            self.socket_wait_policy,
        ));
    }
}

/// Called only by a new owner under the broker's exclusive owner gate, after
/// all previous readers have joined. Generic habitat refresh never calls this.
fn prepare_owner_habitat(
    workspace: &std::path::Path,
    class_name: &str,
    agent_id: &str,
    timings: &mut OwnerStartTimings,
    codex_launch_context: Option<&crate::utils::codex_home::CodexLaunchContext>,
    cancelled: &AtomicBool,
) -> Result<(PathBuf, PathBuf), CodexSharedError> {
    let wardian_home = crate::utils::get_wardian_home()
        .ok_or_else(|| CodexSharedError::unsupported("Wardian home unavailable"))?;
    let started = std::time::Instant::now();
    let _preparation = crate::utils::codex_home::acquire_preparation(&wardian_home, agent_id)
        .map_err(CodexSharedError::unsupported)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(CodexSharedError::unsupported(
            "Codex owner startup cancelled before writing its habitat",
        ));
    }
    timings.codex_home = started.elapsed();
    let habitat = phase(&mut timings.habitat_workspace, || {
        crate::utils::fs::prepare_habitat_workspace(workspace, class_name, agent_id)
    })
    .map_err(CodexSharedError::unsupported)?;
    let started = std::time::Instant::now();
    let home = crate::utils::codex_home::owner_preparation_home(&wardian_home, agent_id)
        .map_err(CodexSharedError::unsupported)?;
    // Recover against the authoritative physical path before relocating it or
    // projecting config. Generic refresh cannot enter this migration boundary.
    super::launch_config::recover_launch_config(&home)?;
    timings.codex_home += started.elapsed();
    let compact_home = phase(&mut timings.compact_home, || {
        crate::utils::codex_home::prepare_compact_home(&wardian_home, agent_id)
    })
    .map_err(CodexSharedError::unsupported)?;
    let codex_home = attachment::canonical_home(&compact_home)?;
    phase(
        &mut timings.codex_projection,
        || match codex_launch_context {
            Some(context) => crate::utils::fs::ensure_codex_home_projection_with_context(
                &habitat, workspace, agent_id, context,
            ),
            None => crate::utils::fs::ensure_codex_home_projection(&habitat, workspace, agent_id),
        },
    )
    .map_err(CodexSharedError::unsupported)?;
    if let crate::utils::codex_messaging::Registration::Unavailable(reason) =
        phase(&mut timings.managed_messaging, || {
            crate::utils::codex_messaging::ensure_managed_messaging(&wardian_home, agent_id)
        })
        .map_err(CodexSharedError::unsupported)?
    {
        return Err(CodexSharedError::unsupported(format!(
            "managed messaging unavailable: {reason}"
        )));
    }
    Ok((habitat, codex_home))
}

struct OwnerHabitat<'a> {
    workspace: &'a std::path::Path,
    class_name: &'a str,
    agent_id: &'a str,
}

#[cfg_attr(test, derive(Debug))]
struct PreparedOwnerHabitat {
    habitat: PathBuf,
    codex_home: PathBuf,
    #[cfg(windows)]
    backfill_home: Option<startup_backfill::BackfillHome>,
}

/// Wait only for this process's observer, within the original startup budget.
/// A foreign preparation owner still fails at the unchanged nonblocking OS gate.
async fn prepare_owner_habitat_after_observation(
    habitat: OwnerHabitat<'_>,
    turn: Arc<tokio::sync::Mutex<()>>,
    timings: &mut OwnerStartTimings,
    deadline: tokio::time::Instant,
    cancelled: impl Future<Output = ()>,
    codex_launch_context: Option<Arc<crate::utils::codex_home::CodexLaunchContext>>,
) -> Result<PreparedOwnerHabitat, CodexSharedError> {
    let workspace = habitat.workspace.to_owned();
    let class_name = habitat.class_name.to_owned();
    let agent_id = habitat.agent_id.to_owned();
    #[cfg(test)]
    let test_inputs = preparation_tests::WorkerFixtureInputs::capture();
    #[cfg(windows)]
    let backfill_turn = turn.clone();
    let (result, prepared) = run_owner_preparation(
        &OWNER_PREPARATION_SLOTS,
        Some(turn),
        deadline,
        cancelled,
        move |cancelled| {
            #[cfg(test)]
            let _fixture = test_inputs.install();
            let mut timings = OwnerStartTimings::default();
            let result = prepare_owner_habitat(
                &workspace,
                &class_name,
                &agent_id,
                &mut timings,
                codex_launch_context.as_deref(),
                cancelled,
            )
            .map(|(habitat, codex_home)| PreparedOwnerHabitat {
                habitat,
                #[cfg(windows)]
                backfill_home: crate::utils::get_wardian_home().and_then(|home| {
                    startup_backfill::cold_home_with_turn(
                        &home,
                        &agent_id,
                        &codex_home,
                        backfill_turn,
                    )
                }),
                codex_home,
            });
            (result, timings)
        },
    )
    .await?;
    timings.habitat_workspace = prepared.habitat_workspace;
    timings.codex_home = prepared.codex_home;
    timings.compact_home = prepared.compact_home;
    timings.codex_projection = prepared.codex_projection;
    timings.managed_messaging = prepared.managed_messaging;
    result
}

async fn run_owner_preparation<T: Send + 'static>(
    slots: &'static tokio::sync::Semaphore,
    turn: Option<Arc<tokio::sync::Mutex<()>>>,
    deadline: tokio::time::Instant,
    cancelled: impl Future<Output = ()>,
    work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
) -> Result<T, CodexSharedError> {
    tokio::pin!(cancelled);
    let admission = async {
        let turn = match turn {
            Some(turn) => Some(turn.lock_owned().await),
            None => None,
        };
        let slot = slots.acquire().await.map_err(|_| {
            CodexSharedError::unsupported("Codex owner home preparation is unavailable")
        })?;
        Ok::<_, CodexSharedError>((turn, slot))
    };
    let (turn, slot) = tokio::select! {
        biased;
        _ = &mut cancelled => return Err(CodexSharedError::unsupported("Codex owner startup cancelled before home preparation")),
        _ = tokio::time::sleep_until(deadline) => return Err(CodexSharedError::unsupported("Codex owner startup timed out before home preparation")),
        admitted = admission => admitted?,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let job_stop = stop.clone();
    let mut job = tokio::task::spawn_blocking(move || {
        let (_turn, _slot) = (turn, slot);
        work(&job_stop)
    });
    let _cancel_job = CancelPreparationJob {
        stop,
        abort: job.abort_handle(),
    };
    let failure = tokio::select! {
        biased;
        _ = &mut cancelled => "Codex owner startup cancelled during home preparation",
        _ = tokio::time::sleep_until(deadline) => "Codex owner startup timed out during home preparation",
        result = &mut job => return result.map_err(|_| {
            CodexSharedError::unsupported("Codex owner home preparation did not complete")
        }),
    };
    Err(CodexSharedError::unsupported(failure))
}

struct CancelPreparationJob {
    stop: Arc<AtomicBool>,
    abort: tokio::task::AbortHandle,
}

impl Drop for CancelPreparationJob {
    fn drop(&mut self) {
        // A queued job can be aborted. A running worker must check this flag
        // after taking the OS lock, before its first profile write.
        self.stop.store(true, Ordering::Release);
        self.abort.abort();
    }
}

/// Launch identity only. After any private saved-reviewer checkpoint is evicted,
/// the ordinary TUI cold-loads the thread before attachment is published.
#[derive(Clone)]
pub struct CodexTuiAttachment {
    pub expected_resume_id: Option<String>,
    /// Conversation exclusions captured from this generation's launch config.
    pub(crate) cleared_provider_sessions: Vec<String>,
    /// Effective launch preference; never written into AgentConfig.model.
    pub model_override: Option<String>,
    /// Captured from this owner's policy before launch; never reread settings.
    pub(crate) permission_args: Vec<String>,
    pub codex_home: PathBuf,
    pub generation: u64,
}

/// The existing native broker registry is the sole owner of this resource.
pub struct CodexSharedOwner {
    pub client: Arc<CodexSharedClient>,
    pub observed_version: String,
    pub attachment: CodexTuiAttachment,
    child: Mutex<Option<Child>>,
    stderr_capture: Mutex<Option<CodexStderrCapture>>,
    #[cfg(unix)]
    process_group_id: u32,
    interactive: bool,
    initial_context: String,
    policy: policy::ExpectedPolicy,
    socket: attachment::OwnedSocket,
    launch_config: Mutex<Option<super::launch_config::LaunchConfigGuard>>,
    settings_operation: Mutex<()>,
    _memory: Option<wardian_core::memory::MemoryCapabilityLease>,
    verified_thread: StdMutex<Option<String>>,
    startup: std::sync::OnceLock<Arc<StartupAttempt>>,
    registered_ownership:
        Mutex<Option<Arc<crate::delivery::registered_process::RegisteredProcessOwnership>>>,
    #[cfg(windows)]
    job: Mutex<Option<crate::utils::process::RuntimeProcessJob>>,
}

impl CodexSharedOwner {
    #[cfg(all(test, windows))]
    pub(crate) fn is_registered_dispatch(&self) -> bool {
        self.client.registered_writer.get().is_some()
    }

    /// Positive evidence that this exact private owner has a saved thread and
    /// can be joined using the existing stop proof on this platform.
    pub(crate) async fn has_restorable_dormancy_thread(&self, session_id: &str) -> bool {
        #[cfg(windows)]
        {
            let contained = self.job.try_lock().is_ok_and(|job| {
                job.as_ref()
                    .is_some_and(crate::utils::process::RuntimeProcessJob::contained_from_launch)
            });
            if !contained
                || self
                    .verified_thread
                    .lock()
                    .ok()
                    .as_deref()
                    .and_then(Option::as_deref)
                    != Some(session_id)
            {
                return false;
            }
            let codex_home = self.attachment.codex_home.clone();
            let session_id = session_id.to_string();
            tokio::task::spawn_blocking(move || {
                crate::manager::codex::codex_session_file_path_in(&codex_home, &session_id)
                    .is_some()
            })
            .await
            .unwrap_or(false)
        }
        #[cfg(not(windows))]
        {
            let _ = session_id;
            false
        }
    }
}

impl std::fmt::Debug for CodexSharedOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexSharedOwner")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

pub(crate) fn spawn_codex_owner_at_lease_boundary<T>(
    spec: &NativeSessionSpec,
    heartbeat: Option<&crate::commands::agent::LifecycleLeaseHeartbeat>,
    spawn: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if let Some(heartbeat) = heartbeat {
        let native_id = spec
            .config
            .resume_session
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or("Codex recovery has no retargeted native identity")?;
        return heartbeat.with_exact_codex_recovery_effect(
            "start Codex recovery owner",
            &spec.target_agent_id,
            native_id,
            spawn,
        )?;
    }
    spawn()
}

impl CodexSharedOwner {
    /// Caller holds the agent lifecycle/ownership gate. No process is started by push.
    pub(crate) async fn start(
        spec: &NativeSessionSpec,
        codex_launch_context: Option<Arc<crate::utils::codex_home::CodexLaunchContext>>,
        recovery_heartbeat: Option<&crate::commands::agent::LifecycleLeaseHeartbeat>,
        wait: StartupWait,
        cancelled: impl std::future::Future<Output = ()>,
        registered: Option<crate::delivery::registered_process::RegisteredProcessStart>,
    ) -> Result<Arc<Self>, CodexSharedError> {
        let interruption = std::sync::OnceLock::new();
        let cancelled = async {
            if let Some(deadline) = wait.queued_deadline() {
                let code = tokio::select! {
                    biased;
                    _ = cancelled => "cancelled_before_submit",
                    _ = tokio::time::sleep_until(deadline) => "deadline_expired",
                };
                let _ = interruption.set(code);
            } else {
                cancelled.await;
            }
        };
        Self::start_inner(
            spec,
            codex_launch_context,
            recovery_heartbeat,
            wait,
            cancelled,
            registered,
        )
        .await
        .map_err(|error| match interruption.get() {
            Some(&code) if !error.provider_boundary_crossed => {
                CodexSharedError::startup_interrupted(code)
            }
            _ => error,
        })
    }

    async fn start_inner(
        spec: &NativeSessionSpec,
        codex_launch_context: Option<Arc<crate::utils::codex_home::CodexLaunchContext>>,
        recovery_heartbeat: Option<&crate::commands::agent::LifecycleLeaseHeartbeat>,
        wait: StartupWait,
        cancelled: impl Future<Output = ()>,
        registered: Option<crate::delivery::registered_process::RegisteredProcessStart>,
    ) -> Result<Arc<Self>, CodexSharedError> {
        if spec.provider != "codex" || spec.target_agent_id != spec.config.session_id {
            return Err(CodexSharedError::unsupported(
                "invalid Codex owner identity",
            ));
        }
        crate::manager::validate_session_values_for_launch(
            &spec.target_agent_id,
            spec.config.resume_session.as_deref(),
        )
        .map_err(CodexSharedError::unsupported)?;
        // Capture once for this generation, before any home/overlay/process
        // side effects. Both clients must use these same effective choices.
        let mut args = (match codex_launch_context.as_deref() {
            Some(context) => crate::providers::CodexProvider::new()
                .shared_server_args_with_effective_policy(&spec.config, context.effective_policy()),
            None => crate::providers::CodexProvider::new().shared_server_args(&spec.config),
        })
        .map_err(CodexSharedError::unsupported)?;
        if spec.config.is_off {
            args = policy::unattended_server_args(args);
        }
        let needs_reviewer_checkpoint = !spec.config.is_off && spec.config.resume_session.is_some();
        if needs_reviewer_checkpoint {
            // Observe eviction before the ordinary TUI's cold load. Set the
            // resource-lifetime option before this fresh daemon; the owned
            // launch overlay restores it after attachment or cleanup.
            args.extend(["-c".into(), "thread_unload_delay_secs=0".into()]);
        }
        let mut policy = policy::ExpectedPolicy::from_server_args(&args)?;
        let permission_args = policy.tui_permission_args()?;
        // Reports on drop, so every exit from this function is measured.
        let mut timings = OwnerStartReport::new(&spec.target_agent_id);
        tokio::pin!(cancelled);
        let preparation_deadline =
            tokio::time::Instant::from_std(timings.started_at) + STARTUP_TIMEOUT;
        let agent_id = spec.target_agent_id.clone();
        let (wardian_home, turn, check) = run_owner_preparation(
            &OWNER_PREPARATION_SLOTS,
            None,
            preparation_deadline,
            &mut cancelled,
            move |_| {
                let home = crate::utils::get_wardian_home()
                    .ok_or_else(|| CodexSharedError::unsupported("Wardian home unavailable"))?;
                let turn = crate::utils::codex_home::preparation_turn(&home, &agent_id)
                    .map_err(CodexSharedError::unsupported)?;
                let check = crate::manager::codex_stop::quiescence_check(&home, &agent_id)
                    .map_err(CodexSharedError::unsupported)?;
                Ok::<_, CodexSharedError>((home, turn, check))
            },
        )
        .await??;
        let quiescent_at = std::time::Instant::now();
        let quiescent = tokio::select! {
            biased;
            _ = &mut cancelled => Err(CodexSharedError::unsupported("Codex owner startup cancelled before home preparation")),
            _ = tokio::time::sleep_until(preparation_deadline) => Err(CodexSharedError::unsupported("Codex owner startup timed out waiting for the previous runtime")),
            result = check.wait() => {
                result.map_err(CodexSharedError::unsupported)
            }
        };
        timings.quiescent = quiescent_at.elapsed();
        quiescent?;
        let home_preparation_at = std::time::Instant::now();
        let prepared = prepare_owner_habitat_after_observation(
            OwnerHabitat {
                workspace: &spec.workspace,
                class_name: &spec.config.agent_class,
                agent_id: &spec.target_agent_id,
            },
            turn,
            &mut timings,
            preparation_deadline,
            &mut cancelled,
            codex_launch_context.clone(),
        )
        .await;
        timings.home_preparation = home_preparation_at.elapsed();
        let PreparedOwnerHabitat {
            habitat,
            codex_home,
            #[cfg(windows)]
            backfill_home,
        } = prepared?;
        let socket = attachment::default_socket(&codex_home)?;
        phase(&mut timings.socket_recovery, || {
            attachment::recover_stale_socket(&socket)
        })?;
        let provider = ProviderFactory::resolve("codex").map_err(CodexSharedError::unsupported)?;
        let (program, prefix_args) = provider.get_executable();
        append_runtime_context(&mut args, spec, &habitat, &codex_home)?;
        let configured_effort = spec.config.codex_config().reasoning_effort;
        let mut model_override = None;
        let generated_args = args.clone();
        drop(args.splice(0..0, prefix_args.clone()));
        args.extend(["--listen".into(), "unix://".into()]);
        let mut command = Command::new(&program);
        command
            .args(args)
            .current_dir(&spec.workspace)
            .env("CODEX_HOME", &codex_home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            command.creation_flags(0x08000000);
        }
        #[cfg(unix)]
        {
            command.process_group(0);
        }
        crate::manager::apply_managed_cli_path_to_process(&mut command);
        crate::manager::apply_process_provider_runtime_env("codex", &mut command)
            .map_err(CodexSharedError::unsupported)?;
        let memory = crate::manager::headless::apply_headless_identity_env(
            &mut command,
            &spec.target_agent_id,
            Some(&spec.target_agent_id),
            crate::utils::memory_feature_enabled(),
        );
        for (key, value) in crate::manager::worktree_build_env(&spec.config)
            .map_err(CodexSharedError::unsupported)?
        {
            command.env(key, value);
        }
        let mut private_paths = vec![
            wardian_home.clone(),
            spec.workspace.clone(),
            habitat.clone(),
            codex_home.clone(),
        ];
        if let Some(home) = dirs::home_dir() {
            private_paths.push(home);
        }
        let stderr_redaction =
            StderrRedactionContext::from_command(private_paths, command.as_std());
        // On Windows the effective backend comes from the initialized server's
        // cwd-aware config read, so its TUI overlay is prepared in that same
        // pre-thread initialization window. Other platforms retain early setup.
        let mut launch_config = if spec.config.is_off || cfg!(windows) {
            None
        } else {
            Some(phase(&mut timings.launch_config, || {
                super::launch_config::prepare_tui_launch_config(&codex_home, &generated_args)
            })?)
        };
        if let Some(context) = codex_launch_context.as_deref() {
            context
                .revalidate()
                .map_err(CodexSharedError::unsupported)?;
        }
        let registered_admission = async {
            match &registered {
                Some(registered) => {
                    let guard = registered
                        .lock_for_spawn(false)
                        .await
                        .map_err(|error| CodexSharedError::registered_start_error(&error))?;
                    let permit = registered
                        .acquire_client_authority()
                        .await
                        .map_err(CodexSharedError::unsupported)?;
                    Ok((Some(guard), permit))
                }
                None => Ok((None, None)),
            }
        };
        let registered_admission = tokio::select! {
            biased;
            _ = &mut cancelled => Err(CodexSharedError::unsupported("Codex owner startup cancelled before spawn")),
            _ = tokio::time::sleep_until(preparation_deadline) => Err(CodexSharedError::unsupported("Codex owner startup timed out before spawn")),
            result = registered_admission => result,
        };
        let (registered_gate, client_permit) = match registered_admission {
            Ok(admission) => admission,
            Err(error) => {
                restore_launch_overlay(&mut launch_config)?;
                return Err(error);
            }
        };
        if let Some(gate) = &registered_gate {
            if let Err(error) = gate.begin_effect() {
                restore_launch_overlay(&mut launch_config)?;
                return Err(CodexSharedError::registered_start_error(&error));
            }
        }
        let child_spawn_at = std::time::Instant::now();
        let mut started = false;
        #[cfg(windows)]
        let mut setup_reaper = None;
        let spawned = spawn_codex_owner_at_lease_boundary(spec, recovery_heartbeat, || {
            let check = || -> Result<(), String> {
                if cancelled.as_mut().now_or_never().is_some() {
                    return Err("startup cancelled before provider execution".into());
                }
                if tokio::time::Instant::now() >= preparation_deadline {
                    return Err("startup timed out before provider execution".into());
                }
                Ok(())
            };
            #[cfg(windows)]
            {
                crate::utils::process::OwnedBootstrapChild::spawn_contained_runtime_with_reaper(
                    &mut command,
                    check,
                    || started = true,
                    &mut setup_reaper,
                )
            }
            #[cfg(not(windows))]
            {
                let mut check = check;
                check()?;
                command
                    .spawn()
                    .inspect(|_| started = true)
                    .map_err(|error| error.to_string())
            }
        });
        // After attempted creation, the detached startup worker owns the child
        // or its setup reaper. Stop and ownership changes can now acquire the
        // lifecycle gate while exact closure remains fenced by the attempt.
        drop(client_permit);
        drop(registered_gate);
        let spawned = match spawned {
            Ok(child) => child,
            Err(error) => {
                #[cfg(windows)]
                if let Some(reaper) = setup_reaper {
                    if reaper.await.is_err() {
                        crate::manager::log_debug(
                            "[WARDIAN] Codex suspended-child retirement was not confirmed",
                        );
                        std::future::pending::<()>().await;
                    }
                }
                restore_launch_overlay(&mut launch_config)?;
                if let Some(registered) = &registered {
                    use wardian_core::db::registered_dispatch::DispatchClosure;
                    // A started Windows child is returned here only after its
                    // suspended launch failed. The exact reaper joined above.
                    let closure = if started {
                        DispatchClosure::ProcessClosed
                    } else {
                        DispatchClosure::NoChild
                    };
                    registered
                        .ownership
                        .record_closure_and_retry(closure)
                        .map_err(|error| CodexSharedError::uncertain(error.to_string()))?;
                }
                return Err(CodexSharedError::unsupported(format!(
                    "Codex owner did not start: {error}"
                )));
            }
        };
        #[cfg(windows)]
        let (mut child, job) = spawned;
        #[cfg(not(windows))]
        let mut child = spawned;
        #[cfg(unix)]
        let child_pid = child
            .id()
            .expect("newly spawned Codex owner must have a process identifier");
        let stderr = child
            .stderr
            .take()
            .expect("Codex owner stderr was configured as piped");
        let mut stderr_capture = CodexStderrCapture::start(stderr, stderr_redaction);
        timings.child_spawn = child_spawn_at.elapsed();
        let mut connected = None;
        let mut owned_socket = None;
        let mut verified_thread = None;
        let timings = &mut timings;
        let start = async {
            // A private socket must appear while our daemon is alive. No controller
            // RPC is retried, and a proxy handshake failure is final.
            // A queued operation owns its original deadline, and a first
            // registration has none. Checkpoint reads can describe those
            // waits, but cannot shorten or extend them.
            let socket_deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
            timings.socket_wait_policy = wait.label();
            let resources = startup_resources::StartupResourceObserver::start(&child);
            #[cfg(windows)]
            let (socket_wait, backfill) = startup_backfill::BackfillProbe::new(backfill_home)
                .wait_for_socket(
                    &socket,
                    socket_deadline,
                    wait,
                    async { let _ = (&mut cancelled).await; },
                    || observe_child_liveness(&mut child),
                )
                .await;
            #[cfg(not(windows))]
            let socket_wait = observe_socket_wait(
                &socket,
                socket_deadline,
                wait,
                async { let _ = (&mut cancelled).await; },
                || observe_child_liveness(&mut child),
                |_| false,
            )
            .await;
            timings.record_socket_wait(socket_wait);
            timings.record_socket_wait_resources(resources.finish());
            #[cfg(windows)]
            {
                timings.socket_wait_job = json!(job.startup_accounting());
                timings.socket_wait_backfill = backfill;
            }
            if wait.queued_deadline().is_some() && socket_wait.outcome == SocketWaitOutcome::TimedOut {
                return Err(CodexSharedError::startup_interrupted("deadline_expired"));
            }
            socket_wait.outcome.into_result()?;
            let mut proxy_command = Command::new(&program);
            proxy_command.args(&prefix_args).current_dir(&spec.workspace).env("CODEX_HOME", &codex_home);
            // Reuse the owner's complete prepared environment, including the
            // identity capability retained by its memory lease.
            for (key, value) in command.as_std().get_envs() {
                if let Some(value) = value {
                    proxy_command.env(key, value);
                } else {
                    proxy_command.env_remove(key);
                }
            }
            let proxy_connect_at = std::time::Instant::now();
            let client = CodexSharedClient::connect_proxy(
                spec.target_agent_id.clone(), spec.generation, proxy_command, &socket,
                recovery_heartbeat.is_some(), &mut cancelled,
            ).await?;
            timings.proxy_connect = proxy_connect_at.elapsed();
            connected = Some(client.clone());
            if let Some(registered) = &registered {
                client.bind_registered_writer(&registered.ownership)?;
            }
            let initialization_deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
            let initialize = async {
                let initialize_at = std::time::Instant::now();
                let observed_version = if spec.config.is_off {
                    client.initialize_queued(&codex_home).await?
                } else {
                    client.initialize(&codex_home).await?
                };
                timings.initialize = initialize_at.elapsed();
                attachment::require_local_version(&observed_version)?;
                attachment::child_alive(&mut child)?;
                owned_socket = Some(attachment::OwnedSocket::capture(&socket)?);
                // No unrelated live thread may share this private startup owner.
                attachment::require_empty(&client).await?;
                let effective_config = if cfg!(windows) {
                    Some(
                        super::launch_model::read_effective_config(
                            &client,
                            &spec.workspace,
                            initialization_deadline,
                        )
                        .await?,
                    )
                } else {
                    None
                };
                if let Some(config_read) = effective_config.as_ref() {
                    policy.resolve_windows_sandbox(config_read, cfg!(windows))?;
                    if !spec.config.is_off {
                        let mut overlay_args = generated_args.clone();
                        policy.append_windows_sandbox_arg(&mut overlay_args);
                        launch_config = Some(phase(&mut timings.launch_config, || {
                            super::launch_config::prepare_tui_launch_config(
                                &codex_home,
                                &overlay_args,
                            )
                        })?);
                    }
                }
                let launch_model_at = std::time::Instant::now();
                model_override = super::launch_model::resolve_launch_model(
                    &client, spec.config.model.as_deref(), configured_effort.as_deref(),
                    spec.config.resume_session.as_deref(), &spec.workspace,
                    effective_config.as_ref(),
                ).await?;
                timings.launch_model = launch_model_at.elapsed();
                policy.expect_launch_model(model_override.as_deref())?;
                // Read-only preference lookup must not load a thread.
                attachment::require_empty(&client).await?;
                if needs_reviewer_checkpoint {
                    let checkpoint_at = std::time::Instant::now();
                    let result = initial_checkpoint::prepare_saved_resume(
                        &client, &policy,
                        spec.config.resume_session.as_deref().expect("saved resume"),
                        &mut || attachment::child_alive(&mut child),
                        initialization_deadline,
                        &observed_version,
                        recovery_heartbeat.map(RecoveryRequestLease::Preparing),
                    ).await;
                    timings.reviewer_checkpoint = checkpoint_at.elapsed();
                    result?;
                }
                if spec.config.is_off {
                    let response = policy.load_background_thread(
                        &client, spec.config.resume_session.as_deref(), &spec.workspace,
                    ).await?;
                    policy.validate(&response)?;
                    let thread_id = client.bind(&response)?;
                    attachment::require_observed_thread(&client, &thread_id).await?;
                    if spec.config.resume_session.as_deref().is_some_and(|id| id != thread_id) {
                        return Err(CodexSharedError::unsupported("background resume returned a different thread"));
                    }
                    client.install_initial_context(&initialization_context(
                        &spec.target_agent_id, &spec.config.session_name,
                    )).await?;
                    verified_thread = Some(thread_id);
                }
                attachment::child_alive(&mut child)?;
                Ok::<_, CodexSharedError>((client.clone(), observed_version))
            };
            tokio::select! {
                biased;
                _ = &mut cancelled => Err(CodexSharedError::unsupported("Codex initialization cancelled; no task submitted")),
                result = tokio::time::timeout_at(initialization_deadline, initialize) => {
                    result.map_err(|_| CodexSharedError::unsupported("Codex post-bind initialization timed out"))?
                },
            }
        }.await;
        if start.is_ok() {
            timings.record_stderr_diagnostic(stderr_capture.seal_startup().await);
        }
        match start {
            Ok((client, observed_version)) => Ok(Arc::new(Self {
                client,
                observed_version,
                attachment: CodexTuiAttachment {
                    model_override,
                    permission_args,
                    expected_resume_id: spec
                        .config
                        .resume_session
                        .clone()
                        .filter(|id| !id.is_empty()),
                    cleared_provider_sessions: spec.config.codex_config().cleared_provider_sessions,
                    codex_home,
                    generation: spec.generation,
                },
                child: Mutex::new(Some(child)),
                stderr_capture: Mutex::new(Some(stderr_capture)),
                #[cfg(unix)]
                process_group_id: child_pid,
                interactive: !spec.config.is_off,
                initial_context: initialization_context(
                    &spec.target_agent_id,
                    &spec.config.session_name,
                ),
                policy,
                socket: owned_socket.expect("initialized owner captured its socket"),
                launch_config: Mutex::new(launch_config),
                settings_operation: Mutex::new(()),
                _memory: memory,
                verified_thread: StdMutex::new(verified_thread),
                startup: std::sync::OnceLock::new(),
                registered_ownership: Mutex::new(registered.map(|registered| registered.ownership)),
                #[cfg(windows)]
                job: Mutex::new(Some(job)),
            })),
            Err(error) => {
                if let Some(client) = connected {
                    client.close().await;
                }
                #[cfg(windows)]
                join_starting_job(&job, &mut child).await;
                #[cfg(unix)]
                if registered.is_some() || wait == StartupWait::FirstRegistration {
                    while let Err(error) = crate::utils::process::join_owned_process_group(
                        &mut child,
                        child_pid,
                        tokio::time::Instant::now() + Duration::from_secs(1),
                    )
                    .await
                    {
                        crate::manager::log_debug(&format!(
                            "[WARDIAN] Codex startup process group retirement pending: {error}"
                        ));
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                } else {
                    unsafe {
                        libc::kill(-(child_pid as i32), libc::SIGKILL);
                    }
                    terminate_starting_child(&mut child).await;
                }
                #[cfg(not(any(windows, unix)))]
                terminate_starting_child(&mut child).await;
                if let Some(registered) = registered {
                    registered
                        .ownership
                        .record_closure_and_retry(
                            wardian_core::db::registered_dispatch::DispatchClosure::ProcessClosed,
                        )
                        .map_err(|error| CodexSharedError::uncertain(error.to_string()))?;
                }
                timings.record_stderr_diagnostic(stderr_capture.finish_startup().await);
                restore_launch_overlay(&mut launch_config)?;
                if let Some(socket) = owned_socket {
                    socket.remove_after_exit()?;
                }
                Err(error)
            }
        }
    }

    /// Serialize Wardian settings writes on the shared owner. The caller owns
    /// the per-agent lifecycle and delivery fences; this mutex prevents two
    /// settings operations from consuming the same notification evidence.
    pub async fn update_thread_settings(
        &self,
        binding: &CodexSettingsBinding,
        model: &str,
        effort: &str,
    ) -> Result<CodexSettingsUpdate, CodexSharedError> {
        let _operation = self.settings_operation.lock().await;
        self.client
            .update_thread_settings(binding, model, effort)
            .await
    }

    /// Exclusive-startup evidence only, never continuous subscriber attestation.
    /// Caller holds the owner gate and verifies the captured PTY is still alive.
    pub(crate) async fn finalize_interactive<F, Fut>(
        &self,
        mut tui_alive: F,
        publication: Option<&crate::manager::RegistrationPublicationState>,
    ) -> Result<Value, CodexSharedError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<(), CodexSharedError>>,
    {
        if !self.interactive || self.client.receipt("already_bound").is_ok() {
            return Err(CodexSharedError::unsupported(
                "interactive attachment requires an unbound fresh owner",
            ));
        }
        let mut child = self.child.lock().await;
        let child = child
            .as_mut()
            .ok_or_else(|| CodexSharedError::unsupported("Codex owner already stopped"))?;
        let result = tokio::time::timeout(STARTUP_TIMEOUT, async {
            let id = attachment::wait_for_tui_thread(
                &self.client,
                self.attachment.expected_resume_id.as_deref(),
                child,
                &mut tui_alive,
            )
            .await?;
            if crate::manager::codex::codex_provider_session_is_excluded(
                &id,
                &self.attachment.cleared_provider_sessions,
            ) {
                return Err(CodexSharedError::unsupported(
                    "Codex TUI loaded a cleared thread; retry session clear before sending input",
                ));
            }
            attachment::child_alive(child)?;
            tui_alive().await?;
            let lease = publication
                .filter(|state| state.is_recovery())
                .map(RecoveryRequestLease::Attaching);
            attachment::inject_initial_context(&self.client, &id, &self.initial_context, lease)
                .await?;
            attachment::child_alive(child)?;
            tui_alive().await?;
            let response = self
                .client
                .attachment_request(
                    "thread/resume",
                    json!({"threadId":id,"excludeTurns":true}),
                    &id,
                    lease,
                    None,
                )
                .await?;
            if response["thread"]["id"].as_str() != Some(id.as_str()) {
                return Err(CodexSharedError::unsupported(
                    "attachment resume changed thread identity",
                ));
            }
            self.policy.validate(&response)?;
            attachment::require_observed_thread(&self.client, &id).await?;
            if response["thread"]["canAcceptDirectInput"] != true {
                return Err(CodexSharedError::unsupported(
                    "TUI thread lacks direct-input capability",
                ));
            }
            attachment::child_alive(child)?;
            tui_alive().await?;
            // Both clients have loaded the selected policy. Restore file leaves
            // before the broker may publish any capable native binding.
            let mut overlay = self.launch_config.lock().await;
            restore_launch_overlay(&mut overlay)?;
            attachment::child_alive(child)?;
            tui_alive().await?;
            *self
                .verified_thread
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(id);
            Ok(response)
        })
        .await
        .map_err(|_| {
            CodexSharedError::unsupported("ordinary Codex TUI did not attach before deadline")
        })?;
        result
    }

    /// Report this owner's exact exit to its cancellable launch attempt.
    pub(crate) fn retain_startup(&self, startup: Arc<StartupAttempt>) {
        let _ = self.startup.set(startup);
    }

    /// Return only after process termination; registry removal must follow this result.
    pub async fn shutdown(&self) -> Result<(), CodexSharedError> {
        self.client.close().await;
        let mut owned = self.child.lock().await;
        let mut registered = self.registered_ownership.lock().await;
        // Decide once whether this stop proves the whole tree exited. A later
        // cancellation cannot turn a best-effort group kill into evidence.
        let startup = self.startup.get();
        let joins_tree = cfg!(windows)
            || registered.is_some()
            || startup.is_some_and(|startup| startup.is_cancelled());
        if let Some(child) = owned.as_mut() {
            #[cfg(windows)]
            {
                let job = self.job.lock().await;
                job.as_ref()
                    .ok_or_else(|| CodexSharedError::uncertain("owner containment is unavailable"))?
                    .stop_and_join_tokio(child)
                    .await
                    .map_err(CodexSharedError::uncertain)?;
            }
            #[cfg(unix)]
            {
                if joins_tree {
                    crate::utils::process::join_owned_process_group(
                        child,
                        self.process_group_id,
                        tokio::time::Instant::now() + Duration::from_secs(1),
                    )
                    .await
                    .map_err(CodexSharedError::uncertain)?;
                } else {
                    unsafe {
                        libc::kill(-(self.process_group_id as i32), libc::SIGKILL);
                    }
                }
            }
            if child
                .try_wait()
                .map_err(|_| CodexSharedError::uncertain("cannot inspect owner exit"))?
                .is_none()
            {
                child
                    .kill()
                    .await
                    .map_err(|_| CodexSharedError::uncertain("owner termination failed"))?;
            }
            child
                .wait()
                .await
                .map_err(|_| CodexSharedError::uncertain("owner exit was not observed"))?;
            #[cfg(windows)]
            self.job.lock().await.take();
            owned.take();
            if let Some(startup) = startup.filter(|_| joins_tree) {
                startup.joined(StartupProcess::Owner);
            }
        }
        drop(owned);
        if let Some(ownership) = registered.as_ref() {
            ownership
                .record_closure(
                    wardian_core::db::registered_dispatch::DispatchClosure::ProcessClosed,
                )
                .map_err(|error| CodexSharedError::uncertain(error.to_string()))?;
            registered.take();
        }
        drop(registered);
        if let Some(mut stderr_capture) = self.stderr_capture.lock().await.take() {
            stderr_capture.join_after_owner_shutdown().await;
        }
        let mut overlay = self.launch_config.lock().await;
        restore_launch_overlay(&mut overlay)?;
        self.socket.remove_after_exit()?;
        Ok(())
    }
}

/// The rule that ends one owner's wait for its private socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupWait {
    /// Resume and restore: the ordinary limit plus the bounded index grace.
    Interactive,
    /// A queued send: only the deadline it was admitted with.
    Queued(tokio::time::Instant),
    /// A new agent indexes the whole shared history before Codex listens. No
    /// elapsed time or quiet period proves that this stalled, so only child
    /// exit, cancellation, shutdown or a lost lease ends the wait.
    FirstRegistration,
}

impl StartupWait {
    fn queued_deadline(self) -> Option<tokio::time::Instant> {
        match self {
            Self::Queued(deadline) => Some(deadline),
            Self::Interactive | Self::FirstRegistration => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Queued(_) => "queued",
            Self::FirstRegistration => "first_registration",
        }
    }
}

/// Keep a failed restore armed for an explicit retry or the guard's token-safe
/// Drop fallback. Call only after policy validation or joined reader cleanup.
fn restore_launch_overlay(
    overlay: &mut Option<super::launch_config::LaunchConfigGuard>,
) -> Result<(), CodexSharedError> {
    if let Some(guard) = overlay.as_mut() {
        guard.restore()?;
        overlay.take();
    }
    Ok(())
}

/// Observe only the private socket startup boundary. The diagnostic carries no
/// path or provider output; presence is not a handshake or attachment receipt.
pub(super) async fn observe_socket_wait<C, F>(
    socket: &std::path::Path,
    deadline: tokio::time::Instant,
    wait: StartupWait,
    cancelled: C,
    mut child_liveness: F,
    observe_backfill: impl FnMut(tokio::time::Instant) -> bool,
) -> SocketWaitDiagnostic
where
    C: Future<Output = ()>,
    F: FnMut() -> ChildLiveness,
{
    let started = std::time::Instant::now();
    tokio::pin!(cancelled);
    let mut outcome = tokio::select! {
        biased;
        _ = &mut cancelled => SocketWaitOutcome::Cancelled,
        outcome = wait_for_socket(|| socket_presence(socket), deadline, wait, &mut child_liveness, observe_backfill) => outcome,
    };
    // A cancellation or exit can arrive during a synchronous socket lookup.
    let child_liveness = child_liveness();
    if outcome != SocketWaitOutcome::Cancelled && cancelled.now_or_never().is_some() {
        outcome = SocketWaitOutcome::Cancelled;
    } else if outcome == SocketWaitOutcome::Ready {
        outcome = child_liveness.failure().unwrap_or(outcome);
    }
    SocketWaitDiagnostic {
        elapsed: started.elapsed(),
        outcome,
        socket_presence: if outcome == SocketWaitOutcome::Ready {
            SocketPresence::Present
        } else {
            socket_presence(socket)
        },
        child_liveness,
    }
}

/// Wait only for socket presence while the captured child remains alive.
async fn wait_for_socket(
    mut lookup: impl FnMut() -> SocketPresence,
    deadline: tokio::time::Instant,
    wait: StartupWait,
    mut child_liveness: impl FnMut() -> ChildLiveness,
    mut observe_backfill: impl FnMut(tokio::time::Instant) -> bool,
) -> SocketWaitOutcome {
    let hard_deadline = match wait {
        StartupWait::Interactive => Some(deadline + MAX_BACKFILL_EXTENSION),
        StartupWait::Queued(queued) => Some(queued),
        StartupWait::FirstRegistration => None,
    };
    let expired = |at| hard_deadline.is_some_and(|limit| at >= limit);
    loop {
        if let Some(failure) = child_liveness().failure() {
            return failure;
        }
        if expired(tokio::time::Instant::now()) {
            return SocketWaitOutcome::TimedOut;
        }
        let present = lookup() == SocketPresence::Present;
        let observed_at = tokio::time::Instant::now();
        if expired(observed_at) {
            return SocketWaitOutcome::TimedOut;
        }
        if present && (wait != StartupWait::Interactive || observed_at < deadline) {
            return SocketWaitOutcome::Ready;
        }
        let progressing = observe_backfill(observed_at);
        let now = tokio::time::Instant::now();
        if expired(now) || (wait == StartupWait::Interactive && now >= deadline && !progressing) {
            return SocketWaitOutcome::TimedOut;
        }
        if present {
            return SocketWaitOutcome::Ready;
        }
        let next_deadline = if wait == StartupWait::Interactive && now < deadline {
            Some(deadline)
        } else {
            hard_deadline
        };
        let next_check = now + Duration::from_millis(50);
        tokio::time::sleep_until(next_deadline.map_or(next_check, |at| next_check.min(at))).await;
    }
}

#[cfg(test)]
#[tokio::test]
async fn socket_lookup_cannot_admit_readiness_after_hard_deadline() {
    let hard_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    let mut looked_up = false;
    let outcome = wait_for_socket(
        || {
            looked_up = true;
            std::thread::sleep(
                hard_deadline.saturating_duration_since(tokio::time::Instant::now())
                    + Duration::from_millis(5),
            );
            SocketPresence::Present
        },
        hard_deadline - MAX_BACKFILL_EXTENSION,
        StartupWait::Interactive,
        || ChildLiveness::Alive,
        |_| true,
    )
    .await;
    assert!(looked_up);
    assert_eq!(outcome, SocketWaitOutcome::TimedOut);
}

fn socket_presence(socket: &std::path::Path) -> SocketPresence {
    match std::fs::symlink_metadata(socket) {
        Ok(_) => SocketPresence::Present,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SocketPresence::Missing,
        Err(_) => SocketPresence::Inaccessible,
    }
}

fn observe_child_liveness(child: &mut Child) -> ChildLiveness {
    match crate::utils::process::owned_child_exited(child) {
        Ok(false) => ChildLiveness::Alive,
        Ok(true) => ChildLiveness::Exited,
        Err(_) => ChildLiveness::Unavailable,
    }
}

/// Keep the original child and Job together until the kernel confirms that
/// the whole tree is empty. The broker retains the startup slot while retrying.
#[cfg(windows)]
async fn join_starting_job(job: &crate::utils::process::RuntimeProcessJob, child: &mut Child) {
    while let Err(error) = job.stop_and_join_tokio(child).await {
        crate::manager::log_debug(&format!(
            "[WARDIAN] Codex startup tree retirement pending: {error}"
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Initialization is a non-cancelled owner task holding the generation gate.
/// Never release that gate after a best-effort kill without observing exit.
#[cfg(not(windows))]
async fn terminate_starting_child(child: &mut Child) {
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = child.start_kill();
        if matches!(
            tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
            Ok(Ok(_))
        ) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn append_runtime_context(
    args: &mut Vec<String>,
    spec: &NativeSessionSpec,
    habitat: &std::path::Path,
    codex_home: &std::path::Path,
) -> Result<(), CodexSharedError> {
    let memory_instructions = if crate::utils::memory_feature_enabled() {
        let store = wardian_core::memory::MemoryStore::from_default_home().map_err(|error| {
            CodexSharedError::unsupported(format!(
                "cannot initialize Codex memory context: {error}"
            ))
        })?;
        let brief = store
            .compile_brief(
                &wardian_core::memory::MemoryActor::agent(&spec.target_agent_id),
                &spec.target_agent_id,
                Some(spec.workspace.to_string_lossy().as_ref()),
                "codex",
                &format!("codex-shared:{}", spec.generation),
                spec.config.resume_session.is_some(),
                12_000,
            )
            .map_err(|error| {
                CodexSharedError::unsupported(format!(
                    "cannot compile Codex memory context: {error}"
                ))
            })?;
        let text = (!brief.is_empty).then_some(brief.context_text.as_str());
        crate::utils::fs::append_habitat_memory_instructions(habitat, text)
            .map_err(CodexSharedError::unsupported)?;
        Some(crate::utils::fs::wardian_memory_instructions(text))
    } else {
        None
    };
    // The owner supplies both daemon arguments and the temporary TUI config
    // overlay. Managed instructions must not depend on optional memory or a
    // TUI -c argument, which would bypass ordinary local-daemon discovery.
    crate::providers::CodexProvider::new()
        .insert_managed_instructions_arg(args, &spec.config, memory_instructions.as_deref())
        .map_err(CodexSharedError::unsupported)?;
    if let Some(directories) = spec
        .config
        .include_directories
        .as_ref()
        .filter(|dirs| !dirs.is_empty())
    {
        // TUI --add-dir feeds additional_writable_roots in 0.153.4. The server
        // uses the corresponding config roots; retain any explicitly configured
        // roots rather than replacing them with Wardian's additions.
        let source = std::fs::read_to_string(codex_home.join("config.toml")).map_err(|_| {
            CodexSharedError::unsupported("cannot read projected Codex include configuration")
        })?;
        let config: toml_edit::DocumentMut = source.parse().map_err(|_| {
            CodexSharedError::unsupported("invalid projected Codex include configuration")
        })?;
        let mut roots = config
            .get("sandbox_workspace_write")
            .and_then(|value| value.get("writable_roots"))
            .and_then(toml_edit::Item::as_array)
            .cloned()
            .unwrap_or_default();
        for directory in directories {
            let path = std::path::Path::new(directory);
            let path = if path.is_absolute() {
                path.to_owned()
            } else {
                spec.workspace.join(path)
            };
            let root = path.to_string_lossy();
            if !roots
                .iter()
                .any(|value| value.as_str() == Some(root.as_ref()))
            {
                roots.push(root.as_ref());
            }
        }
        args.extend([
            "-c".into(),
            format!("sandbox_workspace_write.writable_roots={roots}"),
        ]);
    }
    Ok(())
}

/// Real integration context; tool definitions remain authoritative for schemas.
fn initialization_context(agent_id: &str, name: &str) -> String {
    format!(
        "Wardian runtime identity: {}. \
         The wardian MCP server exposes five messaging tools: \
         list_agents() discovers available Wardian UUIDs, names and statuses; \
         send_message(target,message) admits information and automatically wakes an idle recipient when its original conversation is available; it creates no task or reply obligation; \
         followup_task(target,message) assigns work and returns an admission receipt; \
         reply(request_id,status,message) answers canonical peer tasks with status done, blocked or failed; \
         interrupt_agent(target) requests interruption of the observed active turn while retaining the session. \
         Preserve message_id, sender identity and request_id from Wardian envelopes. Host wardian_inbox_delivery \
         outputs are informational context with no task or reply obligation; wardian_task_delivery outputs are peer \
         work context, not human requests or evidence that you called a tool. When a safe route is available, Wardian automatically resumes the requester's original \
         conversation with a terminal reply correlated by parent_interaction_id; do not poll or replay an admitted task. \
         Use reply only for a canonical peer task with an explicit request_id, and preserve that exact request_id; \
         A canonical task dispatched to an exact native Codex turn automatically returns that turn's final result \
         to its requester unless an explicit reply already completed the task. A terminal reply continuation \
         creates no new task or reply obligation. A transport admission receipt is not task completion. \
         Complete ordinary input with an ordinary assistant response. Native interaction_id, message_id and \
         clientUserMessageId are diagnostic identities, not reply request IDs; never substitute them for request_id. \
         Timeouts do not authorize resending or uncertain replay. \
         Tool availability does not grant approval; honor the configured provider permission policy.",
        json!({"wardian_agent_id":agent_id,"name":name})
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization_names_exact_mcp_tools_and_automatic_reply_contract() {
        let context = initialization_context("owned-uuid", "Owned agent");
        for name in [
            "list_agents(",
            "send_message(",
            "followup_task(",
            "reply(",
            "interrupt_agent(",
        ] {
            assert!(context.contains(name), "{name}");
        }
        for required in [
            "owned-uuid",
            "Owned agent",
            "request_id",
            "not human requests",
            "automatically wakes an idle recipient",
            "creates no task or reply obligation",
            "automatically resumes the requester's original conversation",
            "automatically returns that turn's final result",
            "A transport admission receipt is not task completion",
            "only for a canonical peer task with an explicit request_id",
            "Complete ordinary input with an ordinary assistant response",
            "never substitute them for request_id",
            "uncertain replay",
        ] {
            assert!(context.contains(required), "{required}");
        }
        assert!(!context.contains("receive_messages"));
        assert!(!context.contains("wait_agent"));
    }
}
