use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::error::Error;

/// The last durable operator intent for a registered Wardian agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentLifecycleIntent {
    Active,
    Paused,
    Off,
    Retired,
}

impl AgentLifecycleIntent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Off => "off",
            Self::Retired => "retired",
        }
    }

    fn parse(value: &str) -> Result<Self, Box<dyn Error>> {
        match value {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "off" => Ok(Self::Off),
            "retired" => Ok(Self::Retired),
            _ => Err("unrecognized agent lifecycle intent".into()),
        }
    }
}

/// An intent snapshot can fence requests across pause, resume, and restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AgentLifecycleRecord {
    pub revision: i64,
    pub intent: AgentLifecycleIntent,
    /// Applies to the current captured retirement only. A lagging shutdown
    /// receipt cannot confirm a later transition.
    pub pause_stop_confirmed: bool,
    pub pause_target: Option<PauseTarget>,
    /// Policy suspension preserves the last explicit Active intent.
    pub dormant: bool,
}

impl AgentLifecycleRecord {
    /// Generic registered starts must not follow a durable stop. Ordinary Off
    /// still uses the caller's preexisting policy. Verified dormancy requires
    /// its own exact restore path and cannot authorize a generic start.
    pub fn permits_regular_activation(self) -> bool {
        !self.dormant
            && matches!(
                self.intent,
                AgentLifecycleIntent::Active | AgentLifecycleIntent::Off
            )
    }
}

/// A positive lifecycle precondition issued by the local owner before launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedActiveLifecycle {
    pub revision: i64,
}

impl ExpectedActiveLifecycle {
    /// Observe the exact agent's durable Active intent without writing state.
    pub fn observe(db_path: &std::path::Path, agent_id: &str) -> Result<Self, Box<dyn Error>> {
        let conn =
            Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let record = read_intent(&conn, agent_id)?;
        if let Some(record) = record {
            let expected = Self {
                revision: record.revision,
            };
            if expected.matches(Some(record)) {
                return Ok(expected);
            }
        }
        Err("agent has no explicit non-dormant Active lifecycle".into())
    }

    /// Match only the original explicit Active revision, even after resume.
    pub fn matches(self, record: Option<AgentLifecycleRecord>) -> bool {
        self.revision > 0
            && record.is_some_and(|record| {
                record.revision == self.revision
                    && record.intent == AgentLifecycleIntent::Active
                    && !record.dormant
            })
    }
}

/// The live host and terminal generation captured when the operator pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PauseTarget {
    pub host_incarnation: [u8; 16],
    pub runtime_generation: Option<u64>,
}

/// Exact continuation of a policy-suspended runtime. The roster remains the
/// owner of the saved settings. Its restore-relevant fields must still match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DormancyBinding {
    pub provider: String,
    pub provider_session_id: String,
    pub settings_fingerprint: String,
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS agent_lifecycle_intents (
            agent_id TEXT PRIMARY KEY NOT NULL CHECK (length(agent_id) > 0),
            revision INTEGER NOT NULL CHECK (revision > 0),
            intent TEXT NOT NULL CHECK (intent IN ('active', 'paused', 'off', 'retired')),
            pause_stop_confirmed INTEGER NOT NULL DEFAULT 0 CHECK (pause_stop_confirmed IN (0, 1)),
            pause_host BLOB,
            pause_runtime_generation INTEGER,
            pause_hold_acquisition TEXT,
            CHECK ((intent = 'paused') = (pause_host IS NOT NULL)),
            CHECK (pause_host IS NOT NULL OR pause_runtime_generation IS NULL)
        )",
        [],
    )?;
    for (column, definition) in [
        ("dormancy_binding", "TEXT"),
        ("dormancy_host", "BLOB"),
        ("dormancy_runtime_generation", "INTEGER"),
    ] {
        crate::db::ensure_column(conn, "agent_lifecycle_intents", column, definition)?;
    }
    conn.execute(
        "CREATE TABLE IF NOT EXISTS remote_draft_presence (
            agent_id TEXT NOT NULL,
            device_id TEXT NOT NULL,
            presentation TEXT NOT NULL,
            runtime_generation INTEGER NOT NULL,
            PRIMARY KEY (agent_id, device_id, presentation, runtime_generation)
        )",
        [],
    )?;
    crate::db::ensure_column(
        conn,
        "remote_draft_presence",
        "discarded",
        "INTEGER NOT NULL DEFAULT 0 CHECK (discarded IN (0, 1))",
    )?;
    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_remote_draft_attempt
        ON remote_draft_presence (agent_id, device_id, presentation)",
        [],
    )?;
    Ok(())
}

/// Recover one lost Remote acknowledgement without registering a draft on a
/// different runtime. The gateway supplies the authenticated device identity.
pub fn remote_draft_generation(
    agent_id: &str,
    device_id: &str,
    presentation: &str,
) -> Result<Option<u64>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        read_remote_draft_generation(conn, agent_id, device_id, presentation)
    })
}

/// Admit a queued Remote claim only while its exact durable registration is
/// open. The short transaction orders the broker's synchronous insertion
/// before any competing discard, even if the network caller has gone away.
pub fn with_registered_remote_draft<T>(
    agent_id: &str,
    device_id: &str,
    presentation: &str,
    generation: u64,
    register: impl FnOnce() -> T,
) -> Result<Option<T>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        Ok(
            (read_remote_draft_generation(&transaction, agent_id, device_id, presentation)?
                == Some(generation))
            .then(register),
        )
    })
}

fn read_remote_draft_generation(
    conn: &Connection,
    agent_id: &str,
    device_id: &str,
    presentation: &str,
) -> Result<Option<u64>, Box<dyn Error>> {
    Ok(conn
        .query_row(
            "SELECT runtime_generation FROM remote_draft_presence
         WHERE agent_id = ?1 AND device_id = ?2 AND presentation = ?3 AND discarded = 0",
            params![agent_id, device_id, presentation],
            |row| row.get(0),
        )
        .optional()?)
}

/// Close an exact device's attempt before clearing any volatile broker claim.
/// An absent attempt receives a tombstone so a delayed attach cannot recreate it.
pub fn discard_remote_draft_presence(
    agent_id: &str,
    device_id: &str,
    presentation: &str,
    expected_generation: Option<u64>,
) -> Result<Option<u64>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        discard_remote_draft(conn, agent_id, device_id, presentation, expected_generation)
    })
}

fn discard_remote_draft(
    conn: &Connection,
    agent_id: &str,
    device_id: &str,
    presentation: &str,
    expected_generation: Option<u64>,
) -> Result<Option<u64>, Box<dyn Error>> {
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let generation: Option<u64> = transaction.query_row(
        "SELECT runtime_generation FROM remote_draft_presence WHERE agent_id = ?1 AND device_id = ?2 AND presentation = ?3",
        params![agent_id, device_id, presentation],
        |row| row.get(0),
    ).optional()?;
    if generation.is_some_and(|generation| {
        generation != 0 && expected_generation.is_some_and(|expected| generation != expected)
    }) {
        return Err("the draft discard does not match the original runtime generation".into());
    }
    let generation = generation
        .or(expected_generation)
        .filter(|generation| *generation != 0);
    transaction.execute(
        "INSERT INTO remote_draft_presence (agent_id, device_id, presentation, runtime_generation, discarded)
         VALUES (?1, ?2, ?3, ?4, 1)
         ON CONFLICT (agent_id, device_id, presentation) DO UPDATE SET discarded = 1",
        params![agent_id, device_id, presentation, generation.unwrap_or(0)],
    )?;
    transaction.commit()?;
    Ok(generation)
}

/// A remote editor may outlive the desktop process. Once an editor claims
/// draft presence, only a clean detach for that device, editor and runtime
/// releases it. A restart or lost connection is not a clean detach.
pub fn update_remote_draft_presence(
    agent_id: &str,
    device_id: &str,
    presentation: &str,
    runtime_generation: u64,
    attached: bool,
) -> Result<bool, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        update_remote_draft(
            conn,
            agent_id,
            device_id,
            presentation,
            runtime_generation,
            attached,
        )
    })
}

fn update_remote_draft(
    conn: &Connection,
    agent_id: &str,
    device_id: &str,
    presentation: &str,
    runtime_generation: u64,
    attached: bool,
) -> Result<bool, Box<dyn Error>> {
    let identity = params![agent_id, device_id, presentation, runtime_generation];
    if !attached {
        let removed = conn.execute(
            "DELETE FROM remote_draft_presence WHERE agent_id = ?1 AND device_id = ?2
               AND presentation = ?3 AND runtime_generation = ?4 AND discarded = 0",
            identity,
        )?;
        return Ok(removed != 0);
    }
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO remote_draft_presence (agent_id, device_id, presentation, runtime_generation)
         SELECT ?1, ?2, ?3, ?4 WHERE (SELECT COUNT(*) FROM remote_draft_presence WHERE agent_id = ?1 AND discarded = 0) < 128",
        identity,
    )?;
    if inserted == 0
        && !conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM remote_draft_presence WHERE agent_id = ?1
          AND device_id = ?2 AND presentation = ?3 AND runtime_generation = ?4 AND discarded = 0)",
            params![agent_id, device_id, presentation, runtime_generation],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err("remote draft presentation limit reached".into());
    }
    Ok(inserted != 0)
}

/// Checked absence of a still-visible or disconnected remote draft claim.
pub fn has_remote_draft_presence(agent_id: &str) -> Result<bool, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM remote_draft_presence WHERE agent_id = ?1 AND discarded = 0)",
            [agent_id],
            |row| row.get(0),
        )?)
    })
}

/// Unresolved work bound to this agent. Status summaries cannot substitute
/// for the durable dispatch and decision records.
pub fn has_unsettled_interaction(agent_id: &str) -> Result<bool, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| has_unsettled_interaction_for(conn, agent_id))
}

fn has_unsettled_interaction_for(
    conn: &Connection,
    agent_id: &str,
) -> Result<bool, Box<dyn Error>> {
    Ok(conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM interactions AS i
            WHERE i.status IN ('created', 'queued', 'delivering', 'awaiting_reply')
              AND (i.sender_session_id = ?1 OR EXISTS (
                   SELECT 1 FROM json_each(i.target_session_ids) WHERE value = ?1
              ))
        )",
        [agent_id],
        |row| row.get(0),
    )?)
}

/// Read the lifecycle record. Absence represents a legacy agent whose explicit
/// intent is unknown. An unavailable or invalid record is an error.
pub fn load_agent_lifecycle_intent(
    agent_id: &str,
) -> Result<Option<AgentLifecycleRecord>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        let mut record = read_intent(conn, agent_id)?;
        if let Some(record) = record.as_mut() {
            if record.intent == AgentLifecycleIntent::Paused && record.pause_stop_confirmed {
                record.pause_stop_confirmed =
                    !crate::db::registered_dispatch::has_unclosed_pause_stops(
                        conn,
                        agent_id,
                        record.revision,
                    )?;
            }
        }
        Ok(record)
    })
}

/// Capture the durable revision for an already authorized regular route.
/// A missing record preserves existing route policy and grants no new start.
pub fn registered_start_revision(agent_id: &str) -> Result<Option<i64>, Box<dyn Error>> {
    let record = load_agent_lifecycle_intent(agent_id)?;
    if record.is_some_and(|record| !record.permits_regular_activation()) {
        return Err("registered agent lifecycle blocks execution".into());
    }
    Ok(record.map(|record| record.revision))
}

/// Inspect only the registered executions captured by this exact Pause.
pub fn has_unconfirmed_registered_pause_stop(
    agent_id: &str,
    revision: i64,
) -> Result<bool, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        Ok(crate::db::registered_dispatch::has_unclosed_pause_stops(
            conn, agent_id, revision,
        )?)
    })
}

/// Whether the captured roster runtime has its own closure proof. Paused
/// display and resume also require every exact registered dispatch to close.
pub fn has_verified_pause_runtime(agent_id: &str, revision: i64) -> Result<bool, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        Ok(read_intent(conn, agent_id)?.is_some_and(|record| {
            record.intent == AgentLifecycleIntent::Paused
                && record.revision == revision
                && record.pause_stop_confirmed
        }))
    })
}

/// Record a lifecycle transition after comparing the previously read revision.
/// The caller still owns authorization and the per-agent execution fence.
pub fn advance_agent_lifecycle_intent(
    agent_id: &str,
    expected_revision: Option<i64>,
    intent: AgentLifecycleIntent,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    if intent == AgentLifecycleIntent::Paused {
        return Err("a pause requires its captured runtime target".into());
    }
    crate::db::get_db_conn(|conn| advance_intent(conn, agent_id, expected_revision, intent, None))
}

/// Write the pause veto and its stop target in one transaction.
pub fn record_agent_pause(
    agent_id: &str,
    expected_revision: Option<i64>,
    target: PauseTarget,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        advance_intent(
            conn,
            agent_id,
            expected_revision,
            AgentLifecycleIntent::Paused,
            Some(target),
        )
    })
}

/// Record positive absence of a roster runtime while its admission gate is
/// held. Any registered dispatch captured by this Pause still needs its
/// own closure receipt, including after restart.
pub fn record_agent_pause_with_vacant_roster(
    agent_id: &str,
    expected_revision: Option<i64>,
    target: PauseTarget,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    if target.runtime_generation.is_some() {
        return Err("a vacant roster cannot have a runtime generation".into());
    }
    crate::db::get_db_conn(|conn| {
        advance_intent_with_roster_proof(
            conn,
            agent_id,
            expected_revision,
            AgentLifecycleIntent::Paused,
            Some(target),
            true,
        )
    })
}

/// Commit a policy retirement only against the exact explicitly active revision.
pub fn record_agent_dormancy(
    agent_id: &str,
    expected_revision: i64,
    target: PauseTarget,
    binding: &DormancyBinding,
    hold_acquisition: &str,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        record_dormancy(
            conn,
            agent_id,
            expected_revision,
            target,
            binding,
            hold_acquisition,
        )
    })
}

fn record_dormancy(
    conn: &Connection,
    agent_id: &str,
    expected_revision: i64,
    target: PauseTarget,
    binding: &DormancyBinding,
    hold_acquisition: &str,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    if target.runtime_generation.is_none()
        || binding.provider.is_empty()
        || binding.provider_session_id.is_empty()
        || binding.settings_fingerprint.is_empty()
        || hold_acquisition.is_empty()
    {
        return Err("dormancy requires an exact live owner and restore binding".into());
    }
    let revision = expected_revision
        .checked_add(1)
        .ok_or("agent lifecycle revision exhausted")?;
    let encoded = serde_json::to_string(binding)?;
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if has_unsettled_interaction_for(&transaction, agent_id)? {
        return Err("agent has an unresolved delivery or decision".into());
    }
    let updated = transaction.execute(
            "UPDATE agent_lifecycle_intents SET revision = ?3,
                 dormancy_binding = ?4, dormancy_host = ?5, dormancy_runtime_generation = ?6,
                 pause_stop_confirmed = 0, pause_hold_acquisition = ?7
             WHERE agent_id = ?1 AND revision = ?2 AND intent = 'active' AND dormancy_binding IS NULL
               AND NOT EXISTS (SELECT 1 FROM remote_draft_presence WHERE agent_id = ?1 AND discarded = 0)",
            params![agent_id, expected_revision, revision, encoded, target.host_incarnation.as_slice(), target.runtime_generation, hold_acquisition],
    )?;
    if updated != 1 {
        return Err("agent intent changed before dormancy".into());
    }
    transaction.commit()?;
    Ok(AgentLifecycleRecord {
        revision,
        intent: AgentLifecycleIntent::Active,
        pause_stop_confirmed: false,
        pause_target: Some(target),
        dormant: true,
    })
}

/// Read only the binding whose exact policy stop was verified.
pub fn load_dormancy_restore_binding(
    agent_id: &str,
    revision: i64,
) -> Result<Option<DormancyBinding>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| read_restore_binding(conn, agent_id, revision))
}

/// Clear a dormant binding only after the exact replacement's roster and
/// metadata have been admitted. Checking the stored binding and advancing the
/// revision are one transaction.
pub fn complete_dormancy_restore(
    agent_id: &str,
    revision: i64,
    binding: &DormancyBinding,
) -> Result<(), Box<dyn Error>> {
    crate::db::get_db_conn(|conn| complete_restore(conn, agent_id, revision, binding))
}

fn complete_restore(
    conn: &Connection,
    agent_id: &str,
    revision: i64,
    binding: &DormancyBinding,
) -> Result<(), Box<dyn Error>> {
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if read_restore_binding(&transaction, agent_id, revision)?.as_ref() != Some(binding) {
        return Err("the admitted runtime does not match the dormant owner".into());
    }
    let next = revision
        .checked_add(1)
        .ok_or("agent lifecycle revision exhausted")?;
    transaction.execute(
        "UPDATE agent_lifecycle_intents SET revision = ?3, pause_stop_confirmed = 0,
         pause_hold_acquisition = NULL, dormancy_binding = NULL, dormancy_host = NULL,
         dormancy_runtime_generation = NULL WHERE agent_id = ?1 AND revision = ?2",
        params![agent_id, revision, next],
    )?;
    transaction.commit()?;
    Ok(())
}

fn read_restore_binding(
    conn: &Connection,
    agent_id: &str,
    revision: i64,
) -> Result<Option<DormancyBinding>, Box<dyn Error>> {
    let encoded = conn
        .query_row(
            "SELECT dormancy_binding FROM agent_lifecycle_intents
             WHERE agent_id = ?1 AND revision = ?2 AND intent = 'active'
               AND dormancy_binding IS NOT NULL AND pause_stop_confirmed = 1",
            params![agent_id, revision],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    encoded
        .map(|value| serde_json::from_str(&value).map_err(Into::into))
        .transpose()
}

/// Record verified closure for the exact Pause request that owns the stop.
pub fn confirm_agent_pause_stop(
    agent_id: &str,
    revision: i64,
    target: PauseTarget,
) -> Result<(), Box<dyn Error>> {
    crate::db::get_db_conn(|conn| confirm_pause_stop(conn, agent_id, revision, target))
}

/// Attach the acquisition that fenced the exact paused runtime's saved conversation.
pub fn bind_agent_pause_hold(
    agent_id: &str,
    revision: i64,
    acquisition_id: &str,
) -> Result<(), Box<dyn Error>> {
    crate::db::get_db_conn(|conn| bind_pause_hold(conn, agent_id, revision, acquisition_id))
}

/// Read the exact hold bound to a verified Pause revision, if one exists.
pub fn load_verified_pause_hold(
    agent_id: &str,
    revision: i64,
) -> Result<Option<String>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| {
        Ok(conn.query_row(
            "SELECT pause_hold_acquisition FROM agent_lifecycle_intents
             WHERE agent_id = ?1 AND revision = ?2 AND (intent = 'paused' OR dormancy_binding IS NOT NULL)
               AND pause_stop_confirmed = 1",
            params![agent_id, revision],
            |row| row.get::<_, Option<String>>(0),
        ).optional()?.flatten())
    })
}

/// Read the recovery acquisition bound to one pending policy retirement.
pub fn load_pending_dormancy_hold(
    agent_id: &str,
    revision: i64,
) -> Result<Option<String>, Box<dyn Error>> {
    crate::db::get_db_conn(|conn| pending_dormancy_hold(conn, agent_id, revision))
}

fn pending_dormancy_hold(
    conn: &Connection,
    agent_id: &str,
    revision: i64,
) -> Result<Option<String>, Box<dyn Error>> {
    Ok(conn.query_row(
            "SELECT pause_hold_acquisition FROM agent_lifecycle_intents
             WHERE agent_id = ?1 AND revision = ?2 AND dormancy_binding IS NOT NULL AND pause_stop_confirmed = 0",
            params![agent_id, revision],
            |row| row.get::<_, Option<String>>(0),
        ).optional()?.flatten())
}

/// Persist the exact operator-verified exit while the old conversation hold is
/// still owned by its release transaction. A failed release retains its fence.
pub fn confirm_agent_pause_from_verified_hold(
    agent_id: &str,
    acquisition_id: &str,
) -> Result<(), Box<dyn Error>> {
    crate::db::get_db_conn(|conn| confirm_pause_from_verified_hold(conn, agent_id, acquisition_id))
}

pub(crate) fn read_intent(
    conn: &Connection,
    agent_id: &str,
) -> Result<Option<AgentLifecycleRecord>, Box<dyn Error>> {
    let row = conn
        .query_row(
            "SELECT revision, intent, pause_stop_confirmed, COALESCE(pause_host, dormancy_host),
                    COALESCE(pause_runtime_generation, dormancy_runtime_generation), dormancy_binding IS NOT NULL
             FROM agent_lifecycle_intents
             WHERE agent_id = ?1",
            [agent_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get(2)?, row.get::<_, Option<[u8; 16]>>(3)?, row.get::<_, Option<u64>>(4)?, row.get(5)?)),
        )
        .optional()?;
    row.map(
        |(revision, intent, pause_stop_confirmed, pause_host, runtime_generation, dormant)| {
            let intent = AgentLifecycleIntent::parse(&intent)?;
            if dormant
                && (intent != AgentLifecycleIntent::Active
                    || pause_host.is_none()
                    || runtime_generation.is_none())
            {
                return Err("invalid dormant runtime record".into());
            }
            Ok(AgentLifecycleRecord {
                revision,
                intent,
                pause_stop_confirmed,
                dormant,
                pause_target: pause_host.map(|host_incarnation| PauseTarget {
                    host_incarnation,
                    runtime_generation,
                }),
            })
        },
    )
    .transpose()
}

fn advance_intent(
    conn: &Connection,
    agent_id: &str,
    expected_revision: Option<i64>,
    intent: AgentLifecycleIntent,
    pause_target: Option<PauseTarget>,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    advance_intent_with_roster_proof(
        conn,
        agent_id,
        expected_revision,
        intent,
        pause_target,
        false,
    )
}

fn advance_intent_with_roster_proof(
    conn: &Connection,
    agent_id: &str,
    expected_revision: Option<i64>,
    intent: AgentLifecycleIntent,
    pause_target: Option<PauseTarget>,
    roster_stop_confirmed: bool,
) -> Result<AgentLifecycleRecord, Box<dyn Error>> {
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = read_intent(&transaction, agent_id)?;
    let current_revision = current.map(|record| record.revision);
    if current_revision != expected_revision {
        return Err("agent lifecycle intent changed".into());
    }
    if current.is_some_and(|record| {
        record.dormant && (!record.pause_stop_confirmed || intent == AgentLifecycleIntent::Active)
    }) {
        return Err("dormancy requires an exact verified stop and scoped restore".into());
    }
    if let Some(record) = current.filter(|record| record.intent == AgentLifecycleIntent::Paused) {
        if !record.pause_stop_confirmed
            || crate::db::registered_dispatch::has_unclosed_pause_stops(
                &transaction,
                agent_id,
                record.revision,
            )?
        {
            return Err("the previous Pause still has unverified execution ownership".into());
        }
    }
    let revision = current_revision
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("agent lifecycle revision exhausted")?;
    transaction.execute(
        "INSERT INTO agent_lifecycle_intents (
             agent_id, revision, intent, pause_host, pause_runtime_generation, pause_stop_confirmed
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (agent_id) DO UPDATE SET
             revision = excluded.revision, intent = excluded.intent,
             pause_stop_confirmed = excluded.pause_stop_confirmed,
             pause_host = excluded.pause_host, pause_runtime_generation = excluded.pause_runtime_generation,
             pause_hold_acquisition = NULL, dormancy_binding = NULL,
             dormancy_host = NULL, dormancy_runtime_generation = NULL",
        params![agent_id, revision, intent.as_str(), pause_target.as_ref().map(|target| target.host_incarnation.as_slice()), pause_target.and_then(|target| target.runtime_generation), roster_stop_confirmed],
    )?;
    if intent == AgentLifecycleIntent::Paused {
        crate::db::registered_dispatch::request_pause_stops(&transaction, agent_id, revision)?;
    }
    let stop_confirmed = roster_stop_confirmed
        && !crate::db::registered_dispatch::has_unclosed_pause_stops(
            &transaction,
            agent_id,
            revision,
        )?;
    transaction.commit()?;
    Ok(AgentLifecycleRecord {
        revision,
        intent,
        pause_stop_confirmed: stop_confirmed,
        pause_target,
        dormant: false,
    })
}

fn confirm_pause_stop(
    conn: &Connection,
    agent_id: &str,
    revision: i64,
    target: PauseTarget,
) -> Result<(), Box<dyn Error>> {
    let updated = conn.execute(
        "UPDATE agent_lifecycle_intents SET pause_stop_confirmed = 1
         WHERE agent_id = ?1 AND revision = ?2 AND (intent = 'paused' OR dormancy_binding IS NOT NULL)
           AND COALESCE(pause_host, dormancy_host) = ?3
           AND COALESCE(pause_runtime_generation, dormancy_runtime_generation) IS ?4",
        params![
            agent_id,
            revision,
            target.host_incarnation.as_slice(),
            target.runtime_generation
        ],
    )?;
    if updated != 1 {
        return Err("agent pause changed before stop confirmation".into());
    }
    Ok(())
}

fn bind_pause_hold(
    conn: &Connection,
    agent_id: &str,
    revision: i64,
    acquisition_id: &str,
) -> Result<(), Box<dyn Error>> {
    let updated = conn.execute(
        "UPDATE agent_lifecycle_intents SET pause_hold_acquisition = ?3
         WHERE agent_id = ?1 AND revision = ?2 AND (intent = 'paused' OR dormancy_binding IS NOT NULL)
           AND pause_stop_confirmed = 0
           AND (pause_hold_acquisition IS NULL OR pause_hold_acquisition = ?3)",
        params![agent_id, revision, acquisition_id],
    )?;
    if updated != 1 {
        return Err("agent pause changed before binding the old owner hold".into());
    }
    Ok(())
}

fn confirm_pause_from_verified_hold(
    conn: &Connection,
    agent_id: &str,
    acquisition_id: &str,
) -> Result<(), Box<dyn Error>> {
    conn.execute(
        "UPDATE agent_lifecycle_intents SET pause_stop_confirmed = 1
         WHERE agent_id = ?1 AND (intent = 'paused' OR dormancy_binding IS NOT NULL)
           AND pause_hold_acquisition = ?2",
        params![agent_id, acquisition_id],
    )?;
    Ok(())
}

mod pause_recovery;
pub use pause_recovery::{
    confirm_unbound_pause_recovery, inspect_unbound_pause, UnboundPauseRecovery,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{
        InteractionBodyRef, InteractionKind, InteractionRecord, InteractionStatus,
        InteractionTriggerPolicy,
    };

    fn synthetic_dormancy_binding() -> DormancyBinding {
        DormancyBinding {
            provider: "codex".into(),
            provider_session_id: "synthetic-thread".into(),
            settings_fingerprint: "synthetic-settings".into(),
        }
    }

    #[test]
    fn remote_draft_tombstones_fence_late_attach_and_preserve_other_editors() {
        let db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        assert_eq!(
            discard_remote_draft(&db, "agent", "device-a", "pending", None).unwrap(),
            None
        );
        assert!(update_remote_draft(&db, "agent", "device-a", "pending", 7, true).is_err());
        update_remote_draft(&db, "agent", "device-a", "editor", 7, true).unwrap();
        update_remote_draft(&db, "agent", "device-a", "another-editor", 8, true).unwrap();
        assert_eq!(
            read_remote_draft_generation(&db, "agent", "device-b", "editor").unwrap(),
            None
        );
        assert!(update_remote_draft(&db, "agent", "device-a", "editor", 8, true).is_err());
        assert_eq!(
            discard_remote_draft(&db, "agent", "device-a", "editor", Some(7)).unwrap(),
            Some(7)
        );
        assert_eq!(
            read_remote_draft_generation(&db, "agent", "device-a", "editor").unwrap(),
            None
        );
        assert!(update_remote_draft(&db, "agent", "device-a", "editor", 7, true).is_err());
        assert_eq!(
            read_remote_draft_generation(&db, "agent", "device-a", "another-editor").unwrap(),
            Some(8)
        );
    }

    #[test]
    fn dormancy_refuses_unresolved_decisions() {
        let db = Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&db).unwrap();
        let active =
            advance_intent(&db, "agent", None, AgentLifecycleIntent::Active, None).unwrap();
        let target = PauseTarget {
            host_incarnation: [1; 16],
            runtime_generation: Some(7),
        };
        let binding = synthetic_dormancy_binding();
        let mut decision = InteractionRecord {
            id: "pending-decision".into(),
            kind: InteractionKind::Notification,
            sender_session_id: Some("agent".into()),
            target_session_ids: Vec::new(),
            status: InteractionStatus::AwaitingReply,
            trigger_policy: InteractionTriggerPolicy::ReplyRequired,
            body_ref: InteractionBodyRef::Inline {
                body: "synthetic approval".into(),
            },
            parent_interaction_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            completed_at: None,
        };
        crate::db::upsert_interaction_record_with_conn(&db, &decision).unwrap();
        assert!(
            record_dormancy(&db, "agent", active.revision, target, &binding, "old-owner").is_err()
        );
        decision.status = InteractionStatus::Completed;
        crate::db::upsert_interaction_record_with_conn(&db, &decision).unwrap();
        assert!(
            record_dormancy(&db, "agent", active.revision, target, &binding, "old-owner").is_ok()
        );
    }

    #[test]
    fn dormancy_reopens_without_restore_authority_until_the_exact_stop_is_verified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        // Build the production schema once without measuring unrelated disk
        // migrations. Retirement and both reopen boundaries still use the file.
        let schema = Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&schema).unwrap();
        schema
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let first = Connection::open(&path).unwrap();
        let active =
            advance_intent(&first, "agent", None, AgentLifecycleIntent::Active, None).unwrap();
        let target = PauseTarget {
            host_incarnation: [1; 16],
            runtime_generation: Some(7),
        };
        let binding = synthetic_dormancy_binding();
        update_remote_draft(&first, "agent", "device-a", "editor", 7, true).unwrap();
        drop(first);
        let after_disconnect = Connection::open(&path).unwrap();
        assert_eq!(
            read_remote_draft_generation(&after_disconnect, "agent", "device-a", "editor").unwrap(),
            Some(7)
        );
        assert!(record_dormancy(
            &after_disconnect,
            "agent",
            active.revision,
            target,
            &binding,
            "old-owner"
        )
        .is_err());
        assert_eq!(
            discard_remote_draft(&after_disconnect, "agent", "device-a", "editor", Some(7))
                .unwrap(),
            Some(7)
        );
        let dormant = record_dormancy(
            &after_disconnect,
            "agent",
            active.revision,
            target,
            &binding,
            "old-owner",
        )
        .unwrap();
        assert_eq!(dormant.intent, active.intent);
        assert!(dormant.dormant);
        assert!(active.permits_regular_activation());
        assert!(!dormant.permits_regular_activation());
        assert!(record_dormancy(
            &after_disconnect,
            "agent",
            active.revision,
            target,
            &binding,
            "old-owner"
        )
        .is_err());
        drop(after_disconnect);

        let recovery = Connection::open(&path).unwrap();
        migrate(&recovery).unwrap();
        assert_eq!(read_intent(&recovery, "agent").unwrap(), Some(dormant));
        assert_eq!(
            pending_dormancy_hold(&recovery, "agent", dormant.revision)
                .unwrap()
                .as_deref(),
            Some("old-owner")
        );
        assert_eq!(
            read_restore_binding(&recovery, "agent", dormant.revision).unwrap(),
            None
        );
        assert!(advance_intent(
            &recovery,
            "agent",
            Some(dormant.revision),
            AgentLifecycleIntent::Active,
            None
        )
        .is_err());
        let stale = PauseTarget {
            runtime_generation: Some(6),
            ..target
        };
        assert!(confirm_pause_stop(&recovery, "agent", dormant.revision, stale).is_err());
        confirm_pause_from_verified_hold(&recovery, "agent", "other-owner").unwrap();
        assert_eq!(
            read_restore_binding(&recovery, "agent", dormant.revision).unwrap(),
            None
        );

        confirm_pause_from_verified_hold(&recovery, "agent", "old-owner").unwrap();
        assert_eq!(
            read_restore_binding(&recovery, "agent", dormant.revision).unwrap(),
            Some(binding.clone())
        );
        assert!(advance_intent(
            &recovery,
            "agent",
            Some(dormant.revision),
            AgentLifecycleIntent::Active,
            None,
        )
        .is_err());
        let different = DormancyBinding {
            settings_fingerprint: "changed-settings".into(),
            ..binding.clone()
        };
        assert!(complete_restore(&recovery, "agent", dormant.revision, &different).is_err());
        assert_eq!(
            read_restore_binding(&recovery, "agent", dormant.revision).unwrap(),
            Some(binding.clone())
        );
        complete_restore(&recovery, "agent", dormant.revision, &binding).unwrap();
        let resumed = read_intent(&recovery, "agent").unwrap().unwrap();
        assert!(!resumed.dormant);
        assert!(resumed.permits_regular_activation());
        assert_eq!(
            read_restore_binding(&recovery, "agent", dormant.revision).unwrap(),
            None
        );
    }

    #[test]
    fn pause_and_exact_dispatch_stops_commit_together_and_require_each_closure() {
        use crate::db::registered_dispatch::has_unclosed_pause_stops;

        let db = Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&db).unwrap();
        let active =
            advance_intent(&db, "agent", None, AgentLifecycleIntent::Active, None).unwrap();
        let target = PauseTarget {
            host_incarnation: [1; 16],
            runtime_generation: Some(7),
        };
        for (attempt, agent, provider, closure) in [
            ("codex", "agent", "codex", None),
            ("headless", "agent", "claude", None),
            ("closed", "agent", "claude", Some("process_closed")),
            ("outside", "other", "codex", None),
        ] {
            db.execute(
                "INSERT INTO registered_dispatch_attempts (
                    id, interaction_id, agent_id, provider, resume_session, lease_kind,
                    lease_owner, lease_acquisition, mode, effect, closure, owner_incarnation
                 ) VALUES (?1, ?1, ?2, ?3, '', 'automation_run', ?1, ?1,
                           'standalone', 'possible', ?4, ?5)",
                params![
                    attempt,
                    agent,
                    provider,
                    closure,
                    target.host_incarnation.as_slice()
                ],
            )
            .unwrap();
        }

        db.execute_batch(
            "CREATE TEMP TRIGGER fail_pause_stop BEFORE INSERT ON registered_dispatch_pause_stops
             WHEN NEW.attempt_id = 'headless' BEGIN SELECT RAISE(ABORT, 'fixture fault'); END;",
        )
        .unwrap();
        let pause = || {
            advance_intent(
                &db,
                "agent",
                Some(active.revision),
                AgentLifecycleIntent::Paused,
                Some(target),
            )
        };
        assert!(pause().is_err());
        assert_eq!(read_intent(&db, "agent").unwrap(), Some(active));
        assert!(!has_unclosed_pause_stops(&db, "agent", active.revision + 1).unwrap());
        db.execute_batch("DROP TRIGGER fail_pause_stop").unwrap();

        let paused = pause().unwrap();
        let captured: Vec<String> = db
            .prepare("SELECT attempt_id FROM registered_dispatch_pause_stops ORDER BY attempt_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(captured, ["codex", "headless"]);
        confirm_pause_stop(&db, "agent", paused.revision, target).unwrap();
        db.execute(
            "UPDATE registered_dispatch_attempts SET closure = 'process_closed'
             WHERE id IN ('headless', 'outside')",
            [],
        )
        .unwrap();
        assert!(has_unclosed_pause_stops(&db, "agent", paused.revision).unwrap());
        assert!(advance_intent(
            &db,
            "agent",
            Some(paused.revision),
            AgentLifecycleIntent::Active,
            None
        )
        .is_err());
        db.execute(
            "UPDATE registered_dispatch_attempts SET closure = 'process_closed' WHERE id = 'codex'",
            [],
        )
        .unwrap();
        assert!(!has_unclosed_pause_stops(&db, "agent", paused.revision).unwrap());
        assert!(advance_intent(
            &db,
            "agent",
            Some(paused.revision),
            AgentLifecycleIntent::Active,
            None
        )
        .is_ok());
    }

    #[test]
    fn pause_survives_reopen_and_resume_does_not_validate_old_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let schema = Connection::open_in_memory().unwrap();
        crate::db::run_migrations(&schema).unwrap();
        schema
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let first_owner = Connection::open(&path).unwrap();
        assert_eq!(read_intent(&first_owner, "agent-a").unwrap(), None);

        let active = advance_intent(
            &first_owner,
            "agent-a",
            None,
            AgentLifecycleIntent::Active,
            None,
        )
        .unwrap();
        let target = PauseTarget {
            host_incarnation: [1; 16],
            runtime_generation: Some(7),
        };
        let paused = advance_intent(
            &first_owner,
            "agent-a",
            Some(active.revision),
            AgentLifecycleIntent::Paused,
            Some(target),
        )
        .unwrap();
        assert!(!paused.permits_regular_activation());
        drop(first_owner);

        let replacement = Connection::open(&path).unwrap();
        assert_eq!(read_intent(&replacement, "agent-a").unwrap(), Some(paused));
        assert!(!paused.pause_stop_confirmed);
        assert!(advance_intent(
            &replacement,
            "agent-a",
            Some(active.revision),
            AgentLifecycleIntent::Active,
            None,
        )
        .is_err());
        assert_eq!(read_intent(&replacement, "agent-a").unwrap(), Some(paused));
        let successor = PauseTarget {
            host_incarnation: [2; 16],
            ..target
        };
        assert!(confirm_pause_stop(&replacement, "agent-a", paused.revision, successor).is_err());
        bind_pause_hold(&replacement, "agent-a", paused.revision, "captured-hold").unwrap();
        assert!(
            bind_pause_hold(&replacement, "agent-a", paused.revision, "replacement-hold").is_err()
        );
        confirm_pause_from_verified_hold(&replacement, "agent-a", "replacement-hold").unwrap();
        assert_eq!(read_intent(&replacement, "agent-a").unwrap(), Some(paused));
        confirm_pause_from_verified_hold(&replacement, "agent-a", "captured-hold").unwrap();
        assert!(
            read_intent(&replacement, "agent-a")
                .unwrap()
                .unwrap()
                .pause_stop_confirmed
        );
        let resumed = advance_intent(
            &replacement,
            "agent-a",
            Some(paused.revision),
            AgentLifecycleIntent::Active,
            None,
        )
        .unwrap();
        assert_eq!(resumed.intent, active.intent);
        assert!(resumed.revision > paused.revision);
        assert!(!resumed.pause_stop_confirmed);
        assert!(confirm_pause_stop(&replacement, "agent-a", paused.revision, target).is_err());
        confirm_pause_from_verified_hold(&replacement, "agent-a", "captured-hold").unwrap();
        assert_eq!(read_intent(&replacement, "agent-a").unwrap(), Some(resumed));
        assert_eq!(read_intent(&replacement, "agent-b").unwrap(), None);
    }
}
