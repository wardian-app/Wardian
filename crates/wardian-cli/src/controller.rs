//! Explicit local-owner grant management; never issues credentials during startup.
use crate::errors::CliError;
use clap::{Args, Subcommand};
use std::io::Read;
use std::path::{Path, PathBuf};
use wardian_core::agent_lifecycle_intent::ExpectedActiveLifecycle;
use wardian_core::controllers::{AutomationGrant, ControllerScope, ControllerStore};

#[derive(Debug, Args)]
pub struct ControllerArgs {
    #[command(subcommand)]
    pub command: ControllerCommand,
}
#[derive(Debug, Subcommand)]
pub enum ControllerCommand {
    /// Issue a named capability grant and print its bearer token exactly once.
    Create {
        #[arg(long)]
        name: String,
        /// Exact canonical HTTPS protected resource URI, e.g. https://bridge.example/mcp.
        #[arg(long)]
        resource: String,
        /// Exact selected agent UUID; repeat to select multiple agents.
        #[arg(long = "agent", required = true)]
        agent_ids: Vec<String>,
        /// Explicit permission, e.g. agents:read or tasks:submit; repeat as needed.
        #[arg(long = "scope", required = true)]
        scopes: Vec<ControllerScope>,
        /// Absolute RFC3339 expiry. Omitting it creates a grant valid until revoked.
        #[arg(long)]
        expires_at: Option<String>,
    },
    /// Issue an expiring credential for the local owner's roster-proof command.
    CreateOwnerRosterProof {
        #[arg(long)]
        name: String,
        /// Absolute RFC3339 expiration time.
        #[arg(long)]
        expires_at: String,
    },
    /// Explicitly grant permissions for one exact registered task.
    CreateAutomationGrant(AutomationGrantArgs),
    /// Launch an owner-pinned registered task using a local controller credential.
    AutomationLaunch { request_file: PathBuf },
    /// Read the exact original launch receipt without reissuing it.
    AutomationLookup { request_file: PathBuf },
    /// List public grant identities and policy, never credentials or digests.
    List,
    /// Immediately deny future operations with this controller's credential.
    Revoke { id: String },
    /// Verify WARDIAN_CONTROLLER_TOKEN for a resource and emit secret-free policy.
    Verify {
        #[arg(long)]
        resource: String,
    },
}

#[derive(Debug, Args)]
pub struct AutomationGrantArgs {
    #[arg(long)]
    name: String,
    #[arg(long)]
    agent: String,
    #[arg(long)]
    workflow: String,
    #[arg(long)]
    version: String,
    #[arg(long)]
    node: String,
    #[arg(long)]
    workspace: PathBuf,
    /// Owner-observed registration selected for this credential.
    #[arg(long)]
    registration_file: PathBuf,
    #[arg(long = "scope", required = true)]
    scopes: Vec<ControllerScope>,
    #[arg(long)]
    expires_at: String,
}

pub fn handle(args: &ControllerArgs) -> Result<String, CliError> {
    // This is an owner terminal workflow, not a managed-agent capability.
    if !matches!(args.command, ControllerCommand::Verify { .. })
        && std::env::var("WARDIAN_SESSION_ID").is_ok_and(|value| !value.trim().is_empty())
    {
        return Err(CliError::generic("controller grants must be managed from a local owner terminal outside an agent session"));
    }
    let token = || {
        std::env::var("WARDIAN_CONTROLLER_TOKEN")
            .map(wardian_core::control::ControllerSecret::new)
            .map_err(|_| CliError::generic("WARDIAN_CONTROLLER_TOKEN is required"))
    };
    let request = match &args.command {
        ControllerCommand::AutomationLaunch { request_file } => Some(
            wardian_core::control::ControlRequest::ControllerAutomationLaunch {
                token: token()?,
                request: Box::new(read_automation_request(request_file)?),
            },
        ),
        ControllerCommand::AutomationLookup { request_file } => Some(
            wardian_core::control::ControlRequest::ControllerAutomationLookup {
                token: token()?,
                request: Box::new(read_automation_request(request_file)?),
            },
        ),
        _ => None,
    };
    if let Some(request) = request {
        let receipt = crate::live::controller_automation(request)
            .map_err(|error| CliError::generic(error.to_string()))?;
        return serde_json::to_string_pretty(&receipt)
            .map(|body| format!("{body}\n"))
            .map_err(|error| CliError::generic(error.to_string()));
    }
    let store = ControllerStore::current().map_err(|e| CliError::generic(e.to_string()))?;
    handle_store(args, &store)
}
fn read_automation_request<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, CliError> {
    const MAX_REQUEST: u64 = 64 * 1024;
    if !path.is_file() {
        return Err(CliError::generic(
            "Automation request must be a regular file",
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|_| CliError::generic("Automation request file could not be opened"))?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(CliError::generic(
            "Automation request must be a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_REQUEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CliError::generic("Automation request could not be read"))?;
    if bytes.len() as u64 > MAX_REQUEST {
        return Err(CliError::generic(
            "Automation request exceeds the size limit",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| CliError::generic("Invalid automation request JSON"))
}

fn handle_store(args: &ControllerArgs, store: &ControllerStore) -> Result<String, CliError> {
    let value = match &args.command {
        ControllerCommand::Create {
            name,
            resource,
            agent_ids,
            scopes,
            expires_at,
        } => {
            let expiry = expires_at
                .as_deref()
                .map(chrono::DateTime::parse_from_rfc3339)
                .transpose()
                .map_err(|_| CliError::generic("--expires-at must be RFC3339"))?
                .map(|time| time.timestamp());
            let issued = store
                .create(name, resource, agent_ids.clone(), scopes.clone(), expiry)
                .map_err(|e| CliError::generic(e.to_string()))?;
            serde_json::json!({"controller": issued.principal, "token": issued.token})
        }
        ControllerCommand::CreateOwnerRosterProof { name, expires_at } => {
            let expiry = chrono::DateTime::parse_from_rfc3339(expires_at)
                .map_err(|_| CliError::generic("--expires-at must be RFC3339"))?
                .timestamp();
            let issued = store
                .create_owner_roster_proof(name, expiry)
                .map_err(|error| CliError::generic(error.to_string()))?;
            serde_json::json!({"controller": issued.principal, "token": issued.token})
        }
        ControllerCommand::CreateAutomationGrant(args) => {
            let expiry = chrono::DateTime::parse_from_rfc3339(&args.expires_at)
                .map_err(|_| CliError::generic("--expires-at must be RFC3339"))?
                .timestamp();
            let workspace = args
                .workspace
                .canonicalize()
                .ok()
                .filter(|path| path.is_dir())
                .ok_or_else(|| CliError::generic("Owner workspace is unavailable"))?;
            let active_lifecycle = if args.scopes.contains(&ControllerScope::AutomationLaunch) {
                let path = wardian_core::paths::state_db_path()
                    .ok_or_else(|| CliError::generic("Owner lifecycle store is unavailable"))?;
                Some(
                    ExpectedActiveLifecycle::observe(&path, &args.agent)
                        .map_err(|error| CliError::generic(error.to_string()))?,
                )
            } else {
                None
            };
            let grant = AutomationGrant {
                workflow_id: args.workflow.clone(),
                workflow_version: args.version.clone(),
                node_id: args.node.clone(),
                workspace,
                registration: read_automation_request(&args.registration_file)?,
                active_lifecycle,
            };
            wardian_core::automation::registered_launch::load(&grant).map_err(CliError::generic)?;
            let issued = store
                .create_automation_grant(
                    &args.name,
                    args.agent.clone(),
                    grant,
                    args.scopes.clone(),
                    expiry,
                )
                .map_err(|error| CliError::generic(error.to_string()))?;
            serde_json::json!({
                "controller": issued.principal,
                "token": issued.token,
                "active_lifecycle": active_lifecycle,
            })
        }
        ControllerCommand::AutomationLaunch { .. } | ControllerCommand::AutomationLookup { .. } => {
            return Err(CliError::generic(
                "Controller automation requires the live desktop owner",
            ));
        }
        ControllerCommand::List => {
            serde_json::json!({"controllers": store.list().map_err(|e| CliError::generic(e.to_string()))?})
        }
        ControllerCommand::Revoke { id } => {
            serde_json::json!({"controller": store.revoke(id).map_err(|e| CliError::generic(e.to_string()))?})
        }
        ControllerCommand::Verify { resource } => {
            let token = std::env::var("WARDIAN_CONTROLLER_TOKEN")
                .map_err(|_| CliError::generic("WARDIAN_CONTROLLER_TOKEN is required"))?;
            serde_json::to_value(
                store
                    .authenticate_token_for_resource(&token, resource)
                    .map_err(|e| CliError::generic(e.to_string()))?,
            )
            .map_err(|e| CliError::generic(e.to_string()))?
        }
    };
    serde_json::to_string_pretty(&value)
        .map(|body| format!("{body}\n"))
        .map_err(|e| CliError::generic(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[test]
    fn explicit_cli_requires_targets_and_known_scopes() {
        assert!(crate::args::Cli::try_parse_from([
            "wardian",
            "controller",
            "create",
            "--name",
            "demo"
        ])
        .is_err());
        assert!(crate::args::Cli::try_parse_from([
            "wardian",
            "controller",
            "create",
            "--name",
            "demo",
            "--resource",
            "https://bridge.example/mcp",
            "--agent",
            "00000000-0000-0000-0000-000000000001",
            "--scope",
            "*"
        ])
        .is_err());
        assert!(crate::args::Cli::try_parse_from([
            "wardian",
            "controller",
            "create",
            "--name",
            "demo",
            "--resource",
            "https://bridge.example/mcp",
            "--agent",
            "00000000-0000-0000-0000-000000000001",
            "--scope",
            "agents:read"
        ])
        .is_ok());
    }
    #[test]
    fn local_fixture_issuance_list_and_revoke() {
        let temp = tempfile::tempdir().unwrap();
        let store = ControllerStore::at(temp.path());
        let args = ControllerArgs {
            command: ControllerCommand::Create {
                name: "test-only".into(),
                resource: "https://bridge.example/mcp".into(),
                agent_ids: vec!["00000000-0000-0000-0000-000000000001".into()],
                scopes: vec![ControllerScope::AgentsRead],
                expires_at: None,
            },
        };
        let issued: serde_json::Value =
            serde_json::from_str(&handle_store(&args, &store).unwrap()).unwrap();
        let token = issued["token"].as_str().unwrap();
        let id = issued["controller"]["id"].as_str().unwrap();
        assert!(store.authenticate_token(token).is_ok());
        let listed = handle_store(
            &ControllerArgs {
                command: ControllerCommand::List,
            },
            &store,
        )
        .unwrap();
        assert!(!listed.contains(token));
        assert!(!listed.contains("token_sha256"));
        handle_store(
            &ControllerArgs {
                command: ControllerCommand::Revoke { id: id.into() },
            },
            &store,
        )
        .unwrap();
        assert!(store.authenticate_token(token).is_err());
    }
    #[test]
    fn verify_reads_environment_and_never_returns_bearer() {
        let _guard = crate::test_support::test_env_lock();
        let temp = tempfile::tempdir().unwrap();
        let store = ControllerStore::at(temp.path());
        let issued = store
            .create(
                "test-only",
                "https://bridge.example/mcp",
                vec!["00000000-0000-0000-0000-000000000001".into()],
                vec![ControllerScope::AgentsRead],
                None,
            )
            .unwrap();
        let previous = std::env::var_os("WARDIAN_CONTROLLER_TOKEN");
        std::env::set_var("WARDIAN_CONTROLLER_TOKEN", &issued.token);
        let verified = handle_store(
            &ControllerArgs {
                command: ControllerCommand::Verify {
                    resource: "https://bridge.example/mcp".into(),
                },
            },
            &store,
        );
        let rejected = handle_store(
            &ControllerArgs {
                command: ControllerCommand::Verify {
                    resource: "https://other.example/mcp".into(),
                },
            },
            &store,
        );
        match previous {
            Some(value) => std::env::set_var("WARDIAN_CONTROLLER_TOKEN", value),
            None => std::env::remove_var("WARDIAN_CONTROLLER_TOKEN"),
        }
        let verified = verified.unwrap();
        assert!(verified.contains(&issued.principal.id));
        assert!(!verified.contains(&issued.token));
        assert!(!verified.contains("token_sha256"));
        assert!(rejected.is_err());
    }
}
