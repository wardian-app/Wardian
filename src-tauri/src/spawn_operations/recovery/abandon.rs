//! No provider work is started for abandonment. Preserve every provider artifact.
use super::{agent_occupied, evidence_unavailable, saved_unverified};
use crate::state::{terminal_session::TerminalBrokerError, AppState};
use crate::utils::codex_home;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use wardian_core::agent_spawn::recovery::{
    abandon::{self, Admission, Plan, Receipt, Request},
    Blocker,
};
use wardian_core::models::AgentConfig;

pub(crate) async fn abandon_spawn(state: &AppState, request: Request) -> Result<Receipt, Blocker> {
    abandon_with(state, request, |home, plan| {
        use crate::utils::process::{check_codex_process_absence, CodexProcessEvidence};
        check_codex_process_absence(
            &plan.spawn.operation.agent_id,
            plan.spawn.provider_session_id.as_deref(),
            plan.recorded_pid,
        )
        .map_err(|evidence| match evidence {
            CodexProcessEvidence::Present => agent_occupied(),
            CodexProcessEvidence::Unavailable => Blocker::new(
                "spawn_abandon_process_unverified",
                "Codex process identity or exit could not be verified.",
            ),
        })?;
        check_provider_authorities(home, plan)
    })
    .await
}

/// Resolve only the storage authority that this attempt captured. A changed
/// desktop CODEX_HOME cannot stand in for it after an app restart.
fn check_provider_authorities(home: &Path, plan: &Plan) -> Result<(), Blocker> {
    let Some(native) = plan.spawn.provider_session_id.as_deref() else {
        // Admission already verified the exclusive-startup pre-effect witness.
        return Ok(());
    };
    let upstream = captured_upstream(home, &plan.launch_context)?;
    check_provider_home(&upstream, None, native)?;
    let agent_id = &plan.spawn.operation.agent_id;
    if let Some(projected) =
        codex_home::resolve_prepared_profile(home, agent_id).map_err(|_| unverified())?
    {
        if projected != upstream {
            check_provider_home(&projected, Some(&upstream), native)?;
        }
    }
    Ok(())
}

/// Read only the original storage authority, without selecting today's CODEX_HOME.
pub(super) fn captured_upstream(home: &Path, context: &str) -> Result<PathBuf, Blocker> {
    captured_upstream_authority(home, context).map(|authority| authority.path)
}

pub(super) fn captured_upstream_authority(
    home: &Path,
    context: &str,
) -> Result<codex_home::UpstreamHome, Blocker> {
    #[derive(Deserialize)]
    struct StorageAuthority {
        wardian_home: std::path::PathBuf,
        upstream: codex_home::UpstreamHome,
    }
    let authority: StorageAuthority = serde_json::from_str(context).map_err(|_| unverified())?;
    if authority.wardian_home != fs::canonicalize(home).map_err(|_| unverified())?
        || !authority.upstream.path.is_absolute()
    {
        return Err(unverified());
    }
    let upstream_metadata =
        fs::symlink_metadata(&authority.upstream.path).map_err(|_| unverified())?;
    if crate::utils::fs::is_directory_link(&upstream_metadata) {
        return Err(unverified());
    }
    let upstream = fs::canonicalize(&authority.upstream.path).map_err(|_| unverified())?;
    if authority.upstream.explicit && upstream != authority.upstream.path {
        return Err(unverified());
    }
    Ok(codex_home::UpstreamHome {
        path: upstream,
        explicit: authority.upstream.explicit,
    })
}

async fn abandon_with(
    state: &AppState,
    request: Request,
    verify: impl FnOnce(&Path, &Plan) -> Result<(), Blocker> + Send + 'static,
) -> Result<Receipt, Blocker> {
    let expected = request.clone();
    let plan = match tokio::task::spawn_blocking(move || abandon::admit(&expected))
        .await
        .map_err(|_| evidence_unavailable())??
    {
        Admission::Committed(receipt) => return Ok(receipt),
        Admission::Pending(plan) => plan,
    };
    if !state
        .agent_roster_restored
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(Blocker::new(
            "spawn_recovery_roster_unavailable",
            "The current app has not completed roster restoration.",
        ));
    }
    let id = plan.spawn.operation.agent_id.clone();
    let native = request.expected_provider_session.clone();
    let home = crate::utils::fs::get_wardian_home().ok_or_else(evidence_unavailable)?;
    let agent_name = plan.spawn.operation.agent_name.clone();
    let lease = tokio::task::spawn_blocking({
        let id = id.clone();
        let native = native.clone();
        move || {
            crate::commands::agent::acquire_agent_lifecycle_transition_lease_for_identity(
                &id,
                &agent_name,
                "codex",
                native.as_deref().unwrap_or_default(),
                "spawn-abandon",
            )
        }
    })
    .await
    .map_err(|_| evidence_unavailable())?
    .map_err(|_| {
        Blocker::new(
            "spawn_recovery_lease_conflict",
            "The exact Codex session is still owned by another operation.",
        )
    })?;
    let lifecycle = state.lock_agent_lifecycle(&id).await;
    crate::manager::codex_stop::await_quiescent(&home, &id)
        .await
        .map_err(|_| agent_occupied())?;
    let roster = crate::manager::roster_io::acquire_roster_barrier()
        .await
        .map_err(|_| evidence_unavailable())?;
    {
        let agents = state.agents.lock().await;
        if agents.contains_key(&id) {
            return Err(agent_occupied());
        }
        for agent in agents.values() {
            let config = agent.config.lock().map_err(|_| evidence_unavailable())?;
            if config
                .session_name
                .eq_ignore_ascii_case(&plan.spawn.operation.agent_name)
                || uses_native(&config, native.as_deref())
            {
                return Err(agent_occupied());
            }
        }
    }
    if state
        .native_delivery
        .has_agent_owner(&id)
        .await
        .map_err(|_| evidence_unavailable())?
    {
        return Err(agent_occupied());
    }
    match state.terminal_sessions.broker_state(&id).await {
        Err(TerminalBrokerError::SessionNotFound) => {}
        Ok(_) => return Err(agent_occupied()),
        Err(_) => return Err(evidence_unavailable()),
    }
    tokio::task::spawn_blocking(move || {
        let _lifecycle = lifecycle;
        if let Admission::Committed(receipt) = abandon::admit(&request)? {
            return Ok(receipt);
        }
        if roster
            .has_pending_replacement_for(&id)
            .map_err(|_| evidence_unavailable())?
        {
            return Err(agent_occupied());
        }
        let roster_path = home.join("settings/state.json");
        let mut saved: Vec<serde_json::Value> = match fs::read(&roster_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| saved_unverified())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err(saved_unverified()),
        };
        let mut removed = None;
        for (index, value) in saved.iter().enumerate() {
            let config = AgentConfig::deserialize(value).map_err(|_| saved_unverified())?;
            if config.session_id == id {
                if removed.is_some()
                    || config.session_name != plan.spawn.operation.agent_name
                    || config.agent_class != plan.spawn.operation.class
                    || config.provider != "codex"
                    || plan
                        .spawn
                        .prepared_workspace
                        .as_ref()
                        .is_some_and(|workspace| workspace != &config.folder)
                    || [
                        config.resume_session.as_deref(),
                        config.fresh_provider_session_id.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| !value.is_empty() && Some(value) != native.as_deref())
                {
                    return Err(saved_unverified());
                }
                removed = Some(index);
            } else if config
                .session_name
                .eq_ignore_ascii_case(&plan.spawn.operation.agent_name)
                || uses_native(&config, native.as_deref())
            {
                return Err(agent_occupied());
            }
        }
        let _preparation = codex_home::acquire_preparation(&home, &id).map_err(|_| unverified())?;
        verify(&home, &plan)?;
        abandon::commit(&request, &plan, &lease, move || {
            if let Some(index) = removed {
                saved.remove(index);
                wardian_core::conversations::write_json_atomic(&roster_path, &saved)
                    .map_err(|_| saved_unverified())?;
            }
            Ok(())
        })
    })
    .await
    .map_err(|_| evidence_unavailable())?
}

fn uses_native(config: &AgentConfig, native: Option<&str>) -> bool {
    config.provider == "codex"
        && native.is_some_and(|native| {
            config.resume_session.as_deref() == Some(native)
                || config.fresh_provider_session_id.as_deref() == Some(native)
        })
}

fn unverified() -> Blocker {
    Blocker::new(
        "spawn_abandon_provider_unverified",
        "Codex session storage could not be checked completely. The name remains reserved.",
    )
}

// Active rollouts are partitioned by date. Archives are flat. Do not use the
// ordinary best-effort lookup here: IO errors and unreadable indexes are unknown.
fn check_provider_home(
    home: &Path,
    upstream: Option<&Path>,
    native_id: &str,
) -> Result<(), Blocker> {
    let mut remaining = 100_000;
    check_thread_databases(home, native_id, &mut remaining)?;
    for (name, depth) in [("sessions", 3), ("archived_sessions", 0)] {
        let root = home.join(name);
        // Projection links are expected. Only skip a link to the exact,
        // already-inspected corresponding namespace. Local trees still count.
        let shared = match (upstream, fs::symlink_metadata(&root)) {
            (Some(upstream), Ok(metadata)) if crate::utils::fs::is_directory_link(&metadata) => {
                if !crate::utils::fs::projected_link_matches_target(&root, &upstream.join(name)) {
                    return Err(unverified());
                }
                true
            }
            _ => false,
        };
        if !shared {
            scan_rollouts(&root, depth, native_id, &mut remaining)?;
        }
        if upstream.is_some() {
            // An interrupted link migration can still retain the local tree.
            let backup = home.join(format!(".{name}.wardian-migration"));
            scan_rollouts(&backup, depth, native_id, &mut remaining)?;
        }
    }
    check_session_index(&home.join("session_index.jsonl"), native_id)
}

pub(super) fn verify_no_index_evidence(
    home: &Path,
    native_id: &str,
    remaining: &mut usize,
) -> Result<(), Blocker> {
    check_thread_databases(home, native_id, remaining)?;
    check_session_index(&home.join("session_index.jsonl"), native_id)
}

fn check_thread_databases(
    home: &Path,
    native_id: &str,
    remaining: &mut usize,
) -> Result<(), Blocker> {
    let entries = read_dir(home)?.ok_or_else(unverified)?;
    for entry in entries {
        let entry = entry.map_err(|_| unverified())?;
        consume(remaining)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("state_") {
            if name.ends_with(".sqlite") {
                check_thread_database(&entry.path(), native_id)?;
            } else if let Some(database) = name
                .strip_suffix("-wal")
                .or_else(|| name.strip_suffix("-shm"))
                .filter(|name| name.ends_with(".sqlite"))
            {
                require_file(&entry.path())?.ok_or_else(unverified)?;
                require_file(&home.join(database))?.ok_or_else(unverified)?;
            }
        }
    }
    Ok(())
}

fn read_dir(path: &Path) -> Result<Option<fs::ReadDir>, Blocker> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !crate::utils::fs::is_directory_link(&metadata) => {
            fs::read_dir(path).map(Some).map_err(|_| unverified())
        }
        Ok(_) => Err(unverified()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(unverified()),
    }
}

fn consume(remaining: &mut usize) -> Result<(), Blocker> {
    *remaining = remaining.checked_sub(1).ok_or_else(unverified)?;
    Ok(())
}

fn scan_rollouts(
    path: &Path,
    directories: usize,
    native_id: &str,
    remaining: &mut usize,
) -> Result<(), Blocker> {
    visit_rollouts(path, directories, remaining, &mut |path, _| {
        if rollout_name_claims_identity(path, native_id) {
            return Err(abandon::provider_effect());
        }
        Ok(false)
    })
    .map(drop)
}

pub(super) fn rollout_name_claims_identity(path: &Path, native_id: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("rollout-")?.strip_suffix(".jsonl"))
        .and_then(|stem| stem.split('_').next())
        .and_then(|name| name.get(name.len().checked_sub(native_id.len())?..))
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(native_id))
}

/// Find positive rollout evidence in the validated live projection. Nested
/// links are never followed. The ordinary reader verifies the filename and header.
pub(super) fn find_qualified_rollout(
    profile: &Path,
    upstream: &Path,
    native_id: &str,
    budget: &mut usize,
    mut qualifies: impl FnMut(File) -> bool,
) -> Result<bool, Blocker> {
    for (name, depth) in [("sessions", 3), ("archived_sessions", 0)] {
        let mut root = profile.join(name);
        if fs::symlink_metadata(&root)
            .is_ok_and(|metadata| crate::utils::fs::is_directory_link(&metadata))
        {
            let target = upstream.join(name);
            if !crate::utils::fs::projected_link_matches_target(&root, &target) {
                return Err(unverified());
            }
            root = target;
        }
        if visit_rollouts(&root, depth, budget, &mut |path, metadata| {
            Ok(metadata.is_file()
                && !crate::utils::fs::is_directory_link(metadata)
                && crate::manager::codex::open_matching_codex_rollout(path, native_id)
                    .is_some_and(&mut qualifies))
        })? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn visit_rollouts(
    path: &Path,
    directories: usize,
    budget: &mut usize,
    visit: &mut impl FnMut(&Path, &fs::Metadata) -> Result<bool, Blocker>,
) -> Result<bool, Blocker> {
    let Some(entries) = read_dir(path)? else {
        return Ok(false);
    };
    for entry in entries {
        consume(budget)?;
        let path = entry.map_err(|_| unverified())?.path();
        let metadata = fs::symlink_metadata(&path).map_err(|_| unverified())?;
        if visit(&path, &metadata)? {
            return Ok(true);
        }
        if crate::utils::fs::is_directory_link(&metadata) || (metadata.is_dir() && directories == 0)
        {
            return Err(unverified());
        }
        if metadata.is_dir() && visit_rollouts(&path, directories - 1, budget, visit)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_thread_database(path: &Path, native_id: &str) -> Result<(), Blocker> {
    require_file(path)?.ok_or_else(unverified)?;
    let database = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| unverified())?;
    database
        .busy_timeout(std::time::Duration::from_millis(250))
        .map_err(|_| unverified())?;
    let found: bool = database
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 COLLATE NOCASE)",
            [native_id],
            |row| row.get(0),
        )
        .map_err(|_| unverified())?;
    if found {
        Err(abandon::provider_effect())
    } else {
        Ok(())
    }
}

fn check_session_index(path: &Path, native_id: &str) -> Result<(), Blocker> {
    if require_file(path)?.is_none() {
        return Ok(());
    }
    let mut index = File::open(path).map_err(|_| unverified())?;
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    (&mut index)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unverified())?;
    if bytes.len() as u64 > LIMIT {
        return Err(unverified());
    }
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let row: serde_json::Value = serde_json::from_slice(line).map_err(|_| unverified())?;
        if row["id"]
            .as_str()
            .ok_or_else(unverified)?
            .eq_ignore_ascii_case(native_id)
        {
            return Err(abandon::provider_effect());
        }
    }
    Ok(())
}

fn require_file(path: &Path) -> Result<Option<fs::Metadata>, Blocker> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !crate::utils::fs::is_directory_link(&metadata) => {
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(unverified()),
    }
}

#[cfg(test)]
mod tests;
