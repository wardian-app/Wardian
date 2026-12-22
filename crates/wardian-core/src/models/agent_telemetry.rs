/// Native evidence for the current terminal incarnation. Never a launch preference.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ObservedModel {
    pub model: String,
    pub source: ModelSource,
    pub provider: String,
    pub provider_session_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    Selected,
    LastTurn,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentTelemetry {
    pub session_id: String,
    pub runtime_generation: Option<u64>,
    pub observed_model: Option<ObservedModel>,
    pub cpu_usage: f32,
    pub memory_mb: f64,
    pub uptime_seconds: u64,
    pub query_count: usize,
    pub init_timestamp: Option<String>,
    pub last_query_timestamp: Option<String>,
    pub current_status: String,
    pub log_path: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_telemetry_serializes() {
        let telemetry = AgentTelemetry {
            session_id: "abc".into(),
            runtime_generation: None,
            observed_model: None,
            cpu_usage: 15.5,
            memory_mb: 256.3,
            uptime_seconds: 3600,
            query_count: 42,
            init_timestamp: Some("2026-01-01T00:00:00Z".into()),
            last_query_timestamp: Some("2026-01-02T00:00:00Z".into()),
            current_status: "Idle".into(),
            log_path: None,
        };
        let json = serde_json::to_string(&telemetry).unwrap();
        assert!(json.contains("\"session_id\":\"abc\""));
        assert!(json.contains("\"query_count\":42"));
        assert!(json.contains("\"last_query_timestamp\":\"2026-01-02T00:00:00Z\""));
    }
}
