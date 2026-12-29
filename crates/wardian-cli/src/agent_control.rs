//! Render live agent control responses after the desktop operation succeeds.
use crate::{control_error, errors::CliError, live};
use wardian_core::control::{ArchiveAdoptionNativeIdentity, ArchiveAdoptionRequest};

#[path = "archive_vacancy.rs"]
mod archive_vacancy;
pub(crate) use archive_vacancy::archive_vacancy;

/// Archive repair must bypass startup migrations, including when live control is unavailable.
pub(crate) fn dispatch_early(command: &crate::args::Command) -> Option<i32> {
    if let crate::args::Command::Agent(args) = command {
        use crate::args::AgentCommand;
        match &args.command {
            Some(AgentCommand::ArchiveVacancy(args)) => {
                return Some(crate::finish(archive_vacancy(args)))
            }
            Some(AgentCommand::PauseRecoveryStatus { agent_id }) => {
                return Some(crate::finish(
                    validate_output(args).and_then(|()| pause_recovery_status(agent_id)),
                ))
            }
            Some(AgentCommand::RecoverPause(recovery)) => {
                return Some(crate::finish(
                    validate_output(args).and_then(|()| recover_pause(recovery)),
                ))
            }
            _ => {}
        }
    }
    crate::early_commands::dispatch(command)
}

pub(crate) fn validate_output(args: &crate::args::AgentArgs) -> Result<(), CliError> {
    use crate::args::AgentCommand;

    crate::output::validate_options(&crate::render_options(args))?;
    if (args.field.is_some() || args.fields.is_some() || args.pretty || args.verbose)
        && !matches!(
            args.command,
            None | Some(
                AgentCommand::Show { .. }
                    | AgentCommand::List { .. }
                    | AgentCommand::Spawn { .. }
                    | AgentCommand::Clone { .. }
            )
        )
    {
        return Err(CliError::backend(
            crate::ExitCode::Generic,
            "invalid_arguments",
            "identity output flags apply only to agent show, list, spawn, and clone",
        ));
    }
    Ok(())
}

pub(crate) fn doctor(target: &str) -> Result<String, CliError> {
    let response = live::agent_doctor(target).map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

pub(crate) fn models(provider: &str, force_refresh: bool) -> Result<String, CliError> {
    let catalog = live::agent_models(provider, force_refresh).map_err(control_error)?;
    serde_json::to_string(&catalog)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

pub(crate) fn rename(target: &str, new_name: &str) -> Result<String, CliError> {
    let response = live::agent_rename(target, new_name).map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

pub(crate) fn update(
    target: &str,
    class: Option<&str>,
    workspace: Option<&str>,
    description: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Result<String, CliError> {
    let response = live::agent_update(
        target,
        class,
        workspace,
        description,
        model,
        reasoning_effort,
    )
    .map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

/// Only the live desktop may authorize and audit this mutation. Never fall back
/// to editing leases when the endpoint is unavailable or predates the command.
pub(crate) fn release_hold(args: &crate::args::ReleaseHoldArgs) -> Result<String, CliError> {
    let response = live::agent_release_hold(
        &args.target,
        &args.acquisition_id,
        args.operator_verified_exit,
    )
    .map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

pub(crate) fn pause_recovery_status(agent_id: &str) -> Result<String, CliError> {
    let agent_id = agent_id
        .parse()
        .map_err(|_| CliError::generic("Expected exact agent UUID"))?;
    pause_recovery(wardian_core::control::ControlRequest::AgentPauseRecoveryStatus { agent_id })
}

pub(crate) fn recover_pause(args: &crate::args::RecoverPauseArgs) -> Result<String, CliError> {
    let agent_id = args
        .agent_id
        .parse()
        .map_err(|_| CliError::generic("Expected exact agent UUID"))?;
    let old_host = args
        .old_host
        .parse()
        .map_err(|_| CliError::generic("Expected old host UUID"))?;
    pause_recovery(wardian_core::control::ControlRequest::AgentRecoverPause {
        agent_id,
        expected: wardian_core::agent_lifecycle_intent::UnboundPauseRecovery {
            revision: args.revision,
            old_host,
            runtime_generation: args.runtime_generation,
            stop_confirmed: false,
        },
        original_provider_session: args.original_provider_session.clone(),
        exit_evidence_ref: args.exit_evidence_ref.clone(),
        operator_verified_exit: args.operator_verified_exit,
        origin: live::require_current_message_origin().ok(),
    })
}

fn pause_recovery(request: wardian_core::control::ControlRequest) -> Result<String, CliError> {
    let response = live::pause_recovery(request).map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

/// Forward recorded approval to the desktop's archive authority without an offline fallback.
pub(crate) fn adopt_archive(args: &crate::args::AdoptArchiveArgs) -> Result<String, CliError> {
    let response = live::agent_adopt_archive(&args.target, archive_adoption_request(args))
        .map_err(control_error)?;
    serde_json::to_string(&response)
        .map(|json| format!("{json}\n"))
        .map_err(|error| CliError::generic(error.to_string()))
}

fn archive_adoption_request(args: &crate::args::AdoptArchiveArgs) -> ArchiveAdoptionRequest {
    ArchiveAdoptionRequest {
        authorization_id: args.authorization_id.clone(),
        conversation_id: args.conversation_id.clone(),
        provider_session: args.provider_session.clone(),
        source_path: args.source_path.clone(),
        start_offset: args.start_offset,
        end_offset: args.end_offset,
        native_identity: ArchiveAdoptionNativeIdentity {
            platform: args.native_platform.clone(),
            primary: args.native_primary,
            secondary: args.native_secondary,
        },
        approval_reference: args.approval_reference.clone(),
        approval_text: args.approval_text.clone(),
    }
}

pub(crate) fn restart(target: &str) -> Result<String, CliError> {
    live::agent_restart(target).map_err(control_error)?;
    Ok(format!(
        "{}\n",
        serde_json::to_string(&serde_json::json!({"schema":1,"ok":true,"target":target,"preserved":["agent","habitat","session_history"]}))
            .unwrap()
    ))
}

/// Start the desktop New Session lifecycle; do not substitute resume on failure.
pub(crate) fn new_session(target: &str) -> Result<String, CliError> {
    live::agent_new_session(target).map_err(control_error)?;
    Ok(format!(
        "{}\n",
        serde_json::to_string(&serde_json::json!({"schema":1,"ok":true,"target":target,"preserved":["agent","habitat","session_history"]}))
            .unwrap()
    ))
}

pub(crate) fn pause(target: &str) -> Result<String, CliError> {
    live::agent_pause(target).map_err(control_error)?;
    Ok(format!(
        "{}\n",
        serde_json::to_string(&serde_json::json!({"schema":1,"ok":true,"target":target})).unwrap()
    ))
}

pub(crate) fn resume(target: &str) -> Result<String, CliError> {
    live::agent_resume(target).map_err(control_error)?;
    Ok(format!(
        "{}\n",
        serde_json::to_string(&serde_json::json!({"schema":1,"ok":true,"target":target})).unwrap()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::{AgentCommand, Cli, Command};
    use clap::Parser;

    #[test]
    fn archive_adoption_arguments_preserve_exact_request_on_retry() {
        let cli = Cli::try_parse_from([
            "wardian",
            "agent",
            "adopt-archive",
            "coder-a1",
            "--authorization-id",
            "a5f6ad8a-0ac5-4ec2-99e0-b856663594a8",
            "--conversation-id",
            "conversation-1",
            "--provider-session",
            "89b85617-bcad-4d38-8329-67d3297d7c94",
            "--source-path",
            "/archive/session with spaces.jsonl",
            "--start-offset",
            "123",
            "--end-offset",
            "456",
            "--native-platform",
            "unix",
            "--native-primary",
            "18446744073709551615",
            "--native-secondary",
            "17",
            "--approval-reference",
            "recorded-user-approval-1",
            "--approval-text",
            "I approve exactly this range.\nKeep this text verbatim.",
        ])
        .unwrap();
        let Command::Agent(args) = cli.command else {
            panic!("expected agent command")
        };
        let Some(AgentCommand::AdoptArchive(args)) = args.command else {
            panic!("expected archive adoption")
        };
        let request = archive_adoption_request(&args);
        let expected = serde_json::json!({
            "authorization_id": "a5f6ad8a-0ac5-4ec2-99e0-b856663594a8",
            "conversation_id": "conversation-1",
            "provider_session": "89b85617-bcad-4d38-8329-67d3297d7c94",
            "source_path": "/archive/session with spaces.jsonl", "start_offset": 123, "end_offset": 456,
            "native_identity": {"platform": "unix", "primary": u64::MAX, "secondary": 17},
            "approval_reference": "recorded-user-approval-1",
            "approval_text": "I approve exactly this range.\nKeep this text verbatim."
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), expected);
        assert_eq!(archive_adoption_request(&args), request);
        assert_eq!(
            serde_json::from_value::<ArchiveAdoptionRequest>(expected).unwrap(),
            request
        );
    }
}
