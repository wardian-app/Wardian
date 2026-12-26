//! Durable owner roster observations and the transaction boundary for consuming them.
//! The desktop adapter supplies live and file-backed evidence under its owner fences.

mod store;
pub(crate) use store::{migrate, retire};

use crate::{agent_spawn::RemovalAgentIdentity, models::AgentConfig};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

pub const MAX_ROSTER_ENTRIES: usize = 4096;
pub const MAX_REQUESTED_AGENTS: usize = 256;
const MAX_LEASE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ProofError {
    #[error("Owner roster proof capability is required.")]
    Denied,
    #[error("Roster evidence is incomplete.")]
    Incomplete,
    #[error("The roster exceeds the supported observation size.")]
    TooLarge,
    #[error("The request requires canonical agent UUIDs.")]
    InvalidId,
    #[error("The exact current roster observation no longer applies.")]
    Stale,
    #[error("Roster evidence storage is unavailable.")]
    Storage(#[from] rusqlite::Error),
}

/// Identity-only projection. Native identifiers and workspace paths are never
/// serialized in the owner proof returned to a consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    identity: RemovalAgentIdentity,
    worktree: Option<String>,
    pub off: bool,
}

impl From<&AgentConfig> for Registration {
    fn from(config: &AgentConfig) -> Self {
        let mut identity = RemovalAgentIdentity::from(config);
        // Only Pi's pending first binding is part of the persisted roster.
        identity.fresh_provider_session_id = config.pending_pi_session_id().map(str::to_owned);
        Self {
            identity,
            worktree: config.git_worktree_folder.clone(),
            off: config.is_off,
        }
    }
}

pub(crate) fn qualified_removal(
    conn: &Connection,
    identity: &RemovalAgentIdentity,
) -> Result<bool, ProofError> {
    Ok(store::qualified(
        conn,
        &identity.agent_id,
        &digest(identity)?,
    )?)
}

/// Fence saved identity changes before publishing the new file under the
/// owner roster lock. The epoch changes even if an earlier identity returns
/// before the next observer. Physical deletion uses its own proof path.
pub fn fence_saved_identity_changes(
    db_path: &Path,
    previous: &[AgentConfig],
    proposed: &[AgentConfig],
) -> Result<(), ProofError> {
    let previous: BTreeMap<_, _> = previous.iter().map(|row| (&row.session_id, row)).collect();
    let changed: Vec<_> = proposed
        .iter()
        .filter(|next| {
            previous.get(&next.session_id).is_some_and(|before| {
                Registration::from(*before).identity != Registration::from(*next).identity
            })
        })
        .map(|row| row.session_id.as_str())
        .collect();
    fence_registration_epochs(db_path, &changed)
}

/// Invalidate an incarnation before a physical replacement or unproved
/// removal. The caller retains the roster barrier through publication.
pub fn fence_registration_epoch(db_path: &Path, agent_id: &str) -> Result<(), ProofError> {
    fence_registration_epochs(db_path, &[agent_id])
}

fn fence_registration_epochs(db_path: &Path, agent_ids: &[&str]) -> Result<(), ProofError> {
    if agent_ids.is_empty() {
        return Ok(());
    }
    match std::fs::metadata(db_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(ProofError::Incomplete),
        Ok(_) => {}
    }
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_secs(2))?;
    let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
    if store::installed(&tx)? {
        for id in agent_ids {
            store::invalidate(&tx, id)?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// All inputs are from one restored owner while the relevant source fences
/// remain held. An unavailable input must fail the request before this point.
pub struct Sources<'a> {
    pub live: &'a [Registration],
    pub saved: &'a [Registration],
    pub replacement_ids: &'a [String],
    pub hold_ids: &'a [String],
    pub hold_native_ids: &'a [String],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Current,
    Provisional,
    Uncertain,
    Retired,
    Hold,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub agent_id: String,
    pub disposition: Disposition,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub incarnation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub off: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerRosterProof {
    pub schema_version: u8,
    pub authority: String,
    pub observed_at: String,
    pub revision: u64,
    pub complete: bool,
    pub entries: Vec<Entry>,
}

/// Compare all three identity coordinates against a freshly observed roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedCurrent {
    pub authority: String,
    pub revision: u64,
    pub agent_id: String,
    pub incarnation: u64,
}

/// Check invalidation of an already qualified incarnation while the desktop
/// holds the same per-agent lifecycle exclusion through dispatch.
pub fn qualified_for_dispatch(
    expected: &ExpectedCurrent,
    config: &AgentConfig,
) -> Result<bool, ProofError> {
    if config.session_id != expected.agent_id {
        return Ok(false);
    }
    let identity = digest(&Registration::from(config).identity)?;
    crate::db::get_db_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM owner_roster_clock clock, owner_roster_incarnations i
                JOIN agent_name_claims n ON n.owner_id = i.agent_id AND n.owner_kind = 'agent'
                WHERE clock.singleton = 1 AND clock.authority = ?1
                  AND i.agent_id = ?2 AND i.incarnation = ?3 AND i.retired = 0
                  AND i.identity = ?4
            )",
            rusqlite::params![
                expected.authority,
                expected.agent_id,
                expected.incarnation,
                identity
            ],
            |row| row.get(0),
        )?)
    })
    .map_err(|_| ProofError::Incomplete)
}

pub fn canonical_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

/// Hold the lease-store fence through proof or reservation. Enter this
/// before opening the database transaction, matching durable recovery.
/// The callback must not acquire or modify a conversation lease.
pub fn with_persisted_holds<T>(
    visit: impl FnOnce(&[String], &[String]) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    crate::conversation_lease::try_inspect_leases_locked(MAX_LEASE_BYTES, |leases| {
        let now = chrono::Utc::now();
        let mut holders = BTreeSet::new();
        let mut sessions = BTreeSet::new();
        for lease in leases.iter().filter(|lease| {
            lease.mode == "uncertain_previous_provider"
                || (lease.mode == "lifecycle_transition"
                    && chrono::DateTime::parse_from_rfc3339(&lease.expires_at)
                        .map_or(true, |expiry| expiry > now))
        }) {
            holders.insert(lease.agent_id.clone());
            if !lease.resume_session.trim().is_empty() {
                sessions.insert(lease.resume_session.clone());
            }
            if holders.len() > MAX_ROSTER_ENTRIES || sessions.len() > MAX_ROSTER_ENTRIES {
                return Err(ProofError::TooLarge);
            }
        }
        visit(
            &holders.into_iter().collect::<Vec<_>>(),
            &sessions.into_iter().collect::<Vec<_>>(),
        )
    })
    .map_err(|_| ProofError::Incomplete)?
}

/// Read SQLite once inside the same writer fence used for durable admission.
/// The owner may qualify a previously unproved incarnation in this transaction.
pub fn observe(
    conn: &Connection,
    sources: &Sources<'_>,
    requested: &[String],
) -> Result<OwnerRosterProof, ProofError> {
    if requested.len() > MAX_REQUESTED_AGENTS {
        return Err(ProofError::TooLarge);
    }
    if requested.iter().any(|id| !canonical_id(id)) {
        return Err(ProofError::InvalidId);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut proof = project(&tx, sources)?;
    let observed: BTreeSet<_> = proof
        .entries
        .iter()
        .map(|entry| entry.agent_id.clone())
        .collect();
    for id in requested.iter().collect::<BTreeSet<_>>() {
        if !observed.contains(id) {
            proof.entries.push(entry(id.clone(), Disposition::Unknown));
        }
    }
    proof
        .entries
        .sort_unstable_by(|a, b| a.agent_id.cmp(&b.agent_id));
    tx.commit()?;
    Ok(proof)
}

/// Rebuild and compare the complete proof before writing a durable reservation.
/// The callback may use only this transaction for its reservation. In
/// particular it must return before the caller starts any provider effects.
#[cfg(test)]
pub(crate) fn reserve_current<T>(
    conn: &Connection,
    sources: &Sources<'_>,
    expected: &ExpectedCurrent,
    reserve: impl FnOnce(&Transaction<'_>) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    with_current(conn, sources, expected, true, |tx, current| {
        if current.revision != expected.revision {
            return Err(ProofError::Stale);
        }
        reserve(tx)
    })
}

/// Validate the target incarnation and supply the current projection revision
/// to the writer. New admissions can require an exact revision, while an
/// original worker's handoff need not depend on unrelated roster changes.
pub fn commit_current<T>(
    conn: &Connection,
    sources: &Sources<'_>,
    expected: &ExpectedCurrent,
    write: impl FnOnce(&Transaction<'_>, &ExpectedCurrent) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    with_current(conn, sources, expected, true, write)
}

/// Read against a complete current registration without advancing the durable
/// projection. The caller supplies its original authority and incarnation.
pub fn read_current<T>(
    conn: &Connection,
    sources: &Sources<'_>,
    expected: &ExpectedCurrent,
    read: impl FnOnce(&Transaction<'_>) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    with_current(conn, sources, expected, false, |tx, _| read(tx))
}

fn with_current<T>(
    conn: &Connection,
    sources: &Sources<'_>,
    expected: &ExpectedCurrent,
    commit: bool,
    access: impl FnOnce(&Transaction<'_>, &ExpectedCurrent) -> Result<T, ProofError>,
) -> Result<T, ProofError> {
    if !canonical_id(&expected.agent_id) {
        return Err(ProofError::InvalidId);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let proof = project(&tx, sources)?;
    if proof.authority != expected.authority
        || !proof.entries.iter().any(|entry| {
            entry.agent_id == expected.agent_id
                && entry.disposition == Disposition::Current
                && entry.incarnation == Some(expected.incarnation)
        })
    {
        return Err(ProofError::Stale);
    }
    let current = ExpectedCurrent {
        revision: proof.revision,
        ..expected.clone()
    };
    let result = access(&tx, &current)?;
    if commit {
        tx.commit()?;
    } else {
        tx.rollback()?;
    }
    Ok(result)
}

fn project(tx: &Transaction<'_>, sources: &Sources<'_>) -> Result<OwnerRosterProof, ProofError> {
    if [
        sources.live.len(),
        sources.saved.len(),
        sources.replacement_ids.len(),
        sources.hold_ids.len(),
        sources.hold_native_ids.len(),
    ]
    .into_iter()
    .any(|size| size > MAX_ROSTER_ENTRIES)
    {
        return Err(ProofError::TooLarge);
    }
    let mut query = tx.prepare(
        "SELECT session_id FROM agents
         UNION SELECT planned_agent_id FROM agent_spawn_operations
         UNION SELECT agent_id FROM legacy_name_attempts
         UNION SELECT owner_id FROM agent_name_claims WHERE owner_kind = 'agent'
         UNION SELECT agent_id FROM owner_roster_incarnations
         LIMIT ?1",
    )?;
    let mut ids = query
        .query_map([MAX_ROSTER_ENTRIES + 1], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    let live = index(sources.live);
    let saved = index(sources.saved);
    ids.extend(live.keys().chain(saved.keys()).map(|id| (*id).to_owned()));
    ids.extend(
        sources
            .replacement_ids
            .iter()
            .chain(sources.hold_ids)
            .cloned(),
    );
    if ids.len() > MAX_ROSTER_ENTRIES {
        return Err(ProofError::TooLarge);
    }
    if ids.iter().any(|id| !canonical_id(id)) {
        return Err(ProofError::Incomplete);
    }
    let exclusions: BTreeSet<_> = sources
        .replacement_ids
        .iter()
        .chain(sources.hold_ids)
        .map(String::as_str)
        .collect();
    let held_sessions: BTreeSet<_> = sources.hold_native_ids.iter().map(String::as_str).collect();
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let live = live.get(id.as_str()).copied();
        let saved = saved.get(id.as_str()).copied();
        let excluded = exclusions.contains(id.as_str())
            || [live.flatten(), saved.flatten()]
                .into_iter()
                .flatten()
                .any(|row| {
                    row.identity
                        .resume_session
                        .as_deref()
                        .is_some_and(|native| held_sessions.contains(native))
                });
        entries.push(classify(tx, id, live, saved, excluded)?);
    }

    let projection = digest(&entries)?;
    let same: bool = tx.query_row(
        "SELECT projection IS ?1 FROM owner_roster_clock WHERE singleton = 1",
        [&projection],
        |row| row.get(0),
    )?;
    if !same {
        tx.execute(
            "UPDATE owner_roster_clock SET projection = ?1, revision = revision + 1
             WHERE singleton = 1",
            [&projection],
        )?;
    }
    let (authority, revision) = tx.query_row(
        "SELECT authority, revision FROM owner_roster_clock WHERE singleton = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(OwnerRosterProof {
        schema_version: 1,
        authority,
        observed_at: chrono::Utc::now().to_rfc3339(),
        revision,
        complete: true,
        entries,
    })
}

fn index(rows: &[Registration]) -> BTreeMap<&str, Option<&Registration>> {
    let mut result = BTreeMap::new();
    for row in rows {
        result
            .entry(row.identity.agent_id.as_str())
            .and_modify(|value| *value = None)
            .or_insert(Some(row));
    }
    result
}

fn classify(
    tx: &Transaction<'_>,
    id: String,
    live: Option<Option<&Registration>>,
    saved: Option<Option<&Registration>>,
    excluded: bool,
) -> Result<Entry, ProofError> {
    if excluded || matches!(live, Some(None)) || matches!(saved, Some(None)) {
        return Ok(entry(id, Disposition::Hold));
    }
    let state: Option<String> = tx
        .query_row(
            "SELECT state FROM agent_spawn_operations WHERE planned_agent_id = ?1",
            [&id],
            |row| row.get(0),
        )
        .optional()?;
    match state.as_deref() {
        Some("outcome_unknown") => return Ok(entry(id, Disposition::Uncertain)),
        Some("queued" | "preparing" | "launching") => {
            return Ok(entry(id, Disposition::Provisional));
        }
        _ => {}
    }
    if crate::agent_spawn::restore_is_excluded_with_conn(tx, &id)? {
        return Ok(entry(id, Disposition::Hold));
    }
    if let (Some(Some(live)), Some(Some(saved))) = (live, saved) {
        let agrees = live == saved
            && live.identity.fresh_provider_session_id.is_none()
            && !live.identity.name.trim().is_empty();
        if agrees && committed_registration(tx, live)? {
            let incarnation = store::qualify(tx, &id, &digest(&live.identity)?)?;
            return Ok(Entry {
                agent_id: id,
                disposition: Disposition::Current,
                incarnation: Some(incarnation),
                off: Some(live.off),
            });
        }
    }
    if live.is_none() && saved.is_none() {
        let retired = tx.query_row(
            "SELECT incarnation FROM owner_roster_incarnations
             WHERE agent_id = ?1 AND retired = 1
               AND NOT EXISTS (SELECT 1 FROM agents WHERE session_id = ?1)
               AND NOT EXISTS (SELECT 1 FROM agent_name_claims WHERE owner_id = ?1 AND owner_kind = 'agent')",
            [&id],
            |row| row.get(0),
        ).optional()?;
        if let Some(incarnation) = retired {
            return Ok(Entry {
                agent_id: id,
                disposition: Disposition::Retired,
                incarnation: Some(incarnation),
                off: None,
            });
        }
    }
    Ok(entry(id, Disposition::Hold))
}

fn committed_registration(
    conn: &Connection,
    registration: &Registration,
) -> rusqlite::Result<bool> {
    let identity = &registration.identity;
    let workspace = (!identity.workspace.trim().is_empty()).then_some(identity.workspace.as_str());
    conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM agents AS a JOIN agent_name_claims AS c
              ON c.session_name = a.session_name AND c.owner_kind = 'agent' AND c.owner_id = a.session_id
            WHERE a.session_id = ?1 AND a.session_name = ?2 AND a.provider = ?3 AND a.agent_class = ?4
              AND a.workspace IS ?5 AND a.is_off IS ?6
         )",
        params![identity.agent_id, identity.name, identity.provider,
                identity.class, workspace, registration.off],
        |row| row.get(0),
    )
}

fn entry(agent_id: String, disposition: Disposition) -> Entry {
    Entry {
        agent_id,
        disposition,
        incarnation: None,
        off: None,
    }
}

fn digest(value: &impl Serialize) -> Result<String, ProofError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ProofError::Incomplete)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests;
