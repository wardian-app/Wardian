use crate::state::AppState;
use rusqlite::{Connection, OpenFlags, Transaction};
use std::{io::Read, sync::atomic::Ordering, sync::Arc, time::Duration};
use tauri::{AppHandle, Manager, Runtime};
use wardian_core::{
    agent_roster_proof::{
        self, ExpectedCurrent, OwnerRosterProof, ProofError, Registration, Sources,
        MAX_ROSTER_ENTRIES,
    },
    control::ControllerSecret,
    controllers::ControllerStore,
    models::AgentConfig,
};

use super::{ok_json, ControlError};

const ROSTER_WAIT: Duration = Duration::from_secs(2);
const MAX_SAVED_ROSTER_BYTES: u64 = 32 * 1024 * 1024;

pub(super) async fn observe<R: Runtime>(
    app: &AppHandle<R>,
    token: ControllerSecret,
    requested: Vec<String>,
) -> Result<String, ControlError> {
    let initial_token = token.clone();
    tokio::task::spawn_blocking(move || authorize(&initial_token))
        .await
        .map_err(|_| denied())?
        .map_err(|_| denied())?;
    let proof = with_owner_roster(
        app,
        RosterAccess::Observe(requested),
        move || authorize(&token).map_err(|_| ProofError::Denied),
        Ok,
        |_, _, _, _| Err(ProofError::Denied),
    )
    .await
    .map_err(|error| match error {
        ProofError::Denied => denied(),
        ProofError::InvalidId => ControlError::bad_request(error.to_string()),
        ProofError::TooLarge => ControlError::coded("roster_proof_too_large", error.to_string()),
        _ => ControlError::coded("roster_proof_unavailable", error.to_string()),
    })?;
    ok_json(&proof)
}

fn authorize(token: &ControllerSecret) -> std::io::Result<()> {
    ControllerStore::current()?.authenticate_owner_roster_proof(token.expose())
}

fn denied() -> ControlError {
    ControlError::coded(
        "permission_denied",
        "Owner roster proof capability is required.",
    )
}

pub(crate) enum RosterAccess {
    Observe(Vec<String>),
    Commit(ExpectedCurrent),
    Lookup(ExpectedCurrent),
}

impl RosterAccess {
    fn expected(&self) -> Option<&ExpectedCurrent> {
        match self {
            Self::Observe(_) => None,
            Self::Commit(expected) | Self::Lookup(expected) => Some(expected),
        }
    }
}

/// Run only in the current desktop owner. The expected proof supplies the
/// exact UUID for both the lifecycle lock and the writer transaction.
/// Authenticate before entering this function as well. The returned local
/// authorization guard remains live through the owner transaction commit.
/// Callbacks must not reacquire the roster or lifecycle fences.
pub(crate) async fn with_owner_roster<R: Runtime, T: Send + 'static, G>(
    app: &AppHandle<R>,
    access: RosterAccess,
    authorize: impl FnOnce() -> Result<G, ProofError> + Send + 'static,
    read: impl FnOnce(OwnerRosterProof) -> Result<T, ProofError> + Send + 'static,
    transaction: impl FnOnce(&Transaction<'_>, &ExpectedCurrent, &AgentConfig, &G) -> Result<T, ProofError>
        + Send
        + 'static,
) -> Result<T, ProofError> {
    let state = app.state::<AppState>();
    if !state.agent_roster_restored.load(Ordering::Acquire) {
        return Err(ProofError::Incomplete);
    }

    let lifecycle = match access.expected().map(|proof| proof.agent_id.as_str()) {
        Some(id) if agent_roster_proof::canonical_id(id) => Some(
            tokio::time::timeout(ROSTER_WAIT, state.lock_agent_lifecycle(id))
                .await
                .map_err(|_| ProofError::Incomplete)?,
        ),
        Some(_) => return Err(ProofError::InvalidId),
        None => None,
    };
    let roster = crate::manager::roster_io::acquire_roster_barrier_with_timeout(ROSTER_WAIT)
        .await
        .map_err(|_| ProofError::Incomplete)?;

    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        // Keep both fences with the worker even if the requester disconnects.
        let _lifecycle = lifecycle;
        let state = app.state::<AppState>();
        if !state.agent_roster_restored.load(Ordering::Acquire) {
            return Err(ProofError::Incomplete);
        }
        let saved = saved_registrations()?;
        let replacement_ids = roster
            .roster_replacement_ids(MAX_ROSTER_ENTRIES)
            .map_err(|_| ProofError::Incomplete)?;
        let captured = {
            let agents = state
                .agents
                .try_lock()
                .map_err(|_| ProofError::Incomplete)?;
            if agents.len() > MAX_ROSTER_ENTRIES {
                return Err(ProofError::TooLarge);
            }
            agents
                .iter()
                .map(|(id, agent)| (id.clone(), agent.config.clone()))
                .collect::<Vec<_>>()
        };
        // Keep each captured config locked until the proof transaction ends.
        // A provider watcher may update a config in place before saving it.
        // Use nonblocking acquisition throughout to avoid opposing a writer
        // that already holds the agent map or is about to acquire it.
        let configs = captured
            .iter()
            .map(|(id, source)| {
                let config = source.try_lock().map_err(|_| ProofError::Incomplete)?;
                if &config.session_id != id {
                    return Err(ProofError::Incomplete);
                }
                Ok(config)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let live = configs
            .iter()
            .map(|config| Registration::from(&**config))
            .collect::<Vec<_>>();

        agent_roster_proof::with_persisted_holds(|hold_ids, hold_native_ids| {
            // Check that the set and config owners survived capture. Roster
            // publication cannot change beneath the retained roster barrier.
            // Per-agent config locks were acquired before the map guard.
            let agents = state
                .agents
                .try_lock()
                .map_err(|_| ProofError::Incomplete)?;
            if agents.len() != captured.len()
                || captured.iter().any(|(id, source)| {
                    !agents
                        .get(id)
                        .is_some_and(|agent| Arc::ptr_eq(source, &agent.config))
                })
            {
                return Err(ProofError::Incomplete);
            }
            let path = wardian_core::paths::state_db_path().ok_or(ProofError::Incomplete)?;
            let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            connection.busy_timeout(ROSTER_WAIT)?;
            let sources = Sources {
                live: &live,
                saved: &saved,
                replacement_ids: &replacement_ids,
                hold_ids,
                hold_native_ids,
            };
            let authorization = authorize()?;
            let current = |expected: &ExpectedCurrent| {
                configs
                    .iter()
                    .find(|config| config.session_id == expected.agent_id)
                    .ok_or(ProofError::Stale)
            };
            match &access {
                RosterAccess::Commit(expected) => {
                    let config = current(expected)?;
                    agent_roster_proof::commit_current(
                        &connection,
                        &sources,
                        expected,
                        |tx, proof| transaction(tx, proof, config, &authorization),
                    )
                }
                RosterAccess::Lookup(expected) => {
                    let config = current(expected)?;
                    agent_roster_proof::read_current(&connection, &sources, expected, |tx| {
                        transaction(tx, expected, config, &authorization)
                    })
                }
                RosterAccess::Observe(requested) => read(agent_roster_proof::observe(
                    &connection,
                    &sources,
                    requested,
                )?),
            }
        })
    })
    .await
    .map_err(|_| ProofError::Incomplete)?
}

fn saved_registrations() -> Result<Vec<Registration>, ProofError> {
    let home = crate::utils::fs::get_wardian_home().ok_or(ProofError::Incomplete)?;
    let path = home.join("settings/state.json");
    let file = std::fs::File::open(path).map_err(|_| ProofError::Incomplete)?;
    let mut bytes = Vec::new();
    file.take(MAX_SAVED_ROSTER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ProofError::Incomplete)?;
    if bytes.len() as u64 > MAX_SAVED_ROSTER_BYTES {
        return Err(ProofError::TooLarge);
    }
    let saved =
        serde_json::from_slice::<Vec<AgentConfig>>(&bytes).map_err(|_| ProofError::Incomplete)?;
    if saved.len() > MAX_ROSTER_ENTRIES {
        return Err(ProofError::TooLarge);
    }
    Ok(saved.iter().map(Registration::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::test_support::TestWardianHome;
    use rusqlite::params;
    use wardian_core::controllers::ControllerScope;

    #[tokio::test]
    async fn privilege_and_complete_storage_are_required_for_the_owner_reply() {
        let home = TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let store = ControllerStore::at(home.path());
        let ordinary = store
            .create(
                "fixture selected controller",
                "https://fixture.invalid/mcp",
                vec![uuid::Uuid::new_v4().to_string()],
                vec![ControllerScope::AgentsRead],
                None,
            )
            .unwrap();
        let owner = store
            .create_owner_roster_proof(
                "fixture owner",
                (chrono::Utc::now() + chrono::Duration::minutes(5)).timestamp(),
            )
            .unwrap();
        for token in ["absent".into(), ordinary.token] {
            let error = observe(app.handle(), ControllerSecret::new(token), Vec::new())
                .await
                .unwrap_err();
            assert_eq!(error.code, "permission_denied");
        }
        let token = ControllerSecret::new(owner.token);
        let restoring = observe(app.handle(), token.clone(), Vec::new())
            .await
            .unwrap_err();
        assert_eq!(restoring.code, "roster_proof_unavailable");
        let blocked = home.path().join("blocked-roster");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("settings"), b"fixture file").unwrap();
        assert!(!crate::commands::agent_roster::automation_startup_ready(
            false,
            crate::commands::agent_roster::initialize_empty_roster(&blocked).await,
        ));
        assert!(crate::commands::agent_roster::initialize_empty_roster(home.path()).await);
        app.state::<AppState>()
            .agent_roster_restored
            .store(true, Ordering::Release);
        let requested = uuid::Uuid::new_v4().to_string();
        let proof: agent_roster_proof::OwnerRosterProof = serde_json::from_str(
            &observe(app.handle(), token.clone(), vec![requested.clone()])
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(proof.complete);
        assert_eq!(proof.entries[0].agent_id, requested);
        assert_eq!(
            proof.entries[0].disposition,
            agent_roster_proof::Disposition::Unknown
        );

        let saved = home.path().join("settings/state.json");
        std::fs::remove_file(&saved).unwrap();
        assert_eq!(
            observe(app.handle(), token.clone(), Vec::new())
                .await
                .unwrap_err()
                .code,
            "roster_proof_unavailable"
        );
        std::fs::write(saved, b"[]").unwrap();
        let connection = Connection::open(home.path().join("state.db")).unwrap();
        connection
            .execute_batch("DROP TABLE agent_name_claims")
            .unwrap();
        let partial = observe(app.handle(), token.clone(), Vec::new())
            .await
            .unwrap_err();
        assert_eq!(partial.code, "roster_proof_unavailable");
        store.revoke(&owner.principal.id).unwrap();
        let revoked = observe(app.handle(), token, Vec::new()).await.unwrap_err();
        assert_eq!(revoked.code, "permission_denied");
    }

    #[tokio::test]
    async fn exact_reservation_fences_in_place_native_publication_and_the_target_lifecycle() {
        use wardian_core::agent_lifecycle_intent::{
            advance_agent_lifecycle_intent, AgentLifecycleIntent, ExpectedActiveLifecycle,
        };
        use wardian_core::db::automation_reservations::{
            self, Caller, ExactRequest, Invocation, Operation, Reservation, ReservationInput,
        };
        use wardian_core::db::{upsert_agent_with_conn, AgentUpsert};

        let home = TestWardianHome::new_async().await;
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let state = app.state::<AppState>();
        let id = uuid::Uuid::new_v4().to_string();
        let active = crate::control::tests::test_agent(&id, "Fixture", "Coder");
        let mut config = active.config.lock().unwrap().clone();
        config.is_off = false;
        config.resume_session = Some("fixture-native".into());
        *active.config.lock().unwrap() = config.clone();
        let config_for_watcher = active.config.clone();
        state.agents.lock().await.insert(id.clone(), active);
        let lifecycle = state.agent_lifecycle_lock_for(&id).await;
        state.agent_roster_restored.store(true, Ordering::Release);
        std::fs::create_dir_all(home.path().join("settings")).unwrap();
        std::fs::write(
            home.path().join("settings/state.json"),
            serde_json::to_vec(&[&config]).unwrap(),
        )
        .unwrap();
        let connection = Connection::open(home.path().join("state.db")).unwrap();
        upsert_agent_with_conn(
            &connection,
            &AgentUpsert {
                session_id: &id,
                session_name: &config.session_name,
                description: "",
                agent_class: &config.agent_class,
                provider: &config.provider,
                workspace: Some(&config.folder),
                project: None,
                is_off: false,
                created_at: None,
            },
        )
        .unwrap();
        connection
            .execute(
                "INSERT INTO agent_name_claims VALUES (?1, 'agent', ?2, CURRENT_TIMESTAMP)",
                params![config.session_name, id],
            )
            .unwrap();
        let active_intent =
            advance_agent_lifecycle_intent(&id, None, AgentLifecycleIntent::Active).unwrap();
        let active_lifecycle = ExpectedActiveLifecycle {
            revision: active_intent.revision,
        };
        let proof = with_owner_roster(
            app.handle(),
            RosterAccess::Observe(Vec::new()),
            || Ok(()),
            Ok,
            |_, _, _, _| panic!("observation attempted reservation"),
        )
        .await
        .unwrap();
        let expected = ExpectedCurrent {
            authority: proof.authority,
            revision: proof.revision,
            agent_id: id.clone(),
            incarnation: proof.entries[0].incarnation.unwrap(),
        };
        let caller = uuid::Uuid::new_v4().to_string();
        let exact = ExactRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            recipient_id: id,
        };
        let writer_caller = caller.clone();
        let audience = "fixture-automation";
        let invocation = Invocation {
            exact: exact.clone(),
            workflow_id: "fixture-workflow".into(),
            workflow_version: "a".repeat(64),
            node_id: "fixture-node".into(),
        };
        let reservation = with_owner_roster(
            app.handle(),
            RosterAccess::Commit(expected.clone()),
            || Ok(()),
            |_| panic!("reservation attempted an unbound read"),
            move |transaction, owner, _, _| {
                // The provider watcher takes this same config lock before changing
                // a native identity. It cannot interleave with the commit.
                assert!(config_for_watcher.try_lock().is_err());
                assert!(lifecycle.try_lock().is_err());
                automation_reservations::reserve(
                    transaction,
                    owner,
                    Caller {
                        id: &writer_caller,
                        audience,
                    },
                    ReservationInput {
                        invocation: &invocation,
                        run_id: "fixture-run",
                        request_digest: &[1; 32],
                        active_lifecycle,
                        dispatch_key: None,
                    },
                    |authorization| {
                        assert_eq!(authorization.operation, Operation::Reserve);
                        assert_eq!(authorization.receipt.invocation, invocation);
                        assert_eq!(authorization.receipt.run_id, "fixture-run");
                        Ok(())
                    },
                )
            },
        )
        .await
        .unwrap();
        let Reservation::Created(receipt) = reservation else {
            panic!("expected a new automation reservation");
        };
        let recovered = with_owner_roster(
            app.handle(),
            RosterAccess::Lookup(expected),
            || Ok(()),
            |_| panic!("lookup attempted an unbound read"),
            move |transaction, owner, _, _| {
                automation_reservations::lookup(
                    transaction,
                    owner,
                    Caller {
                        id: &caller,
                        audience,
                    },
                    &exact,
                    |authorization| {
                        assert_eq!(authorization.operation, Operation::Lookup);
                        assert_eq!(authorization.receipt.run_id, "fixture-run");
                        Ok(())
                    },
                )
            },
        )
        .await
        .unwrap();
        assert_eq!(recovered, Some(receipt));
    }
}
