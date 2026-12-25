use crate::engine::error::StepError;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Mutex;

/// A node's structured output, stored in the registry under `nodes.<id>.output`.
#[derive(Debug, Clone)]
pub struct StepOutput(pub serde_json::Value);
/// The branch port a decision agent chose (must be one of the declared choices).
#[derive(Debug, Clone)]
pub struct ChosenPort(pub String);

#[derive(Debug, Clone)]
pub struct AgentTaskRequest {
    pub node: String,
    /// Durable iteration of the enclosing loop, or None outside a loop.
    pub loop_iteration: Option<u32>,
    /// The persisted visit was already running when the engine loaded it.
    pub interrupted_visit: bool,
    pub agent: String,
    pub prompt: String,
    pub output_schema: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DecisionRequest {
    pub node: String,
    /// Durable iteration of the enclosing loop, or None outside a loop.
    pub loop_iteration: Option<u32>,
    /// The persisted visit was already running when the engine loaded it.
    pub interrupted_visit: bool,
    pub agent: String,
    pub prompt: String,
    pub choices: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ShellRequest {
    pub node: String,
    pub command: String,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScriptRequest {
    pub node: String,
    pub runtime: String,
    pub path: String,
}

/// Informational delivery of one exact workspace artifact by the host.
#[derive(Debug, Clone)]
pub struct MessageSendRequest {
    pub node: String,
    pub recipient: String,
    pub artifact_path: String,
}

#[derive(Debug, Clone)]
pub struct NotifyRequest {
    pub node: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct MemoryCommitRequest {
    pub node: String,
    /// Engine-rendered mutation principal. Model output cannot choose it.
    pub agent_id: String,
    /// Trusted trigger values used to bind model-produced cursor metadata to
    /// the automation invocation boundary.
    pub workspace: Option<String>,
    pub conversation_id: Option<String>,
    pub source_sequence: Option<u64>,
    pub archive_available: Option<bool>,
    pub idempotency_key: Option<String>,
    pub payload: serde_json::Value,
}

/// The dependency-inversion boundary: everything side-effecting goes through
/// this. `src-tauri` provides the real impl later; tests use `MockExecutor`.
#[async_trait]
pub trait StepExecutor: Send + Sync {
    async fn run_agent_task(&self, req: AgentTaskRequest) -> Result<StepOutput, StepError>;
    async fn run_decision(&self, req: DecisionRequest) -> Result<ChosenPort, StepError>;
    async fn run_shell(&self, req: ShellRequest) -> Result<StepOutput, StepError>;
    async fn run_script(&self, req: ScriptRequest) -> Result<StepOutput, StepError>;
    /// Check delivery capability and launch-resolvable fields before any task runs.
    /// `fresh` means no non-trigger node has started; an existing artifact is stale.
    async fn preflight_message_send(
        &self,
        _req: MessageSendRequest,
        _fresh: bool,
    ) -> Result<String, StepError> {
        Err(StepError::new(
            "message_send requires host automation delivery",
        ))
    }
    async fn message_send(&self, _req: MessageSendRequest) -> Result<StepOutput, StepError> {
        Err(StepError::new(
            "message_send requires host automation delivery",
        ))
    }
    async fn notify(&self, req: NotifyRequest) -> Result<(), StepError>;
    async fn memory_commit(&self, req: MemoryCommitRequest) -> Result<StepOutput, StepError>;
}

/// Records calls and returns scripted results. Default output is `{}`; default
/// decision is the first choice.
#[derive(Default)]
pub struct MockExecutor {
    task_outputs: HashMap<String, serde_json::Value>,
    decisions: HashMap<String, String>,
    fail_nodes: HashMap<String, String>,
    skip_nodes: HashMap<String, String>,
    calls: Mutex<Vec<String>>,
    #[cfg(test)]
    task_visits: Mutex<Vec<(String, Option<u32>, bool)>>,
}

impl MockExecutor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_task_output(mut self, node: &str, out: serde_json::Value) -> Self {
        self.task_outputs.insert(node.into(), out);
        self
    }

    pub fn with_decision(mut self, node: &str, port: &str) -> Self {
        self.decisions.insert(node.into(), port.into());
        self
    }

    pub fn with_skipped(mut self, node: &str, reason: &str) -> Self {
        self.skip_nodes.insert(node.into(), reason.into());
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, c: String) {
        self.calls.lock().unwrap().push(c);
    }

    fn check_fail(&self, node: &str) -> Result<(), StepError> {
        if let Some(reason) = self.skip_nodes.get(node) {
            return Err(StepError::skipped(reason.clone()));
        }
        match self.fail_nodes.get(node) {
            Some(e) => Err(StepError::new(e.clone())),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl StepExecutor for MockExecutor {
    async fn run_agent_task(&self, req: AgentTaskRequest) -> Result<StepOutput, StepError> {
        #[cfg(test)]
        self.task_visits.lock().unwrap().push((
            req.node.clone(),
            req.loop_iteration,
            req.interrupted_visit,
        ));
        self.record(format!("task:{}", req.node));
        self.check_fail(&req.node)?;
        Ok(StepOutput(
            self.task_outputs
                .get(&req.node)
                .cloned()
                .unwrap_or(serde_json::json!({})),
        ))
    }

    async fn run_decision(&self, req: DecisionRequest) -> Result<ChosenPort, StepError> {
        self.record(format!("decision:{}", req.node));
        self.check_fail(&req.node)?;
        let port = self
            .decisions
            .get(&req.node)
            .cloned()
            .or_else(|| req.choices.first().cloned())
            .ok_or_else(|| StepError::new("decision has no choices"))?;
        Ok(ChosenPort(port))
    }

    async fn run_shell(&self, req: ShellRequest) -> Result<StepOutput, StepError> {
        self.record(format!("shell:{}", req.node));
        self.check_fail(&req.node)?;
        Ok(StepOutput(serde_json::json!({"exit_code": 0})))
    }

    async fn run_script(&self, req: ScriptRequest) -> Result<StepOutput, StepError> {
        self.record(format!("script:{}", req.node));
        self.check_fail(&req.node)?;
        Ok(StepOutput(serde_json::json!({"exit_code": 0})))
    }

    async fn preflight_message_send(
        &self,
        req: MessageSendRequest,
        _fresh: bool,
    ) -> Result<String, StepError> {
        Ok(req.recipient)
    }

    async fn message_send(&self, req: MessageSendRequest) -> Result<StepOutput, StepError> {
        self.record(format!("message_send:{}", req.node));
        self.check_fail(&req.node)?;
        Ok(StepOutput(
            serde_json::json!({"recipient_id": req.recipient, "artifact_path": req.artifact_path}),
        ))
    }

    async fn notify(&self, req: NotifyRequest) -> Result<(), StepError> {
        self.record(format!("notify:{}", req.node));
        self.check_fail(&req.node)
    }

    async fn memory_commit(&self, req: MemoryCommitRequest) -> Result<StepOutput, StepError> {
        self.record(format!("memory_commit:{}", req.node));
        self.check_fail(&req.node)?;
        Ok(StepOutput(req.payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl MockExecutor {
        pub(in crate::engine) fn task_visits(&self) -> Vec<(String, Option<u32>, bool)> {
            self.task_visits.lock().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn mock_returns_scripted_task_output_and_records_calls() {
        let mock =
            MockExecutor::new().with_task_output("plan", serde_json::json!({"decision": "go"}));
        let out = mock
            .run_agent_task(AgentTaskRequest {
                node: "plan".into(),
                loop_iteration: None,
                interrupted_visit: false,
                agent: "role:x".into(),
                prompt: "do it".into(),
                output_schema: None,
            })
            .await
            .unwrap();
        assert_eq!(out.0["decision"], "go");
        assert_eq!(mock.calls(), vec!["task:plan".to_string()]);
    }

    #[tokio::test]
    async fn mock_returns_scripted_decision_port() {
        let mock = MockExecutor::new().with_decision("router", "approve");
        let port = mock
            .run_decision(DecisionRequest {
                node: "router".into(),
                loop_iteration: None,
                interrupted_visit: false,
                agent: "role:x".into(),
                prompt: "p".into(),
                choices: vec!["approve".into(), "deny".into()],
            })
            .await
            .unwrap();
        assert_eq!(port.0, "approve");
    }
}
