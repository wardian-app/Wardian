//! Verify that the originally materialized Codex rollout is still the only
//! artifact for this exact native identity.
use super::{abandon, evidence_unavailable};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use wardian_core::agent_spawn::recovery::{bootstrap::Artifact, Blocker};

const MAX_BYTES: usize = 8192;
const MAX_ENTRIES: usize = 25_000;

pub(super) struct Authorities {
    pub profile: std::path::PathBuf,
    pub upstream: crate::utils::codex_home::UpstreamHome,
}

impl Authorities {
    pub(super) fn resolve(
        home: &Path,
        agent_id: &str,
        launch_context: &str,
    ) -> Result<Self, Blocker> {
        let upstream = abandon::captured_upstream_authority(home, launch_context)?;
        let profile = crate::utils::codex_home::resolve_managed_home(home, agent_id)
            .map_err(|_| evidence_unavailable())?;
        Ok(Self { profile, upstream })
    }
}

pub(super) fn artifact(
    authorities: &Authorities,
    workspace: &Path,
    native_id: &str,
) -> Result<Artifact, Blocker> {
    let profile = &authorities.profile;
    let upstream = &authorities.upstream.path;
    let projected_sessions = profile.join("sessions");
    let shared_sessions = std::fs::symlink_metadata(&projected_sessions)
        .is_ok_and(|metadata| crate::utils::fs::is_directory_link(&metadata));
    let physical_sessions = if shared_sessions {
        upstream.join("sessions")
    } else {
        projected_sessions
    };
    let initial_root =
        crate::utils::codex_home::directory_identity(&physical_sessions).map_err(|_| unproved())?;
    let mut found = None;
    let mut budget = MAX_ENTRIES;
    for (authority, source) in [
        (upstream.as_path(), None),
        (profile.as_path(), Some(upstream.as_path())),
    ] {
        abandon::verify_no_index_evidence(authority, native_id, &mut budget)?;
        for (name, depth) in [("sessions", 3), ("archived_sessions", 0)] {
            let path = authority.join(name);
            if let Some(source) = source {
                if std::fs::symlink_metadata(&path)
                    .is_ok_and(|metadata| crate::utils::fs::is_directory_link(&metadata))
                {
                    if !crate::utils::fs::projected_link_matches_target(&path, &source.join(name)) {
                        return Err(unproved());
                    }
                } else {
                    scan(
                        &path,
                        depth,
                        workspace,
                        native_id,
                        path == physical_sessions,
                        &mut budget,
                        &mut found,
                    )?;
                }
                let backup = authority.join(format!(".{name}.wardian-migration"));
                scan(
                    &backup,
                    depth,
                    workspace,
                    native_id,
                    false,
                    &mut budget,
                    &mut found,
                )?;
            } else {
                scan(
                    &path,
                    depth,
                    workspace,
                    native_id,
                    path == physical_sessions,
                    &mut budget,
                    &mut found,
                )?;
            }
        }
    }
    let (path, observed) = found.ok_or_else(unproved)?;
    if crate::utils::codex_home::directory_identity(&physical_sessions).ok() != Some(initial_root) {
        return Err(unproved());
    }
    let file =
        crate::utils::codex_home::open_exact_bootstrap_rollout(&path).map_err(|_| unproved())?;
    let reopened = read_meta_only(file, workspace, native_id, observed.relative_path.clone())
        .ok_or_else(unproved)?;
    if reopened != observed {
        return Err(unproved());
    }
    Ok(reopened)
}

fn scan(
    root: &Path,
    depth: usize,
    workspace: &Path,
    native_id: &str,
    is_original_tree: bool,
    budget: &mut usize,
    found: &mut Option<(std::path::PathBuf, Artifact)>,
) -> Result<(), Blocker> {
    abandon::visit_rollouts(root, depth, budget, &mut |path, metadata| {
        if !abandon::rollout_name_claims_identity(path, native_id) {
            return Ok(false);
        }
        if !is_original_tree
            || found.is_some()
            || !metadata.is_file()
            || crate::utils::fs::is_directory_link(metadata)
        {
            return Err(unproved());
        }
        let file =
            crate::utils::codex_home::open_exact_bootstrap_rollout(path).map_err(|_| unproved())?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| unproved())?
            .to_str()
            .ok_or_else(unproved)?;
        let relative_path = format!("sessions/{}", relative.replace('\\', "/"));
        let artifact =
            read_meta_only(file, workspace, native_id, relative_path).ok_or_else(unproved)?;
        *found = Some((path.to_owned(), artifact));
        Ok(false)
    })?;
    Ok(())
}

fn read_meta_only(
    mut file: File,
    workspace: &Path,
    native_id: &str,
    relative_path: String,
) -> Option<Artifact> {
    let file_identity = crate::utils::codex_home::bootstrap_file_identity(&file).ok()?;
    let mut bytes = Vec::new();
    (&mut file)
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if crate::utils::codex_home::bootstrap_file_identity(&file).ok()? != file_identity {
        return None;
    }
    let line = bytes.strip_suffix(b"\n")?;
    if bytes.len() > MAX_BYTES || line.contains(&b'\n') {
        return None;
    }
    let row = serde_json::from_slice::<serde_json::Value>(line).ok()?;
    let payload = row.get("payload")?;
    if row.get("type")?.as_str()? != "session_meta"
        || payload.get("id")?.as_str()? != native_id
        || payload.get("session_id")?.as_str()? != native_id
        || payload.get("originator")?.as_str()? != "Wardian"
        || payload.get("source")?.as_str()? != "vscode"
        || Path::new(payload.get("cwd")?.as_str()?) != workspace
    {
        return None;
    }
    Some(Artifact {
        native_id: native_id.to_owned(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        bytes: u32::try_from(bytes.len()).ok()?,
        file_identity,
        relative_path,
    })
}

fn unproved() -> Blocker {
    Blocker::new(
        "spawn_recovery_bootstrap_unverified",
        "The original projection does not prove exactly one unconsumed Codex rollout.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_matching_header_cannot_hide_an_appended_turn_or_a_replaced_file() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path();
        let native = uuid::Uuid::new_v4().to_string();
        let name = format!("rollout-2026-01-01T00-00-00-{native}.jsonl");
        let path = workspace.join(name);
        let meta = serde_json::json!({
            "type": "session_meta",
            "payload": {
                "id": native,
                "session_id": native,
                "originator": "Wardian",
                "source": "vscode",
                "cwd": workspace,
            }
        });
        let original_bytes = format!("{meta}\n");
        std::fs::write(&path, &original_bytes).unwrap();

        let read = |path: &Path| {
            read_meta_only(
                crate::utils::codex_home::open_exact_bootstrap_rollout(path).unwrap(),
                workspace,
                &native,
                format!("sessions/2026/01/01/rollout-2026-01-01T00-00-00-{native}.jsonl"),
            )
        };
        let original = read(&path).unwrap();
        std::fs::write(
            &path,
            format!("{original_bytes}{{\"type\":\"event_msg\"}}\n"),
        )
        .unwrap();
        assert!(read(&path).is_none());

        std::fs::write(&path, &original_bytes).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        file.set_modified(time + std::time::Duration::from_secs(2))
            .unwrap();
        drop(file);
        let rewritten = read(&path).unwrap();
        assert_eq!(rewritten.sha256, original.sha256);
        assert_ne!(rewritten.file_identity, original.file_identity);

        // Keep the first file alive across creation of the new one, so the
        // filesystem cannot immediately reuse its original file identity.
        std::fs::rename(&path, workspace.join("former-rollout")).unwrap();
        std::fs::write(&path, &original_bytes).unwrap();
        let replacement = read(&path).unwrap();
        assert_eq!(replacement.sha256, original.sha256);
        assert_ne!(replacement.file_identity, rewritten.file_identity);
    }
}
