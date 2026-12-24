//! Bounds how long a status pass waits for the operating system's process table.

use super::{AgentRoot, ProcessSampler, SystemProcessSnapshot};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::Duration;

/// The longest a pass waits for a process sample.
///
/// The refresh normally takes well under 300 ms. On Windows it reads every
/// process's command line and environment block when marker discovery is due,
/// and under load that has taken over a minute (observed: 72 s). Log-derived
/// status, liveness, and the observations the tick publishes all wait behind
/// it, so an overrun must not hold the pass.
const PROCESS_SAMPLE_BUDGET: Duration = Duration::from_secs(3);

/// Runs `sample` on its own thread and returns its result if it arrives within
/// `budget`.
///
/// On overrun this returns `None` and the thread keeps running. The pass then
/// proceeds exactly as it does when a previous refresh is still holding the
/// process table: liveness is unknown and no status is forced. Whatever the
/// slow refresh stores in the shared caches is there for the passes after it.
fn sample_within_budget<T: Send + 'static>(
    budget: Duration,
    sample: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("wardian-process-sample".to_string())
        .spawn(move || {
            // The receiver is gone after an overrun; the result is not needed.
            let _ = sender.send(sample());
        });
    if let Err(error) = spawned {
        crate::utils::logging::log_debug(&format!(
            "[Wardian] Telemetry skipped system sampling because its thread did not start: {error}"
        ));
        return None;
    }
    match receiver.recv_timeout(budget) {
        Ok(sample) => sample,
        Err(RecvTimeoutError::Timeout) => {
            crate::utils::logging::log_debug(&format!(
                "[Wardian] Telemetry continued without a process sample after {}s; the refresh is still running",
                budget.as_secs()
            ));
            None
        }
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// Reserve the collector before spawning. A timed-out worker retains the permit
/// until its OS calls finish, even if the caller stops waiting.
pub(super) fn sample_processes(
    sys_metrics: Arc<ProcessSampler>,
    session_ids: Vec<String>,
    agent_roots: Vec<AgentRoot>,
) -> Option<SystemProcessSnapshot> {
    let mut collector = sys_metrics.collector.clone().try_lock_owned().ok()?;
    sample_within_budget(PROCESS_SAMPLE_BUDGET, move || {
        let snapshot = collector.refresh(&session_ids, &agent_roots)?;
        sys_metrics.update_app(&snapshot, &agent_roots);
        Some(snapshot)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_within_budget_is_returned() {
        let sample = sample_within_budget(Duration::from_secs(5), || Some(7));

        assert_eq!(sample, Some(7));
    }

    #[test]
    fn a_sample_that_overruns_returns_none_without_waiting_for_it() {
        let sampler = Arc::new(ProcessSampler::default());
        let permit = sampler.collector.clone().try_lock_owned().unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let (finished, done) = std::sync::mpsc::channel();
        let sample = sample_within_budget(Duration::from_millis(10), move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            drop(permit);
            finished.send(()).unwrap();
            Some(7)
        });
        assert_eq!(sample, None);
        assert!(sample_processes(sampler.clone(), vec![], vec![]).is_none());
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(sampler.collector.try_lock().is_ok());
    }

    #[test]
    fn a_sample_that_panics_yields_no_sample_instead_of_failing_the_pass() {
        let sample: Option<u32> =
            sample_within_budget(Duration::from_secs(5), || panic!("refresh failed"));

        assert_eq!(sample, None);
    }
}
