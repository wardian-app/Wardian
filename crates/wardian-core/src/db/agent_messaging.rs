//! V2 canonical delivery metadata and the task-turn terminal outbox.
use crate::agent_messaging::{
    AgentMessage, AgentMessagePage, AgentMessagingError as Error, TaskDeliveryOwner,
    MAX_MESSAGE_BYTES,
};
use crate::control::{
    InteractionBodyRef, InteractionKind, InteractionRecord, InteractionStatus,
    InteractionTriggerPolicy, ReplyStatus, StructuredReply,
};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Error>;
mod caller_threads;
mod detached_turns;
pub use detached_turns::close_detached_task_turn;
mod provider_claims;
mod task_turns;
pub use caller_threads::{
    prepare_codex_task_root, publish_provider_thread_progress, reply_with_provider_thread,
    ProviderThreadCaller, ProviderThreadProgress, ProviderThreadProgressInput, ProviderThreadReply,
};
pub use provider_claims::{
    claim_information, claim_reply_continuation, claim_wakeable_information,
    fence_conversation_deliveries, information_highwater, message_context, owns_claim,
    pending_information, pending_reply_continuations, pending_wakeable_information,
    release_before_write, reply_continuation_is_pending, set_reply_continuation_state,
    stale_wakeable_information,
};
pub use task_turns::{
    abandon_task_turn_observations, bind_task_turn, host_turn_settled, mark_task_turn_uncertain,
    pending_task_turn_bindings, publish_task_turn_outcome, record_task_delivery_receipt,
    record_task_turn_outcome, recover_task_turn_outcomes, task_turn_information,
    TaskDeliveryReceipt, TaskReceiptSource, TaskTurnBinding,
};

/// Availability is append-only and never backfilled from legacy interactions.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_message_delivery (
        interaction_id TEXT PRIMARY KEY, sender TEXT NOT NULL, recipient TEXT NOT NULL,
        operation TEXT NOT NULL, idempotency_key TEXT, fingerprint TEXT NOT NULL,
        owner TEXT NOT NULL, generation INTEGER NOT NULL, claim_token TEXT,
        requester_provider TEXT, requester_conversation_id TEXT,
        requester_generation INTEGER, continuation_state TEXT,
        wake_on_admission INTEGER, recipient_provider TEXT,
        recipient_conversation_id TEXT, recipient_generation INTEGER,
        UNIQUE(sender, operation, idempotency_key));
        CREATE TABLE IF NOT EXISTS agent_message_availability (
        sequence INTEGER PRIMARY KEY AUTOINCREMENT, recipient TEXT NOT NULL,
        interaction_id TEXT NOT NULL, UNIQUE(recipient, interaction_id));
        CREATE INDEX IF NOT EXISTS agent_message_recipient_sequence
        ON agent_message_availability(recipient, sequence);
        CREATE TABLE IF NOT EXISTS agent_message_cursors (
        token TEXT PRIMARY KEY, recipient TEXT NOT NULL, sequence INTEGER NOT NULL,
        UNIQUE(recipient, sequence));
        CREATE TABLE IF NOT EXISTS agent_message_host_tasks (
        interaction_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, node TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS agent_message_ack (
        recipient TEXT PRIMARY KEY, sequence INTEGER NOT NULL DEFAULT 0);",
    )?;
    ensure_delivery_column(conn, "requester_provider", "TEXT")?;
    ensure_delivery_column(conn, "requester_conversation_id", "TEXT")?;
    ensure_delivery_column(conn, "requester_generation", "INTEGER")?;
    ensure_delivery_column(conn, "continuation_state", "TEXT")?;
    ensure_delivery_column(conn, "wake_on_admission", "INTEGER")?;
    ensure_delivery_column(conn, "recipient_provider", "TEXT")?;
    ensure_delivery_column(conn, "recipient_conversation_id", "TEXT")?;
    ensure_delivery_column(conn, "recipient_generation", "INTEGER")?;
    ensure_delivery_column(conn, "host_deadline_ms", "INTEGER")?;
    ensure_delivery_column(conn, "host_revision", "INTEGER")?;
    conn.execute(
        "UPDATE agent_message_delivery
         SET continuation_state='blocked_legacy_uncertain'
         WHERE operation='reply'
           AND (requester_provider IS NULL OR trim(requester_provider)=''
                OR requester_conversation_id IS NULL OR trim(requester_conversation_id)=''
                OR requester_generation IS NULL OR requester_generation<=0)
           AND (continuation_state IS NULL OR continuation_state IN
                ('pending','waiting_busy','waiting_paused','waiting_identity'))",
        [],
    )?;
    detached_turns::migrate(conn)?;
    task_turns::migrate(conn)
}

fn ensure_delivery_column(
    conn: &Connection,
    column: &str,
    declaration: &str,
) -> rusqlite::Result<()> {
    let columns = {
        let mut statement = conn.prepare("PRAGMA table_info(agent_message_delivery)")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
        let columns = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        columns
    };
    if !columns.iter().any(|existing| existing == column) {
        // Both identifiers are fixed by this module; values never enter SQL text.
        conn.execute_batch(&format!(
            "ALTER TABLE agent_message_delivery ADD COLUMN {column} {declaration}"
        ))?;
    }
    Ok(())
}

/// Run against Wardian's existing serialized database connection.
pub fn with_db<T>(f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    super::get_db_conn(|conn| Ok(f(conn)))
        .map_err(|error| Error::new("storage_error", error.to_string()))?
}

/// Admission is unclaimed; receive and scheduler compete at delivery time.
pub struct Admission<'a> {
    pub sender: &'a str,
    pub recipient: &'a str,
    pub message: &'a str,
    pub idempotency_key: Option<&'a str>,
    pub task: bool,
    pub generation: u64,
}

/// Durable provider identity for the managed requester at followup admission.
/// Runtime generation is retained as an observation, while conversation identity
/// is the recovery fence across ordinary process restores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequesterOrigin {
    pub provider: String,
    pub conversation_id: String,
    pub generation: u64,
}

/// Durable provider conversation binding for an automatically delivered
/// informational message. Runtime generation is retained as evidence; the
/// conversation ID is the restart-safe lifecycle fence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientOrigin {
    pub provider: String,
    pub conversation_id: String,
    pub generation: u64,
}

fn validate_requester_origin(origin: &RequesterOrigin) -> Result<()> {
    if origin.provider.trim().is_empty()
        || origin.conversation_id.trim().is_empty()
        || origin.generation == 0
        || i64::try_from(origin.generation).is_err()
    {
        return Err(Error::new(
            "invalid_requester_origin",
            "Requester origin requires a provider, durable conversation ID, and positive generation.",
        ));
    }
    Ok(())
}

fn validate_recipient_origin(origin: &RecipientOrigin) -> Result<()> {
    if origin.provider.trim().is_empty()
        || origin.conversation_id.trim().is_empty()
        || origin.generation == 0
        || i64::try_from(origin.generation).is_err()
    {
        return Err(Error::new(
            "invalid_recipient_origin",
            "Recipient origin requires a provider, durable conversation ID, and positive generation.",
        ));
    }
    Ok(())
}

/// Load an exact durable requester binding. Partial rows fail closed as corrupt
/// legacy state rather than being guessed into a conversation.
pub fn requester_origin(conn: &Connection, id: &str) -> Result<Option<RequesterOrigin>> {
    let (provider, conversation_id, generation): (Option<String>, Option<String>, Option<i64>) =
        conn.query_row(
            "SELECT requester_provider,requester_conversation_id,requester_generation
             FROM agent_message_delivery WHERE interaction_id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    match (provider, conversation_id, generation) {
        (None, None, None) => Ok(None),
        (Some(provider), Some(conversation_id), Some(generation))
            if !provider.trim().is_empty()
                && !conversation_id.trim().is_empty()
                && generation > 0 =>
        {
            Ok(Some(RequesterOrigin {
                provider,
                conversation_id,
                generation: generation as u64,
            }))
        }
        _ => Err(Error::new(
            "invalid_requester_origin",
            "Stored requester origin is incomplete or invalid.",
        )),
    }
}

/// Load an exact durable recipient binding. Partial rows fail closed.
pub fn recipient_origin(conn: &Connection, id: &str) -> Result<Option<RecipientOrigin>> {
    let (provider, conversation_id, generation): (Option<String>, Option<String>, Option<i64>) =
        conn.query_row(
            "SELECT recipient_provider,recipient_conversation_id,recipient_generation
             FROM agent_message_delivery WHERE interaction_id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    match (provider, conversation_id, generation) {
        (None, None, None) => Ok(None),
        (Some(provider), Some(conversation_id), Some(generation))
            if !provider.trim().is_empty()
                && !conversation_id.trim().is_empty()
                && generation > 0 =>
        {
            Ok(Some(RecipientOrigin {
                provider,
                conversation_id,
                generation: generation as u64,
            }))
        }
        _ => Err(Error::new(
            "invalid_recipient_origin",
            "Stored recipient origin is incomplete or invalid.",
        )),
    }
}

pub struct Admitted {
    pub record: InteractionRecord,
    pub owner: TaskDeliveryOwner,
    pub duplicate: bool,
    pub delivery_state: String,
}

pub fn validate_message(message: &str) -> Result<()> {
    if message.trim().is_empty() || message.len() > MAX_MESSAGE_BYTES {
        return Err(Error::new(
            "invalid_message",
            "Message must contain text and be at most 64 KiB.",
        ));
    }
    Ok(())
}

pub fn admit(conn: &Connection, request: Admission<'_>) -> Result<Admitted> {
    admit_with_host_and_origin(conn, request, None, None)
}

/// Admit a managed informational message with server-owned wake eligibility
/// and recipient conversation identity in the canonical transaction.
pub fn admit_with_wake_on_admission(
    conn: &Connection,
    request: Admission<'_>,
    recipient_origin: Option<&RecipientOrigin>,
) -> Result<Admitted> {
    if request.task {
        return Err(Error::new(
            "invalid_wake_policy",
            "Only informational messages can carry wake-on-admission eligibility.",
        ));
    }
    if let Some(origin) = recipient_origin {
        validate_recipient_origin(origin)?;
    }
    admit_with_metadata(conn, request, None, None, recipient_origin, true, None)
}

/// Admit a managed followup while atomically binding the requester's durable
/// provider conversation to the canonical task record.
pub fn admit_with_requester_origin(
    conn: &Connection,
    request: Admission<'_>,
    origin: Option<&RequesterOrigin>,
) -> Result<Admitted> {
    if !request.task && origin.is_some() {
        return Err(Error::new(
            "invalid_requester_origin",
            "Requester origin can only bind a followup task.",
        ));
    }
    if let Some(origin) = origin {
        validate_requester_origin(origin)?;
    }
    admit_with_host_and_origin(conn, request, None, origin)
}

/// Legacy fixture shorthand. Production admission always supplies the
/// original deadline and lifecycle revision with its chosen policy.
#[cfg(test)]
pub(crate) fn admit_host_automation_task(
    conn: &Connection,
    run_id: &str,
    node: &str,
    recipient: &str,
    message: &str,
    generation: u64,
) -> Result<Admitted> {
    admit_host_task(
        conn,
        (run_id, node),
        recipient,
        message,
        generation,
        HostAdmission {
            mode: HostTaskMode::Queue,
            deadline_ms: i64::MAX,
            revision: None,
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HostTaskMode {
    /// Preserve each request in the mailbox until it can claim the conversation.
    Queue,
    /// The insertion itself must win the recipient's vacant slot.
    IfVacant,
}

pub const HOST_TASK_BUSY: &str = "host_task_busy";

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskAdmission {
    VacantHost,
    QueuedHost,
    Peer,
}

/// Serialize host visits with competing task claims. Two ordinary peers
/// retain the existing native steering policy. Pending host rows keep their
/// place against new vacancy requests, without blocking their own claim.
///
/// A Codex root is prepared before the write, so even a reply before the
/// acknowledgement cannot release it. The existing turn outbox is the sole
/// positive closure witness. Lost observations and mismatched bindings hold.
/// Transports without a turn binding keep their existing task-level result
/// semantics. They never acquire a synthetic turn reservation.
fn task_occupied(
    conn: &Connection,
    recipient: &str,
    contender: TaskAdmission,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT (?2 AND EXISTS(SELECT 1 FROM agent_message_detached_turns WHERE recipient=?1))
         OR EXISTS(
            SELECT 1 FROM agent_message_availability a
            JOIN agent_message_delivery d ON d.interaction_id=a.interaction_id
            LEFT JOIN agent_message_host_tasks h ON h.interaction_id=d.interaction_id
            LEFT JOIN agent_message_task_turns b ON b.request_id=d.interaction_id
            WHERE a.recipient=?1 AND d.recipient=?1 AND d.operation='followup_task'
              AND (?2 OR h.interaction_id IS NOT NULL)
              AND CASE
                WHEN b.request_id IS NOT NULL THEN NOT COALESCE(
                    b.settlement IN ('outcome_recorded','published')
                    AND d.owner='provider_accepted' AND b.claim_token=d.claim_token
                    AND b.generation=d.generation AND b.recipient=d.recipient
                    AND b.provider='codex' AND length(trim(b.provider_turn_id))>0
                    AND length(trim(b.provider_session_id))>0
                    AND ((d.recipient_provider IS NULL AND d.recipient_generation IS NULL
                          AND d.recipient_conversation_id IS NULL) OR (
                        d.recipient_provider=b.provider AND d.recipient_generation=b.generation
                        AND d.recipient_conversation_id=b.provider_session_id)), 0)
                WHEN d.owner IN ('failed','failed_before_submit','receiver_available') THEN 0
                WHEN d.owner='pending' THEN ?3 AND h.interaction_id IS NOT NULL
                    AND NOT EXISTS (SELECT 1 FROM structured_replies r WHERE r.request_id=d.interaction_id)
                WHEN d.recipient_provider='codex' THEN 1
                ELSE (d.owner='dispatching' OR (?2 AND h.interaction_id IS NOT NULL))
                    AND NOT EXISTS (SELECT 1 FROM structured_replies r WHERE r.request_id=d.interaction_id)
              END
        )",
        params![recipient,contender != TaskAdmission::Peer,contender == TaskAdmission::VacantHost],|row|row.get(0)
    )
}

/// Limits fixed at live route selection. The deadline is UTC milliseconds.
/// Only the original process holds the complementary monotonic permit.
#[derive(Clone, Copy)]
pub struct HostAdmission {
    pub mode: HostTaskMode,
    pub deadline_ms: i64,
    pub revision: Option<i64>,
}

fn check_host_window(
    conn: &Connection,
    recipient: &str,
    deadline_ms: i64,
    revision: Option<i64>,
) -> Result<()> {
    if chrono::Utc::now().timestamp_millis() >= deadline_ms {
        return Err(Error::new(
            "deadline_expired",
            "Live automation deadline expired.",
        ));
    }
    let record = crate::agent_lifecycle_intent::read_intent(conn, recipient)
        .map_err(|e| Error::new("storage_error", e.to_string()))?;
    if record.is_some_and(|r| !r.permits_regular_activation())
        || record.map(|r| r.revision) != revision
    {
        return Err(Error::new(
            "stale_claim",
            "Agent lifecycle changed before admission.",
        ));
    }
    Ok(())
}

/// Check and reserve in the insertion transaction. Equal requests from
/// separate workflow visits always receive independent interaction IDs.
pub fn admit_host_task(
    conn: &Connection,
    (run_id, node): (&str, &str),
    recipient: &str,
    message: &str,
    generation: u64,
    window: HostAdmission,
) -> Result<Admitted> {
    if run_id.trim().is_empty() || node.trim().is_empty() {
        return Err(Error::new(
            "invalid_host_provenance",
            "Automation run and node are required.",
        ));
    }
    let host = format!("host:automation:{run_id}");
    admit_with_metadata(
        conn,
        Admission {
            sender: &host,
            recipient,
            message,
            idempotency_key: None,
            task: true,
            generation,
        },
        Some((run_id, node)),
        None,
        None,
        false,
        Some(window),
    )
}

/// Stable within a host run: content and recipient belong in the fingerprint,
/// never in the key, so a changed replay conflicts instead of sending again.
pub fn host_automation_message_key(node: &str) -> String {
    format!("message_send:v1:{:x}", Sha256::digest(node.as_bytes()))
}

/// Trusted informational admission, with the same canonical claims as ordinary
/// messages and separate host provenance. A lost receipt is reconciled read-only.
pub fn admit_host_automation_message(
    conn: &Connection,
    run_id: &str,
    node: &str,
    recipient: &str,
    message: &str,
    generation: u64,
) -> Result<Admitted> {
    if run_id.trim().is_empty() || node.trim().is_empty() {
        return Err(Error::new(
            "invalid_host_provenance",
            "Automation run and node are required.",
        ));
    }
    let host = format!("host:automation:{run_id}");
    let key = host_automation_message_key(node);
    let result = admit_with_host_and_origin(
        conn,
        Admission {
            sender: &host,
            recipient,
            message,
            idempotency_key: Some(&key),
            task: false,
            generation,
        },
        Some((run_id, node)),
        None,
    );
    match result {
        Ok(admitted) => Ok(admitted),
        Err(error) => {
            // Never repeat admission on an uncertain storage result. A matching
            // committed record is sufficient; absence preserves the failure.
            match reconcile_host_automation_message(conn, run_id, node, Some((recipient, message)))?
            {
                Some(admitted) => Ok(admitted),
                None => Err(error),
            }
        }
    }
}

/// Read-only recovery evidence, including when the artifact no longer exists.
/// With a body, also enforce the exact recipient/content fingerprint.
pub fn reconcile_host_automation_message(
    conn: &Connection,
    run_id: &str,
    node: &str,
    expected: Option<(&str, &str)>,
) -> Result<Option<Admitted>> {
    let row: Option<(String, String, String)> = conn.query_row(
        "SELECT interaction_id,fingerprint,owner FROM agent_message_delivery WHERE sender=?1 AND operation='send_message' AND idempotency_key=?2",
        params![format!("host:automation:{run_id}"), host_automation_message_key(node)],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    let Some((id, fingerprint, owner)) = row else {
        return Ok(None);
    };
    verify_host_provenance(conn, &id, (run_id, node))?;
    if let Some((recipient, message)) = expected {
        let expected = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(recipient, message)).unwrap())
        );
        if fingerprint != expected {
            return Err(Error::new(
                "idempotency_conflict",
                "Key already admitted a different target or body.",
            ));
        }
    }
    Ok(Some(Admitted {
        record: load(conn, &id)?,
        owner: delivery_owner(&owner),
        delivery_state: owner,
        duplicate: true,
    }))
}

fn verify_host_provenance(conn: &Connection, id: &str, expected: (&str, &str)) -> Result<()> {
    let provenance = host_automation_provenance(conn, id)?;
    if !provenance.is_some_and(|p| p.run_id == expected.0 && p.node == expected.1) {
        return Err(Error::new(
            "invalid_host_provenance",
            "Stored admission has different or missing host provenance.",
        ));
    }
    Ok(())
}

/// Inspect trusted host attribution without manufacturing a registered sender.
pub fn host_automation_provenance(
    conn: &Connection,
    id: &str,
) -> Result<Option<crate::agent_messaging::HostAutomationProvenance>> {
    Ok(conn
        .query_row(
            "SELECT run_id,node FROM agent_message_host_tasks WHERE interaction_id=?1",
            [id],
            |row| {
                Ok(crate::agent_messaging::HostAutomationProvenance {
                    run_id: row.get(0)?,
                    node: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn admit_with_host_and_origin(
    conn: &Connection,
    request: Admission<'_>,
    host: Option<(&str, &str)>,
    requester_origin: Option<&RequesterOrigin>,
) -> Result<Admitted> {
    admit_with_metadata(conn, request, host, requester_origin, None, false, None)
}

fn admit_with_metadata(
    conn: &Connection,
    request: Admission<'_>,
    host: Option<(&str, &str)>,
    requester_origin: Option<&RequesterOrigin>,
    recipient_origin: Option<&RecipientOrigin>,
    wake_on_admission: bool,
    window: Option<HostAdmission>,
) -> Result<Admitted> {
    validate_message(request.message)?;
    if request
        .idempotency_key
        .is_some_and(|key| key.is_empty() || key.len() > 256)
    {
        return Err(Error::new(
            "invalid_idempotency_key",
            "Key must contain 1 to 256 bytes.",
        ));
    }
    if requester_origin.is_some() && (!request.task || host.is_some()) {
        return Err(Error::new(
            "invalid_requester_origin",
            "Only managed followup tasks can carry requester origin.",
        ));
    }
    if let Some(origin) = requester_origin {
        validate_requester_origin(origin)?;
    }
    if let Some(origin) = recipient_origin {
        validate_recipient_origin(origin)?;
    }
    if wake_on_admission && (request.task || host.is_some()) {
        return Err(Error::new(
            "invalid_wake_policy",
            "Wake-on-admission is limited to managed informational messages.",
        ));
    }
    if recipient_origin.is_some() && !wake_on_admission {
        return Err(Error::new(
            "invalid_recipient_origin",
            "Recipient origin requires wake-on-admission eligibility.",
        ));
    }
    let operation = if request.task {
        "followup_task"
    } else {
        "send_message"
    };
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(request.recipient, request.message)).unwrap())
    );
    let tx = if let Some(window) = window {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        check_host_window(&tx, request.recipient, window.deadline_ms, window.revision)?;
        if window.mode == HostTaskMode::IfVacant
            && task_occupied(&tx, request.recipient, TaskAdmission::VacantHost)?
        {
            return Err(Error::new(
                HOST_TASK_BUSY,
                "Another task already owns this recipient.",
            ));
        }
        tx
    } else {
        conn.unchecked_transaction()?
    };
    if let Some(key) = request.idempotency_key {
        let existing: Option<(String, String, String)> = tx.query_row(
            "SELECT interaction_id, fingerprint, owner FROM agent_message_delivery WHERE sender=?1 AND operation=?2 AND idempotency_key=?3",
            params![request.sender, operation, key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).optional()?;
        if let Some((id, previous, owner)) = existing {
            if previous != fingerprint {
                return Err(Error::new(
                    "idempotency_conflict",
                    "Key already admitted a different target or body.",
                ));
            }
            if let Some(origin) = host {
                verify_host_provenance(&tx, &id, origin)?;
            }
            let record = load(&tx, &id)?;
            return Ok(Admitted {
                record,
                owner: delivery_owner(&owner),
                delivery_state: owner,
                duplicate: true,
            });
        }
    }
    let owner = if request.task { "pending" } else { "stored" };
    let now = now();
    let record = InteractionRecord {
        id: new_id(if request.task { "ask" } else { "int" }),
        kind: if request.task {
            InteractionKind::Task
        } else {
            InteractionKind::Message
        },
        sender_session_id: host.is_none().then(|| request.sender.into()),
        target_session_ids: vec![request.recipient.into()],
        status: if request.task {
            InteractionStatus::AwaitingReply
        } else {
            InteractionStatus::Queued
        },
        trigger_policy: if request.task {
            InteractionTriggerPolicy::ReplyRequired
        } else {
            InteractionTriggerPolicy::NotifyOnly
        },
        body_ref: InteractionBodyRef::Inline {
            body: request.message.into(),
        },
        parent_interaction_id: None,
        created_at: now.clone(),
        updated_at: now,
        completed_at: None,
    };
    super::upsert_interaction_record_with_conn(&tx, &record)?;
    tx.execute(
        "INSERT INTO agent_message_delivery(
            interaction_id,sender,recipient,operation,idempotency_key,fingerprint,owner,generation,
            requester_provider,requester_conversation_id,requester_generation,continuation_state,
            wake_on_admission,recipient_provider,recipient_conversation_id,recipient_generation
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,NULL,?12,?13,?14,?15)",
        params![
            record.id,
            request.sender,
            request.recipient,
            operation,
            request.idempotency_key,
            fingerprint,
            owner,
            request.generation,
            requester_origin.map(|origin| origin.provider.as_str()),
            requester_origin.map(|origin| origin.conversation_id.as_str()),
            requester_origin
                .map(|origin| i64::try_from(origin.generation))
                .transpose()
                .map_err(|_| {
                    Error::new(
                        "invalid_requester_origin",
                        "Requester generation exceeds SQLite's integer range.",
                    )
                })?,
            wake_on_admission.then_some(1_i64),
            recipient_origin.map(|origin| origin.provider.as_str()),
            recipient_origin.map(|origin| origin.conversation_id.as_str()),
            recipient_origin
                .map(|origin| i64::try_from(origin.generation))
                .transpose()
                .map_err(|_| {
                    Error::new(
                        "invalid_recipient_origin",
                        "Recipient generation exceeds SQLite's integer range.",
                    )
                })?,
        ],
    )?;
    if let Some((run_id, node)) = host {
        tx.execute(
            "INSERT INTO agent_message_host_tasks(interaction_id,run_id,node) VALUES(?1,?2,?3)",
            params![record.id, run_id, node],
        )?;
    }
    if let Some(window) = window {
        tx.execute("UPDATE agent_message_delivery SET host_deadline_ms=?2,host_revision=?3 WHERE interaction_id=?1",
            params![record.id, window.deadline_ms, window.revision])?;
    }
    make_available(&tx, request.recipient, &record.id)?;
    tx.commit()?;
    Ok(Admitted {
        record,
        owner: delivery_owner(owner),
        delivery_state: owner.into(),
        duplicate: false,
    })
}

fn make_available(conn: &Connection, recipient: &str, id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_message_availability(recipient,interaction_id) VALUES(?1,?2)",
        params![recipient, id],
    )?;
    Ok(())
}

pub fn load(conn: &Connection, id: &str) -> Result<InteractionRecord> {
    conn.query_row("SELECT id,kind,sender_session_id,target_session_ids,status,trigger_policy,body_ref,parent_interaction_id,created_at,updated_at,completed_at FROM interactions WHERE id=?1", [id], super::row_to_interaction_record)
        .optional()?.ok_or_else(|| Error::new("not_found", "Interaction does not exist."))
}

pub struct Replied {
    pub task: InteractionRecord,
    pub record: InteractionRecord,
    pub reply: StructuredReply,
    pub duplicate: bool,
}

/// Canonical task, reply, legacy structured projection, and recipient availability
/// commit together. Repeating the identical authorized reply returns its identity.
pub fn reply(
    conn: &Connection,
    sender: &str,
    request_id: &str,
    status: ReplyStatus,
    message: &str,
) -> Result<Replied> {
    reply_with_claim(conn, sender, request_id, status, message, None)
}

/// A definite startup failure completes the claimed task with a clearly
/// attributed Wardian failure notice. It is not a model-authored reply.
pub fn reply_startup_failure(conn: &Connection, claim: &TaskClaim) -> Result<Replied> {
    let sender = claim
        .record
        .target_session_ids
        .first()
        .ok_or_else(|| Error::new("invalid_task", "Task has no recipient."))?;
    reply_with_claim(conn, sender, &claim.record.id, ReplyStatus::Failed,
        "Wardian delivery failed before this task reached the provider. No work was submitted. Inspect the recipient's delivery diagnostics before assigning a new task.", Some(claim))
}

fn reply_with_claim(
    conn: &Connection,
    sender: &str,
    request_id: &str,
    status: ReplyStatus,
    message: &str,
    claim: Option<&TaskClaim>,
) -> Result<Replied> {
    validate_message(message)?;
    let tx = conn.unchecked_transaction()?;
    if let Some(claim) = claim {
        // Definite pre-submit failure settles ownership even when deletion
        // or an earlier result rules out publishing the failure notice.
        if detached_turns::finish_prepared(&tx, claim, true)? {
            tx.commit()?;
            return Err(Error::new(
                "stale_claim",
                "The requester was removed before submission.",
            ));
        }
        let replied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM structured_replies r
             JOIN agent_message_delivery d ON d.interaction_id=r.request_id
             WHERE r.request_id=?1 AND d.recipient=?2 AND d.operation='followup_task')",
            params![request_id, sender],
            |row| row.get(0),
        )?;
        if replied {
            finish_claim(&tx, claim, "failed_before_submit")?;
            tx.commit()?;
            return Err(Error::new(
                "conflicting_reply",
                "The task already has a terminal reply.",
            ));
        }
    }
    let replied = reply_in_transaction(&tx, sender, request_id, status, message, claim)?;
    tx.commit()?;
    Ok(replied)
}

/// Shared atomic write path: callers own the transaction, including outbox settlement.
fn reply_in_transaction(
    tx: &Connection,
    sender: &str,
    request_id: &str,
    status: ReplyStatus,
    message: &str,
    claim: Option<&TaskClaim>,
) -> Result<Replied> {
    if let Some(claim) = claim {
        if !owns_claim(tx, claim)? {
            return Err(Error::new(
                "stale_claim",
                "Startup failure no longer owns this task.",
            ));
        }
    }
    let mut task = load(tx, request_id)?;
    if task.kind != InteractionKind::Task || task.target_session_ids != [sender] {
        return Err(Error::new(
            "unauthorized",
            "Reply caller is not the task recipient.",
        ));
    }
    let is_v2: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_message_delivery WHERE interaction_id=?1 AND operation='followup_task')",[request_id],|row|row.get(0))?;
    if !is_v2 {
        return Err(Error::new("not_found", "Task is not a v2 messaging task."));
    }
    let previous: Option<(String, String, String)> = tx
        .query_row(
            "SELECT status,body,replied_at FROM structured_replies WHERE request_id=?1",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((old_status, body, replied_at)) = previous {
        if old_status != super::enum_value(&status)? || body != message {
            return Err(Error::new(
                "conflicting_reply",
                "Task already has a different terminal reply.",
            ));
        }
        let id: String = tx.query_row(
            "SELECT id FROM interactions WHERE kind='reply' AND parent_interaction_id=?1",
            [request_id],
            |row| row.get(0),
        )?;
        let record = load(tx, &id)?;
        let reply = StructuredReply {
            request_id: request_id.into(),
            status,
            body,
            target_session_id: sender.into(),
            source_session_id: Some(sender.into()),
            replied_at,
        };
        return Ok(Replied {
            task,
            record,
            reply,
            duplicate: true,
        });
    }
    if task.status != InteractionStatus::AwaitingReply {
        return Err(Error::new("conflicting_reply", "Task is already terminal."));
    }
    let recipient = task.sender_session_id.clone();
    if recipient.is_none() && host_automation_provenance(tx, request_id)?.is_none() {
        return Err(Error::new(
            "invalid_task",
            "Task has no requester or trusted host provenance.",
        ));
    }
    let now = now();
    task.status = InteractionStatus::Completed;
    task.updated_at = now.clone();
    task.completed_at = Some(now.clone());
    let record = InteractionRecord {
        id: new_id("int"),
        kind: InteractionKind::Reply,
        sender_session_id: Some(sender.into()),
        target_session_ids: recipient.iter().cloned().collect(),
        status: InteractionStatus::Completed,
        trigger_policy: InteractionTriggerPolicy::NotifyOnly,
        body_ref: InteractionBodyRef::Inline {
            body: message.into(),
        },
        parent_interaction_id: Some(request_id.into()),
        created_at: now.clone(),
        updated_at: now.clone(),
        completed_at: Some(now.clone()),
    };
    let reply = StructuredReply {
        request_id: request_id.into(),
        status,
        body: message.into(),
        target_session_id: sender.into(),
        source_session_id: Some(sender.into()),
        replied_at: now,
    };
    super::upsert_interaction_record_with_conn(tx, &task)?;
    super::upsert_interaction_record_with_conn(tx, &record)?;
    super::upsert_structured_reply_with_conn(tx, &reply)?;
    if let Some(recipient) = recipient {
        let inserted = tx.execute(
            "INSERT INTO agent_message_delivery(
                interaction_id,sender,recipient,operation,fingerprint,owner,generation,
                requester_provider,requester_conversation_id,requester_generation,continuation_state
             ) SELECT ?1,?2,?3,'reply','','stored',0,
                      requester_provider,requester_conversation_id,requester_generation,
                      CASE WHEN requester_provider IS NOT NULL
                                AND trim(requester_provider)!=''
                                AND requester_conversation_id IS NOT NULL
                                AND trim(requester_conversation_id)!=''
                                AND requester_generation IS NOT NULL
                                AND requester_generation > 0
                           THEN 'pending' ELSE 'blocked_legacy_uncertain' END
               FROM agent_message_delivery
               WHERE interaction_id=?4 AND operation='followup_task'",
            params![record.id, sender, recipient, request_id],
        )?;
        if inserted != 1 {
            return Err(Error::new(
                "invalid_task",
                "Followup delivery origin could not be copied to its reply.",
            ));
        }
        make_available(tx, &recipient, &record.id)?;
    }
    if let Some(claim) = claim {
        finish_claim(tx, claim, "failed_before_submit")?;
    }
    Ok(Replied {
        task,
        record,
        reply,
        duplicate: false,
    })
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn delivery_owner(state: &str) -> TaskDeliveryOwner {
    match state {
        "pending" => TaskDeliveryOwner::Unclaimed,
        "receiver_available" | "stored" => TaskDeliveryOwner::Receiver,
        _ => TaskDeliveryOwner::Scheduler,
    }
}

/// Remove metadata inside the existing canonical agent-deletion transaction.
/// Other recipients keep valid highwater cursors even when their referenced
/// messages are deleted; sequences are never reused or historical rows backfilled.
pub(super) fn delete_references(
    conn: &Connection,
    recipient: &str,
    interaction_ids: &[String],
) -> rusqlite::Result<()> {
    detached_turns::detach(conn, recipient)?;
    // Delete by identities before delivery metadata disappears, including host tasks.
    conn.execute(
        "DELETE FROM agent_message_task_turns WHERE recipient=?1 OR request_id IN (
            SELECT interaction_id FROM agent_message_delivery WHERE sender=?1 OR recipient=?1)",
        [recipient],
    )?;
    for id in interaction_ids {
        conn.execute(
            "DELETE FROM agent_message_task_turns WHERE request_id=?1",
            [id],
        )?;
        conn.execute(
            "DELETE FROM agent_message_host_tasks WHERE interaction_id=?1",
            [id],
        )?;
        conn.execute(
            "DELETE FROM agent_message_availability WHERE interaction_id=?1",
            [id],
        )?;
        conn.execute(
            "DELETE FROM agent_message_delivery WHERE interaction_id=?1",
            [id],
        )?;
    }
    conn.execute(
        "DELETE FROM agent_message_availability WHERE recipient=?1",
        [recipient],
    )?;
    conn.execute(
        "DELETE FROM agent_message_delivery WHERE recipient=?1 OR sender=?1",
        [recipient],
    )?;
    conn.execute(
        "DELETE FROM agent_message_cursors WHERE recipient=?1",
        [recipient],
    )?;
    conn.execute(
        "DELETE FROM agent_message_ack WHERE recipient=?1",
        [recipient],
    )?;
    Ok(())
}

fn cursor_sequence(conn: &Connection, recipient: &str, token: &str) -> Result<i64> {
    if !token.starts_with("am1_") || token.len() != 36 {
        return Err(Error::new(
            "invalid_cursor",
            "Invalid cursor version or format.",
        ));
    }
    let cursor: Option<(String, i64)> = conn
        .query_row(
            "SELECT recipient,sequence FROM agent_message_cursors WHERE token=?1",
            [token],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match cursor {
        Some((owner, sequence)) if owner == recipient => Ok(sequence),
        Some(_) => Err(Error::new(
            "invalid_cursor",
            "Cursor belongs to another recipient.",
        )),
        None => Err(Error::new(
            "expired_cursor",
            "Cursor is unknown or no longer available.",
        )),
    }
}

fn issue_cursor(conn: &Connection, recipient: &str, sequence: i64) -> Result<String> {
    let existing = conn
        .query_row(
            "SELECT token FROM agent_message_cursors WHERE recipient=?1 AND sequence=?2",
            params![recipient, sequence],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(token) = existing {
        return Ok(token);
    }
    let token = new_id("am1");
    conn.execute(
        "INSERT INTO agent_message_cursors(token,recipient,sequence) VALUES(?1,?2,?3)",
        params![token, recipient, sequence],
    )?;
    Ok(token)
}

/// Read/claim a bounded page transactionally. Replaying its input cursor returns
/// the same identities; a receiver claim never dispatches work. Only ack_cursor
/// advances acknowledgement, bounded by a cursor this recipient was issued.
pub fn receive(
    conn: &Connection,
    recipient: &str,
    cursor: Option<&str>,
    ack_cursor: Option<&str>,
    limit: u32,
) -> Result<AgentMessagePage> {
    if limit == 0 || limit > crate::agent_messaging::MAX_RECEIVE_ITEMS {
        return Err(Error::new(
            "invalid_limit",
            "Receive limit must be 1 to 100.",
        ));
    }
    let tx = conn.unchecked_transaction()?;
    let acknowledged: i64 = tx
        .query_row(
            "SELECT sequence FROM agent_message_ack WHERE recipient=?1",
            [recipient],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let ack = ack_cursor
        .map(|token| cursor_sequence(&tx, recipient, token))
        .transpose()?
        .unwrap_or(acknowledged)
        .max(acknowledged);
    let after = cursor
        .map(|token| cursor_sequence(&tx, recipient, token))
        .transpose()?
        .unwrap_or(ack);
    // Select only available work. Scheduler-owned entries never reach model
    // receive; a successful receiver claim excludes any future scheduler claim.
    let rows: Vec<(i64, String, bool)> = {
        let mut statement = tx.prepare(
            "SELECT a.sequence,a.interaction_id,COALESCE(d.operation='followup_task' AND d.owner='pending',0)
             FROM agent_message_availability a
            JOIN interactions i ON i.id=a.interaction_id
            LEFT JOIN agent_message_delivery d ON d.interaction_id=i.id
            WHERE a.recipient=?1 AND a.sequence>?2
            AND (d.owner IS NULL OR d.owner IN ('stored','pending','receiver_available'))
            AND (d.operation IS NULL OR d.operation!='followup_task' OR d.owner!='pending'
                 OR NOT EXISTS(SELECT 1 FROM agent_message_host_tasks h WHERE h.interaction_id=i.id))
            ORDER BY a.sequence LIMIT ?3",
        )?;
        let rows = statement.query_map(params![recipient, after, limit + 1], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut has_more = rows.len() > limit as usize;
    let mut sequence = after;
    let mut messages = Vec::new();
    let mut body_bytes = 0;
    // Reserve the fixed page/operation envelope and both opaque cursor tokens.
    let mut serialized_bytes = 1024;
    let blocked = rows.iter().any(|(_, _, pending)| *pending)
        && task_occupied(&tx, recipient, TaskAdmission::Peer)?;
    for (seq, id, pending_task) in rows.into_iter().take(limit as usize) {
        if blocked && pending_task {
            // Never acknowledge past a task that the receiver cannot claim.
            has_more = false;
            break;
        }
        let record = load(&tx, &id)?;
        let InteractionBodyRef::Inline { body } = record.body_ref else {
            return Err(Error::new(
                "invalid_message",
                "V2 body is not inline canonical text.",
            ));
        };
        let reply_status = if record.kind == InteractionKind::Reply {
            let status: String = tx.query_row(
                "SELECT status FROM structured_replies WHERE request_id=?1",
                [record.parent_interaction_id.as_deref().unwrap_or("")],
                |row| row.get(0),
            )?;
            Some(super::enum_from_value(&status)?)
        } else {
            None
        };
        let message = AgentMessage {
            interaction_id: id.clone(),
            kind: record.kind,
            sender: record.sender_session_id.unwrap_or_default(),
            host_automation: host_automation_provenance(&tx, &id)?,
            message: body,
            parent_interaction_id: record.parent_interaction_id,
            reply_status,
            created_at: record.created_at,
        };
        let encoded_bytes = serde_json::to_vec(&message)
            .map_err(|error| Error::new("storage_error", error.to_string()))?
            .len()
            + 1;
        if body_bytes + message.message.len() > crate::agent_messaging::MAX_RECEIVE_BODY_BYTES
            || serialized_bytes + encoded_bytes
                > crate::agent_messaging::MAX_RECEIVE_SERIALIZED_BYTES
        {
            if messages.is_empty() {
                return Err(Error::new(
                    "invalid_message",
                    "Stored message exceeds receive serialization budget.",
                ));
            }
            has_more = true;
            break;
        }
        // A budget-deferred entry remains unclaimed and does not advance the cursor.
        tx.execute("UPDATE agent_message_delivery SET owner='receiver_available',claim_token=?2 WHERE interaction_id=?1 AND owner IN ('stored','pending')",params![id,new_id("claim")])?;
        body_bytes += message.message.len();
        serialized_bytes += encoded_bytes;
        messages.push(message);
        sequence = seq;
    }
    let token = issue_cursor(&tx, recipient, sequence)?;
    if ack_cursor.is_some() {
        tx.execute("INSERT INTO agent_message_ack(recipient,sequence) VALUES(?1,?2) ON CONFLICT(recipient) DO UPDATE SET sequence=MAX(sequence,excluded.sequence)",params![recipient,ack])?;
    }
    tx.commit()?;
    Ok(AgentMessagePage {
        messages,
        next_cursor: token.clone(),
        ack_cursor: token,
        has_more,
        timed_out: false,
        wake_reason: None,
    })
}

/// Durable scheduler claim made only while the runtime caller holds generation
/// ownership. No provider I/O may precede this commit.
pub struct TaskClaim {
    pub record: InteractionRecord,
    pub token: String,
    pub generation: u64,
}

/// A returned claim may be reissued under the same interaction ID. Only its
/// current token may write, and an exact early reply ends that authority.
pub fn host_write_current(
    conn: &Connection,
    id: &str,
    token: &str,
    generation: u64,
    deadline_ms: i64,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(
        SELECT 1 FROM agent_message_delivery d JOIN interactions i ON i.id=d.interaction_id
        WHERE d.interaction_id=?1 AND d.claim_token=?2 AND d.generation=?3
          AND d.host_deadline_ms=?4 AND d.owner='dispatching' AND i.status='awaiting_reply'
    )",
        params![id, token, generation, deadline_ms],
        |row| row.get(0),
    )?)
}

/// Recover only the Claude-mod attempt named by resolver-owned non-submission
/// evidence. The native runtime generation and scheduler generation are separate;
/// the former binds this proof and the existing canonical row retains the latter.
pub fn resolve_claude_mod_non_submission(
    proof: &crate::native_transport::NonSubmissionProof,
) -> Result<()> {
    with_db(|conn| resolve_claude_mod_non_submission_with_conn(conn, proof))
}

fn resolve_claude_mod_non_submission_with_conn(
    conn: &Connection,
    proof: &crate::native_transport::NonSubmissionProof,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let Some(mut record) = crate::db::native_delivery_with_conn(&tx, proof.interaction_id())?
    else {
        return Err(Error::new("not_found", "Claude mod attempt not found."));
    };
    if record.provider != "claude"
        || record.transport != "claude_mod"
        || record.envelope.interaction_id != proof.interaction_id()
        || record.envelope.target_agent_id != proof.agent_id()
        || record.envelope.generation != proof.generation()
    {
        return Err(Error::new(
            "stale_proof",
            "Non-submission proof does not bind this attempt.",
        ));
    }
    let Some(next) = record.phase.resolve_proven_non_submission(proof) else {
        return Ok(());
    };
    record.phase = next;
    record.updated_at = now();
    crate::db::upsert_native_delivery_with_conn(&tx, &record)?;
    // Do not compare the scheduler generation with the runtime generation in
    // the proof: they are distinct namespaces. Keep the scheduler generation,
    // clear its old claim, and exclude terminal tasks and mailbox owners.
    tx.execute(
        "UPDATE agent_message_delivery
         SET owner=CASE WHEN operation='followup_task' THEN 'pending' ELSE 'stored' END,
             claim_token=NULL,
             continuation_state=CASE WHEN operation='reply' THEN 'pending' ELSE continuation_state END
         WHERE interaction_id=?1 AND recipient=?2
           AND owner IN ('dispatching','uncertain','failed_before_submit')
           AND (operation!='followup_task' OR EXISTS (
               SELECT 1 FROM interactions i
               WHERE i.id=agent_message_delivery.interaction_id AND i.status='awaiting_reply'))",
        params![proof.interaction_id(), proof.agent_id()],
    )?;
    tx.commit()?;
    Ok(())
}

/// Late mod receipts settle an uncertain canonical claim without creating a new
/// attempt. Rejected submissions need proof-bearing recovery instead. A dropped
/// prompt is terminal `failed`, so neither receive nor dispatch can replay it.
/// Stronger evidence advances an accepted delivery to visible/completed or a
/// terminal failure; a queued snapshot cannot downgrade it. A live dispatching
/// caller owns ordinary finish_claim settlement, then reconciles again to consume
/// any stronger receipt observed before that settlement.
pub fn reconcile_claude_mod_receipt(id: &str) -> Result<()> {
    with_db(|conn| reconcile_claude_mod_receipt_with_conn(conn, id))
}

fn reconcile_claude_mod_receipt_with_conn(conn: &Connection, id: &str) -> Result<()> {
    use crate::native_transport::NativeDeliveryPhase as Phase;

    let tx = conn.unchecked_transaction()?;
    let Some(record) = crate::db::native_delivery_with_conn(&tx, id)? else {
        return Ok(());
    };
    if record.provider != "claude"
        || record.transport != "claude_mod"
        || record.envelope.interaction_id != id
    {
        return Ok(());
    }
    let (owner, continuation) = match record.phase {
        Phase::ProviderAccepted => ("provider_accepted", "delivered"),
        Phase::TurnStarted => ("provider_visible", "delivered"),
        Phase::Completed => ("provider_completed", "delivered"),
        Phase::Failed => ("failed", "failed"),
        _ => return Ok(()),
    };
    tx.execute(
        "UPDATE agent_message_delivery
         SET owner=?2,
             continuation_state=CASE WHEN operation='reply' THEN ?3 ELSE continuation_state END
         WHERE interaction_id=?1 AND recipient=?4
           AND (owner='uncertain'
                OR (owner='provider_accepted' AND ?2 IN ('provider_visible','provider_completed','failed'))
                OR (owner='provider_visible' AND ?2='provider_completed'))",
        params![id, owner, continuation, record.envelope.target_agent_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Automation prompts admitted to the live worker must stay live-only even
/// if the agent is paused before the worker can claim them.
pub fn claim_next_task_matching(
    conn: &Connection,
    recipient: &str,
    generation: u64,
    host_eligible: impl Fn(&str, u64) -> bool,
) -> Result<Option<TaskClaim>> {
    claim_selected_task(conn, recipient, generation, None, host_eligible)
}

/// Claim the head only when it is still the task selected before admission.
pub fn claim_exact_background_task(
    conn: &Connection,
    recipient: &str,
    generation: u64,
    expected_id: &str,
) -> Result<Option<TaskClaim>> {
    claim_selected_task(conn, recipient, generation, Some(expected_id), |_, _| false)
}

fn claim_selected_task(
    conn: &Connection,
    recipient: &str,
    generation: u64,
    expected_id: Option<&str>,
    host_eligible: impl Fn(&str, u64) -> bool,
) -> Result<Option<TaskClaim>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let id = next_claimable_task_id(&tx, recipient, generation, host_eligible)?;
    let Some(id) = id else {
        return Ok(None);
    };
    if expected_id.is_some_and(|expected| expected != id) {
        return Ok(None);
    }
    let token = new_id("claim");
    let changed = tx.execute(
        "UPDATE agent_message_delivery SET owner='dispatching',generation=?2,claim_token=?3,
        recipient_provider=NULL,recipient_conversation_id=NULL,recipient_generation=NULL
        WHERE interaction_id=?1 AND owner='pending'",
        params![id, generation, token],
    )?;
    if changed != 1 {
        return Ok(None);
    }
    let record = load(&tx, &id)?;
    tx.commit()?;
    Ok(Some(TaskClaim {
        record,
        token,
        generation,
    }))
}

/// Find the first pending task whose chosen conversation still permits delivery.
pub fn next_claimable_task_id(
    conn: &Connection,
    recipient: &str,
    generation: u64,
    host_eligible: impl Fn(&str, u64) -> bool,
) -> Result<Option<String>> {
    let mut statement = conn.prepare("SELECT d.interaction_id,d.generation,h.interaction_id IS NOT NULL,d.host_deadline_ms,d.host_revision
        FROM agent_message_delivery d JOIN agent_message_availability a ON a.interaction_id=d.interaction_id JOIN interactions i ON i.id=d.interaction_id
        LEFT JOIN agent_message_host_tasks h ON h.interaction_id=i.id
        WHERE d.recipient=?1 AND d.operation='followup_task' AND d.owner='pending' AND i.status='awaiting_reply'
        ORDER BY a.sequence")?;
    let mut rows = statement.query([recipient])?;
    let mut host_seen = false;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let admitted: u64 = row.get(1)?;
        let host: bool = row.get(2)?;
        if !host {
            // A protected owner blocks all pending tasks, including the
            // background route. Recheck in the same writer as the claim.
            if task_occupied(conn, recipient, TaskAdmission::Peer)? {
                return Ok(None);
            }
            return Ok(Some(id));
        }
        // A contended host head cannot be overtaken by a later host visit.
        // Ordinary mailbox tasks retain their own eligibility.
        if host_seen {
            continue;
        }
        host_seen = true;
        if admitted != generation
            || !host_eligible(&id, admitted)
            || task_occupied(conn, recipient, TaskAdmission::QueuedHost)?
        {
            continue;
        }
        if let Some(deadline_ms) = row.get::<_, Option<i64>>(3)? {
            check_host_window(conn, recipient, deadline_ms, row.get(4)?)?;
        }
        return Ok(Some(id));
    }
    Ok(None)
}

/// Withdraw a live automation waiter's unclaimed task. A scheduler or receiver
/// that already owns the prompt keeps its claim and can still settle it.
pub fn expire_pending_host_task(conn: &Connection, id: &str) -> Result<Option<InteractionRecord>> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE agent_message_delivery SET owner='failed'
         WHERE interaction_id=?1 AND owner='pending' AND operation='followup_task'
         AND EXISTS(SELECT 1 FROM agent_message_host_tasks h WHERE h.interaction_id=?1)
         AND EXISTS(SELECT 1 FROM interactions i WHERE i.id=?1 AND i.status='awaiting_reply')",
        [id],
    )?;
    let record = if changed == 1 {
        tx.execute(
            "UPDATE interactions SET status='expired',updated_at=?2,completed_at=?2 WHERE id=?1",
            params![id, now()],
        )?;
        Some(load(&tx, id)?)
    } else {
        None
    };
    tx.commit()?;
    Ok(record)
}

/// Candidate withdrawals for one recipient. Only a subsequent conditional
/// pending -> expired update can prove the worker never took ownership.
pub fn pending_host_visits(conn: &Connection, recipient: &str) -> Result<Vec<String>> {
    let mut statement = conn.prepare(
        "SELECT h.interaction_id FROM agent_message_availability a
         JOIN agent_message_host_tasks h ON h.interaction_id=a.interaction_id
         JOIN agent_message_delivery d ON d.interaction_id=h.interaction_id
         WHERE a.recipient=?1 AND d.recipient=?1 AND d.operation='followup_task'
           AND d.owner='pending'",
    )?;
    let rows = statement.query_map([recipient], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// On application restart, discard only pending live prompts for an
/// interrupted automation. Existing claims can still reconcile late receipts.
pub fn expire_interrupted_host_tasks(conn: &Connection) -> Result<()> {
    let ids = {
        let mut statement = conn.prepare(
            "SELECT h.interaction_id FROM agent_message_host_tasks h
             JOIN agent_message_delivery d ON d.interaction_id=h.interaction_id
             WHERE d.operation='followup_task' AND d.owner='pending'",
        )?;
        let ids = statement.query_map([], |row| row.get::<_, String>(0))?;
        ids.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in ids {
        expire_pending_host_task(conn, &id)?;
    }
    Ok(())
}

/// A dispatched claim is never returned to receive automatically. A lost
/// process/receipt remains dispatching or uncertain and cannot authorize replay.
/// Use `failed` for a refused/dropped prompt; it is terminal, unlike a proven
/// pre-submission failure eligible for the transport-specific recovery resolver.
pub fn finish_claim(conn: &Connection, claim: &TaskClaim, state: &str) -> Result<()> {
    if !matches!(
        state,
        "provider_visible"
            | "provider_accepted"
            | "provider_completed"
            | "uncertain"
            | "failed_before_submit"
            | "failed"
    ) {
        return Err(Error::new("invalid_state", "Invalid scheduler result."));
    }
    let continuation_state = match state {
        "provider_accepted" | "provider_visible" | "provider_completed" => "delivered",
        "uncertain" => "uncertain",
        "failed" => "failed",
        _ => "dispatching",
    };
    let changed = conn.execute("UPDATE agent_message_delivery SET owner=?4,continuation_state=CASE WHEN operation='reply' AND ?5!='dispatching' THEN ?5 ELSE continuation_state END WHERE interaction_id=?1 AND claim_token=?2 AND generation=?3 AND owner='dispatching'",params![claim.record.id,claim.token,claim.generation,state,continuation_state])?;
    if changed != 1 {
        if matches!(state, "failed_before_submit" | "uncertain")
            && detached_turns::finish_prepared(conn, claim, state == "failed_before_submit")?
        {
            return Ok(());
        }
        return Err(Error::new(
            "stale_claim",
            "Scheduler claim no longer owns this task.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::claim_next_task;
