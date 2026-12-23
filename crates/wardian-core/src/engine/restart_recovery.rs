//! Evidence for failures written by one startup recovery pass. The run log
//! owns each failure. The manifest commits the relationship between them.

use super::{store, Engine, Event, EventKind, RunState, RunStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const VERSION: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryEvidence {
    version: u8,
    decision_id: Uuid,
    event_id: Uuid,
    event_seq: u64,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Member {
    blueprint_id: String,
    run_id: String,
    event_seq: u64,
}

#[derive(Serialize, Deserialize)]
struct Decision {
    version: u8,
    decision_id: Uuid,
    members: BTreeMap<Uuid, Member>,
}

/// Collect evidence owned by one invocation of the startup recovery writer.
pub struct RecoveryPass(Decision);

impl RecoveryPass {
    pub fn new() -> Self {
        Self(Decision {
            version: VERSION,
            decision_id: Uuid::new_v4(),
            members: BTreeMap::new(),
        })
    }

    /// Attach a provisional link to the exact event before it is appended.
    pub fn link(&self, event: &mut Event) -> Option<RecoveryEvidence> {
        let evidence = RecoveryEvidence {
            version: VERSION,
            decision_id: self.0.decision_id,
            event_id: Uuid::new_v4(),
            event_seq: event.seq,
        };
        event.restart_recovery = serde_json::to_value(&evidence).ok();
        event.restart_recovery.as_ref().map(|_| evidence)
    }

    /// Admit a member only after its terminal checkpoint has been written.
    pub fn record(&mut self, root: &Path, state: &RunState, evidence: RecoveryEvidence) {
        if store::sync_events(root).is_ok() {
            self.0.members.insert(
                evidence.event_id,
                Member {
                    blueprint_id: state.blueprint_id.clone(),
                    run_id: state.run_id.clone(),
                    event_seq: evidence.event_seq,
                },
            );
        }
    }

    /// Atomically publish the decision after the member writes. Without it,
    /// even a fully written terminal event remains an individual failure.
    pub fn commit(self, runs_dir: &Path) -> std::io::Result<()> {
        if self.0.members.len() < 2 {
            return Ok(());
        }
        crate::atomic_file::write_json_atomic(&decision_path(runs_dir, self.0.decision_id), &self.0)
    }
}

impl Default for RecoveryPass {
    fn default() -> Self {
        Self::new()
    }
}

fn decision_path(runs_dir: &Path, id: Uuid) -> PathBuf {
    runs_dir.join(format!(".restart-recovery-{id}.json"))
}

/// Confirm that the checkpoint names the run directory under its blueprint.
pub fn matches_root(root: &Path, state: &RunState) -> bool {
    root.file_name().and_then(|name| name.to_str()) == Some(state.run_id.as_str())
        && root
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            == Some(state.blueprint_id.as_str())
}

/// The committed decisions observed during one Inbox read. Keeping the cache
/// local to the read lets the next refresh observe a newly committed decision.
#[derive(Default)]
pub struct RecoveryReader {
    decisions: HashMap<PathBuf, Option<Decision>>,
}

impl RecoveryReader {
    /// Project only the exact member whose terminal event and committed decision
    /// agree. Never project the manifest's roster or its total size.
    pub fn verified_evidence(
        &mut self,
        root: &Path,
        state: &RunState,
        events: &[Event],
    ) -> Option<RecoveryEvidence> {
        let terminal = events.last()?;
        let EventKind::RunFailed { error } = &terminal.kind else {
            return None;
        };
        let evidence: RecoveryEvidence =
            serde_json::from_value(terminal.restart_recovery.clone()?).ok()?;
        if evidence.version != VERSION
            || evidence.event_seq != terminal.seq
            || state.status != RunStatus::Failed
            || state.failure.as_ref() != Some(error)
            || !matches_root(root, state)
            || Engine::validate_event_sequence(events).ok()? != state.next_seq
        {
            return None;
        }
        let path = decision_path(root.parent()?.parent()?, evidence.decision_id);
        let decision = self
            .decisions
            .entry(path.clone())
            .or_insert_with(|| {
                let bytes = std::fs::read(path).ok()?;
                serde_json::from_slice(&bytes).ok()
            })
            .as_ref()?;
        let member = decision.members.get(&evidence.event_id)?;
        (decision.version == evidence.version
            && decision.decision_id == evidence.decision_id
            && decision.members.len() >= 2
            && member.blueprint_id == state.blueprint_id
            && member.run_id == state.run_id
            && member.event_seq == terminal.seq)
            .then_some(evidence)
    }
}
