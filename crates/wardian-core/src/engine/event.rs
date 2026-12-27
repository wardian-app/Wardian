use serde::{Deserialize, Serialize};

/// Agent identity captured for an automation Inbox item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub name: String,
}

/// Workflow title and agent fallback captured together at launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWorkflowSource {
    pub workflow_name: String,
    pub agent: InboxAgent,
}

/// One durable run event. The append-only `events.jsonl` log of these is the
/// source of truth; folding them via `core::apply` reconstructs `RunState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: String,
    /// Optional evidence owned by the startup recovery writer. Kept opaque to
    /// replay so unsupported evidence cannot change the run's outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_recovery: Option<serde_json::Value>,
    /// Startup closed an interrupted run without supplying engine completion.
    /// This provenance is independent of restart grouping evidence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub startup_interrupted: bool,
    #[serde(flatten)]
    pub kind: EventKind,
}

impl Event {
    /// Construct with the current UTC timestamp.
    pub fn new(seq: u64, kind: EventKind) -> Self {
        Self {
            seq,
            ts: chrono::Utc::now().to_rfc3339(),
            restart_recovery: None,
            startup_interrupted: false,
            kind,
        }
    }
    /// Construct with an explicit timestamp (used when replaying/testing).
    pub fn at(seq: u64, ts: String, kind: EventKind) -> Self {
        Self {
            seq,
            ts,
            restart_recovery: None,
            startup_interrupted: false,
            kind,
        }
    }
}

/// The discriminated event payload. `node` names the relevant node where it applies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    RunStarted {
        /// Optional for compatibility with pre-contract event logs. New runs
        /// always persist the run id so checkpoint-less recovery can preserve
        /// the identity chosen by the caller.
        #[serde(default)]
        run_id: Option<String>,
        /// Hash of the parsed blueprint that owns this run. Optional for
        /// compatibility with pre-contract event logs.
        #[serde(default)]
        blueprint_hash: Option<String>,
        blueprint_id: String,
        schema: u32,
        trigger: serde_json::Value,
        /// Blueprint fallback captured before dispatch, even if the run fails early.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inbox_source: Option<InboxWorkflowSource>,
    },
    MessageSendPrepared {
        node: String,
        recipient_id: String,
        artifact_path: String,
    },
    NodeStarted {
        node: String,
    },
    NodeCompleted {
        node: String,
        output: serde_json::Value,
    },
    DecisionCompleted {
        node: String,
        output: serde_json::Value,
        port: String,
    },
    StateUpdated {
        node: String,
        op: String,
        entries: serde_json::Value,
    },
    Notification {
        node: String,
        message: String,
    },
    NodeFailed {
        node: String,
        error: String,
    },
    BranchTaken {
        node: String,
        port: String,
    },
    DecisionMade {
        node: String,
        port: String,
    },
    LoopIteration {
        node: String,
        iteration: u32,
    },
    LoopCompleted {
        node: String,
    },
    NodeSkipped {
        node: String,
    },
    AwaitingApproval {
        node: String,
    },
    ApprovalGranted {
        node: String,
        actor: String,
        note: Option<String>,
    },
    ApprovalRejected {
        node: String,
        actor: String,
        note: Option<String>,
    },
    RunCompleted,
    RunFailed {
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_serializes_with_kind_tag_and_seq() {
        let ev = Event::new(
            7,
            EventKind::NodeCompleted {
                node: "plan".into(),
                output: serde_json::json!({"decision": "go"}),
            },
        );
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["seq"], 7);
        assert_eq!(v["kind"], "node_completed");
        assert_eq!(v["node"], "plan");
        assert_eq!(v["output"]["decision"], "go");
        assert!(v["ts"].as_str().unwrap().len() >= 20); // rfc3339
    }

    #[test]
    fn event_round_trips_through_jsonl_line() {
        let ev = Event::new(
            1,
            EventKind::RunStarted {
                run_id: Some("run-1".into()),
                blueprint_hash: None,
                blueprint_id: "wf".into(),
                schema: 2,
                trigger: serde_json::json!({"x":1}),
                inbox_source: None,
            },
        );
        let line = serde_json::to_string(&ev).unwrap();
        let back: Event = serde_json::from_str(&line).unwrap();
        assert_eq!(ev, back);
    }
}
