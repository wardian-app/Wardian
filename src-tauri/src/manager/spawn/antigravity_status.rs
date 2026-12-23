use crate::state::AppState;
use crate::utils::strip_ansi_controls;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

use super::super::{
    apply_admitted_status_transition_if_revision_after_commit, emit_agent_turn_completed,
    interrupted_status_arcs, schedule_agent_status_observation, status_arc_key,
};

const QUEUED_HINT: &str = "Press up to edit queued messages";
const IDLE_HINT: &str = "? for shortcuts";
const CANCEL_HINT: &str = "esc to cancel";
const MAX_PROBE_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnSignal {
    Idle,
    Working,
}

/// Delivery can queue input at a busy prompt. Only the idle footer ends a turn.
#[derive(Default)]
pub(super) struct AntigravityStatusProbe {
    pub(super) interrupt_fence: Arc<AntigravityInterruptFence>,
    pending_epoch: u64,
    pending: String,
}

impl AntigravityStatusProbe {
    pub(super) fn for_provider(provider: &str) -> Option<Self> {
        (provider == "antigravity").then(Self::default)
    }

    pub(super) fn observe(
        &mut self,
        app: &tauri::AppHandle,
        session_id: &str,
        status: &Arc<Mutex<String>>,
        captured_epoch: u64,
        output: &str,
    ) {
        let signals = self.read_signals(captured_epoch, output);
        if signals.is_empty() {
            return;
        }
        use tauri::Manager;
        let state = app.state::<AppState>();
        for signal in signals {
            if let Some((sequence, revision)) = signal.commit(
                &state,
                session_id,
                status,
                &self.interrupt_fence,
                captured_epoch,
            ) {
                schedule_agent_status_observation(
                    app,
                    session_id,
                    status,
                    signal.transition().1.into(),
                    sequence,
                    revision,
                );
                if signal == TurnSignal::Idle {
                    emit_agent_turn_completed(app, session_id, status);
                }
            }
        }
    }

    fn read_signals(&mut self, captured_epoch: u64, output: &str) -> Vec<TurnSignal> {
        let epoch = self.interrupt_fence.epoch();
        if self.pending_epoch != epoch {
            self.pending.clear();
            self.pending_epoch = epoch;
        }
        if captured_epoch != epoch {
            return Vec::new();
        }
        self.pending.push_str(output);
        let mut cutoff = self.pending.len().saturating_sub(MAX_PROBE_BYTES);
        while !self.pending.is_char_boundary(cutoff) {
            cutoff += 1;
        }
        self.pending.drain(..cutoff);

        // Keep raw offsets so a split ANSI redraw or footer can be recovered
        // on the next read. Process each footer in order, independent of reads.
        let mut end = 0;
        let mut consumed = 0;
        let mut composer_lines = 0_u8;
        let mut queued_lines = 0_u8;
        let mut signals = Vec::new();
        for raw in self.pending.split_inclusive(['\r', '\n']) {
            end += raw.len();
            let line = strip_ansi_controls(raw);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if line == ">" {
                composer_lines = 4;
                queued_lines = 0;
                continue;
            }
            let signal = if line.starts_with(QUEUED_HINT)
                || (line.starts_with(IDLE_HINT) && line.contains(QUEUED_HINT))
            {
                // The queued footer replaces the idle footer. A spinner makes
                // it positive work evidence even on a footer-only repaint.
                composer_lines = 0;
                queued_lines = 4;
                continue;
            } else if is_cancel_hint(line) || (queued_lines > 0 && is_spinner(line)) {
                Some(TurnSignal::Working)
            } else if composer_lines > 0 && line.starts_with(IDLE_HINT) {
                Some(TurnSignal::Idle)
            } else {
                None
            };
            if let Some(signal) = signal {
                consumed = end;
                signals.push(signal);
                composer_lines = 0;
                queued_lines = 0;
            } else {
                composer_lines = composer_lines.saturating_sub(1);
                queued_lines = queued_lines.saturating_sub(1);
            }
        }
        self.pending.drain(..consumed);
        signals
    }
}

fn is_spinner(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next().is_some_and(|ch| ('⠁'..='⣿').contains(&ch))
        && chars.next().is_some_and(char::is_whitespace)
}

fn is_cancel_hint(line: &str) -> bool {
    line.starts_with(CANCEL_HINT) || (is_spinner(line) && line.contains(CANCEL_HINT))
}

#[derive(Default)]
pub(super) struct AntigravityInterruptFence {
    epoch: AtomicU64,
    recovery: Mutex<InterruptRecovery>,
}

#[derive(Default, Clone, Copy)]
struct InterruptRecovery {
    idle_seen: bool,
    submitted: bool,
}

impl AntigravityInterruptFence {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    /// Called after broker admission, on the writer bound to this runtime's status.
    pub(super) fn write_input<E>(
        &self,
        state: &AppState,
        session_id: &str,
        status: &Arc<Mutex<String>>,
        bytes: &[u8],
        write: impl FnOnce() -> Result<(), E>,
    ) -> Result<Option<(u64, u64)>, E> {
        if bytes.contains(&b'\x03') {
            let (newly_interrupted, previous_recovery) = {
                let mut interrupted = interrupted_status_arcs()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut recovery = self
                    .recovery
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let previous = *recovery;
                let newly_interrupted = interrupted.insert(status_arc_key(status));
                *recovery = InterruptRecovery::default();
                self.epoch.fetch_add(1, Ordering::Release);
                (newly_interrupted, previous)
            };
            if let Err(error) = write() {
                let mut interrupted = interrupted_status_arcs()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                *self
                    .recovery
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = previous_recovery;
                if newly_interrupted {
                    interrupted.remove(&status_arc_key(status));
                }
                return Err(error);
            }
            let Some(previous) = status.lock().ok().map(|value| value.clone()) else {
                return Ok(None);
            };
            return Ok(commit_status(state, session_id, status, &previous, "Idle"));
        }

        // The terminal wraps a multiline paste in bracketed-paste escapes. Its
        // embedded newlines don't submit a prompt.
        let recovering = matches!(bytes.last(), Some(b'\r' | b'\n')) && {
            let interrupted = interrupted_status_arcs()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let marked = interrupted.contains(&status_arc_key(status));
            if marked
                && self
                    .recovery
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .idle_seen
            {
                // The cancellation footer already settled. Retire earlier
                // reads while preserving output produced during this write.
                self.epoch.fetch_add(1, Ordering::Release);
            }
            marked
        };
        write()?;
        if recovering {
            let mut interrupted = interrupted_status_arcs()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut recovery = self
                .recovery
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            recovery.submitted = true;
            if recovery.idle_seen {
                interrupted.remove(&status_arc_key(status));
            }
        }
        Ok(None)
    }
}

fn commit_status(
    state: &AppState,
    session_id: &str,
    status: &Arc<Mutex<String>>,
    expected: &str,
    next: &str,
) -> Option<(u64, u64)> {
    let revision = state.status_intent_revision(session_id, status);
    apply_admitted_status_transition_if_revision_after_commit(
        state,
        session_id,
        status,
        expected,
        revision,
        next,
        || true,
    )
}

impl TurnSignal {
    fn transition(self) -> (&'static str, &'static str) {
        match self {
            Self::Idle => ("Processing...", "Idle"),
            Self::Working => ("Idle", "Processing..."),
        }
    }

    fn commit(
        self,
        state: &AppState,
        session_id: &str,
        status: &Arc<Mutex<String>>,
        interrupt_fence: &AntigravityInterruptFence,
        captured_epoch: u64,
    ) -> Option<(u64, u64)> {
        // Hold the Ctrl-C fence through the commit. Late output can neither
        // revive nor complete an interrupted turn.
        let mut interrupted = interrupted_status_arcs()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if captured_epoch != interrupt_fence.epoch() {
            return None;
        }
        if interrupted.contains(&status_arc_key(status)) {
            if self == Self::Idle {
                // This footer settles the canceled turn without completing it.
                // Later work in the same read can belong to the next turn.
                let mut recovery = interrupt_fence
                    .recovery
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                recovery.idle_seen = true;
                if recovery.submitted {
                    interrupted.remove(&status_arc_key(status));
                }
            }
            return None;
        }
        let (expected, next) = self.transition();
        commit_status(state, session_id, status, expected, next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::terminal_session::{
        send_terminal_presentation_input_with_broker, TerminalPresentationTextInputRequest,
    };
    use crate::manager::clear_agent_interrupted;
    use crate::state::terminal_session::{TerminalClientIdentity, TerminalRuntimeHandles};

    const IDLE_PROMPT: &str = "\r\n>\r\n? for shortcuts\r\n";
    const QUEUED_PROMPT: &str = "\r\n───────────────────────────────\r\n>\r\n───────────────────────────────\r\n  Press up to edit queued messages   auto · model · xhigh · 1 task(s) · /tasks\r\n";
    const SPINNER: &str = "⣻  Running command..\r\n";
    const WORKING: &str = "\x1b[2m  esc to cancel\x1b[0m\r\n";

    struct Fixture {
        probe: AntigravityStatusProbe,
        state: AppState,
        status: Arc<Mutex<String>>,
    }

    impl Fixture {
        fn new(status: &str) -> Self {
            Self {
                probe: AntigravityStatusProbe::default(),
                state: AppState::new(),
                status: Arc::new(Mutex::new(status.into())),
            }
        }

        /// Count only boundaries that commit through the production status guard.
        fn feed(&mut self, output: &str) -> usize {
            self.feed_at(self.probe.interrupt_fence.epoch(), output)
        }

        fn feed_at(&mut self, captured_epoch: u64, output: &str) -> usize {
            self.probe
                .read_signals(captured_epoch, output)
                .into_iter()
                .filter(|signal| {
                    signal
                        .commit(
                            &self.state,
                            "fixture",
                            &self.status,
                            &self.probe.interrupt_fence,
                            captured_epoch,
                        )
                        .is_some()
                        && *signal == TurnSignal::Idle
                })
                .count()
        }

        fn assert_status(&self, expected: &str) {
            assert_eq!(self.status.lock().unwrap().as_str(), expected);
        }
    }

    #[test]
    fn antigravity_delivery_prompt_accepts_both_idle_and_queued_footers() {
        assert!(crate::control::provider_output_has_ready_prompt(
            "antigravity",
            "\r\n>\r\n? for shortcuts\r\n",
        ));
        assert!(crate::control::provider_output_has_ready_prompt(
            "antigravity",
            "\r\n>\r\n─────────\r\n  Press up to edit queued messages   auto · model · xhigh · 1 task(s) · /tasks\r\n",
        ));
        assert!(!crate::control::provider_output_has_ready_prompt(
            "antigravity",
            "\r\n>\r\n  esc to cancel\r\n⣻  Running command..\r\n",
        ));
    }

    #[test]
    fn queued_footer_does_not_complete_a_processing_turn() {
        let mut fixture = Fixture::new("Processing...");
        assert_eq!(fixture.feed(QUEUED_PROMPT), 0);
        assert_eq!(fixture.feed(SPINNER), 0);
        fixture.assert_status("Processing...");
        assert_eq!(fixture.feed("\r\n>\r\n? for short"), 0);
        assert_eq!(fixture.feed("cuts\r\n"), 1);
        assert_eq!(fixture.feed(IDLE_PROMPT), 0);
        fixture.assert_status("Idle");
    }

    #[test]
    fn native_follow_up_enters_processing_without_wardian_input() {
        let mut fixture = Fixture::new("Idle");
        assert_eq!(fixture.feed(IDLE_PROMPT), 0);
        assert!(AntigravityStatusProbe::for_provider("claude").is_none());
        assert_eq!(fixture.feed(QUEUED_PROMPT), 0);
        fixture.assert_status("Idle");
        assert_eq!(fixture.feed(SPINNER), 0);
        fixture.assert_status("Processing...");

        // Both redraws may arrive in a single PTY read as the queue drains.
        assert_eq!(fixture.feed(&format!("{IDLE_PROMPT}{WORKING}")), 1);
        fixture.assert_status("Processing...");
        assert_eq!(fixture.feed(IDLE_PROMPT), 1);
        fixture.assert_status("Idle");
    }

    #[test]
    fn idle_then_queued_repaint_is_independent_of_pty_read_boundaries() {
        let queued_repaint = "Press up to edit queued messages\r\n";
        let stream = format!("{IDLE_PROMPT}{queued_repaint}{SPINNER}");
        for split in (0..=stream.len()).filter(|offset| stream.is_char_boundary(*offset)) {
            let mut probe = AntigravityStatusProbe::default();
            let (first, second) = stream.split_at(split);
            let mut signals = probe.read_signals(0, first);
            signals.extend(probe.read_signals(0, second));
            assert_eq!(
                signals,
                [TurnSignal::Idle, TurnSignal::Working],
                "PTY read split at {split}"
            );
        }
        let mut fixture = Fixture::new("Processing...");
        assert_eq!(fixture.feed(&stream), 1);
        fixture.assert_status("Processing...");
    }

    #[tokio::test]
    async fn broker_interrupt_fences_pty_status_until_the_next_submission() {
        use wardian_core::models::{
            TerminalActivationAckRequest, TerminalActivationBeginRequest, TerminalClientKind,
            TerminalGeometry, TerminalLeaseDecisionStatus, TerminalPresentationRegistration,
            TerminalRenderState, TerminalRequestedInteraction, TerminalVisibility,
        };

        let mut fixture = Fixture::new("Processing...");
        let broker = fixture.state.terminal_sessions.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let geometry = TerminalGeometry { cols: 80, rows: 24 };
        let generation = broker
            .start_or_replace_runtime(
                "fixture",
                TerminalRuntimeHandles::new_with_write_ack(tx, |_| Ok(())),
                geometry,
            )
            .await
            .unwrap();
        broker
            .register_presentation(
                TerminalPresentationRegistration {
                    presentation_id: "owner".into(),
                    session_id: "fixture".into(),
                    client_kind: TerminalClientKind::Desktop,
                    desired_geometry: Some(geometry),
                    visibility: TerminalVisibility::Visible,
                    render_state: TerminalRenderState::Mounted,
                    requested_interaction: TerminalRequestedInteraction::Interactive,
                    observed_lease_epoch: 0,
                },
                TerminalClientIdentity::trusted_desktop(),
            )
            .await
            .unwrap();
        let begin = broker
            .begin_activation(TerminalActivationBeginRequest {
                session_id: "fixture".into(),
                presentation_id: "owner".into(),
                runtime_generation: generation,
                observed_lease_epoch: 0,
            })
            .await
            .unwrap();
        let epoch = begin.decision.lease_epoch;
        broker
            .ack_activation(TerminalActivationAckRequest {
                session_id: "fixture".into(),
                presentation_id: "owner".into(),
                runtime_generation: generation,
                lease_epoch: epoch,
                activation_id: begin.activation_id.unwrap(),
            })
            .await
            .unwrap();
        let send = |input: &str, lease_epoch| {
            send_terminal_presentation_input_with_broker(
                &broker,
                TerminalPresentationTextInputRequest {
                    session_id: "fixture".into(),
                    presentation_id: "owner".into(),
                    runtime_generation: generation,
                    lease_epoch,
                    input: input.into(),
                },
            )
        };
        assert_eq!(
            send("\x03", epoch + 1).await.unwrap().status,
            TerminalLeaseDecisionStatus::Rejected
        );
        assert!(
            rx.try_recv().is_err(),
            "a rejected interrupt reached the writer"
        );

        let (decision, observation) = tokio::join!(send("\x03", epoch), async {
            let input = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(input.bytes, b"\x03");
            let observation = fixture.probe.interrupt_fence.clone().write_input::<String>(
                &fixture.state,
                "fixture",
                &fixture.status,
                &input.bytes,
                || {
                    let signals = fixture
                        .probe
                        .read_signals(fixture.probe.interrupt_fence.epoch(), IDLE_PROMPT);
                    assert_eq!(signals, [TurnSignal::Idle]);
                    assert!(signals[0]
                        .commit(
                            &fixture.state,
                            "fixture",
                            &fixture.status,
                            &fixture.probe.interrupt_fence,
                            fixture.probe.interrupt_fence.epoch()
                        )
                        .is_none());
                    Ok(())
                },
            );
            input
                .completion
                .send(
                    observation
                        .clone()
                        .map(|_| ())
                        .map_err(crate::state::terminal_session::NativeTerminalWriteError::Io),
                )
                .unwrap();
            observation.unwrap()
        });
        assert_eq!(
            decision.unwrap().status,
            TerminalLeaseDecisionStatus::Accepted
        );
        assert!(observation.is_some());
        assert_eq!(fixture.feed(WORKING), 0);
        fixture.assert_status("Idle");

        fixture
            .probe
            .interrupt_fence
            .write_input::<String>(
                &fixture.state,
                "fixture",
                &fixture.status,
                &crate::utils::delivery_transaction::bracketed_paste_bytes("draft\nmessage"),
                || Ok(()),
            )
            .unwrap();
        assert_eq!(fixture.feed(WORKING), 0);
        fixture.assert_status("Idle");

        // Save the read-time epoch. Exercise output already admitted, output
        // already parsed, and a read that reaches the broker after Return.
        let late_redraw = format!("{WORKING}{IDLE_PROMPT}");
        let captured = fixture.probe.interrupt_fence.epoch();
        {
            let broker = broker.clone();
            let bytes = late_redraw.as_bytes().to_vec();
            tokio::task::spawn_blocking(move || {
                broker.process_output_blocking("fixture", generation, bytes)
            })
            .await
            .unwrap()
            .unwrap();
        }
        let already_parsed = fixture.probe.read_signals(captured, &late_redraw);
        assert_eq!(already_parsed, [TurnSignal::Working, TurnSignal::Idle]);
        assert_eq!(fixture.feed_at(captured, QUEUED_PROMPT), 0);

        let (decision, during_return) = tokio::join!(send("\r", epoch), async {
            let input = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
                .await
                .unwrap()
                .unwrap();
            let mut captured_hint = None;
            let result = fixture.probe.interrupt_fence.write_input::<String>(
                &fixture.state,
                "fixture",
                &fixture.status,
                &input.bytes,
                || {
                    // Return has reached the PTY, but the writer hasn't
                    // reported success. The new cancel hint is already read.
                    captured_hint = Some(fixture.probe.interrupt_fence.epoch());
                    Ok(())
                },
            );
            input
                .completion
                .send(
                    result
                        .map(|_| ())
                        .map_err(crate::state::terminal_session::NativeTerminalWriteError::Io),
                )
                .unwrap();
            captured_hint.unwrap()
        });
        assert_eq!(
            decision.unwrap().status,
            TerminalLeaseDecisionStatus::Accepted
        );
        let fresh = fixture.probe.interrupt_fence.epoch();
        assert!(fresh > captured);
        {
            let bytes = late_redraw.as_bytes().to_vec();
            tokio::task::spawn_blocking(move || {
                broker.process_output_blocking("fixture", generation, bytes)
            })
            .await
            .unwrap()
            .unwrap();
        }
        assert_eq!(fixture.feed_at(captured, &late_redraw), 0);
        for signal in already_parsed {
            assert!(signal
                .commit(
                    &fixture.state,
                    "fixture",
                    &fixture.status,
                    &fixture.probe.interrupt_fence,
                    captured,
                )
                .is_none());
        }
        fixture.assert_status("Idle");
        assert_eq!(fixture.feed_at(fresh, SPINNER), 0);
        fixture.assert_status("Idle");
        assert_eq!(during_return, fresh);
        assert_eq!(fixture.feed_at(during_return, WORKING), 0);
        fixture.assert_status("Processing...");
        assert_eq!(fixture.feed_at(fresh, IDLE_PROMPT), 1);
        fixture.assert_status("Idle");
    }

    fn check_cancelled_redraw_during_return(initial_status: &str) {
        let mut fixture = Fixture::new(initial_status);
        let fence = fixture.probe.interrupt_fence.clone();
        // Accept the turn's input. Its first PTY status observation can lag
        // behind, so Wardian may still report Idle when Ctrl-C is written.
        fence
            .write_input::<String>(&fixture.state, "fixture", &fixture.status, b"\r", || Ok(()))
            .unwrap();
        fence
            .write_input::<String>(&fixture.state, "fixture", &fixture.status, b"\x03", || {
                Ok(())
            })
            .unwrap();

        let mut epoch_during_write = None;
        fence
            .write_input::<String>(&fixture.state, "fixture", &fixture.status, b"\r", || {
                // The canceled redraw and the next working hint may both be read
                // before the broker has the submit write receipt.
                epoch_during_write = Some(fence.epoch());
                Ok(())
            })
            .unwrap();
        let epoch = epoch_during_write.unwrap();
        assert_eq!(
            fixture.feed_at(epoch, &format!("{WORKING}{IDLE_PROMPT}")),
            0
        );
        fixture.assert_status("Idle");
        assert_eq!(fixture.feed_at(epoch, WORKING), 0);
        fixture.assert_status("Processing...");
        assert_eq!(fixture.feed_at(epoch, IDLE_PROMPT), 1);
        assert_eq!(fixture.feed_at(epoch, IDLE_PROMPT), 0);
    }

    #[test]
    fn cancellation_redraw_during_return_does_not_complete_the_next_turn() {
        check_cancelled_redraw_during_return("Processing...");
        check_cancelled_redraw_during_return("Idle");
    }

    #[test]
    fn failed_writes_preserve_the_prior_interrupt_state() {
        let mut fixture = Fixture::new("Processing...");
        let fence = fixture.probe.interrupt_fence.clone();
        let result = fence.write_input::<String>(
            &fixture.state,
            "fixture",
            &fixture.status,
            b"\x03",
            || Err("failed to write".into()),
        );
        assert!(result.is_err());
        fixture.assert_status("Processing...");
        assert_eq!(fixture.feed(IDLE_PROMPT), 1);

        fence
            .write_input::<String>(&fixture.state, "fixture", &fixture.status, b"\x03", || {
                Ok(())
            })
            .unwrap();
        let result =
            fence.write_input::<String>(&fixture.state, "fixture", &fixture.status, b"\r", || {
                Err("failed to submit".into())
            });
        assert!(result.is_err());
        assert_eq!(fixture.feed(WORKING), 0);
        fixture.assert_status("Idle");
        clear_agent_interrupted(&fixture.status);
    }
}
