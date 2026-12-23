//! Participation-checked projection of persisted execution data. SELECTs here
//! intentionally omit bodies, payloads, native thread IDs and credentials.

use crate::agent_messaging::AgentMessagingError as Error;
use crate::causality::*;
use crate::control::{InteractionKind, ReplyStatus};
use crate::native_transport::NativeDeliveryPhase;
use rusqlite::{params, Connection, OptionalExtension};

type Result<T> = std::result::Result<T, Error>;

/// Supplied by the host after resolving an authenticated caller or a local
/// automation detail surface. There is no unscoped or global lookup.
#[derive(Clone, Copy)]
pub enum Viewer<'a> {
    ManagedAgent(&'a str),
    AutomationNode {
        blueprint_id: &'a str,
        run_id: &'a str,
        node_id: &'a str,
        /// Exact message admission proved by this blueprint's checkpoint.
        /// This grants no right to traverse to a different interaction.
        interaction_id: Option<&'a str>,
    },
}

impl<'a> Viewer<'a> {
    fn agent(self) -> Option<&'a str> {
        match self {
            Self::ManagedAgent(id) => Some(id),
            Self::AutomationNode { .. } => None,
        }
    }

    fn automation(
        self,
    ) -> (
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
    ) {
        match self {
            Self::ManagedAgent(_) => (None, None, None, None),
            Self::AutomationNode {
                blueprint_id,
                run_id,
                node_id,
                interaction_id,
            } => (
                Some(blueprint_id),
                Some(run_id),
                Some(node_id),
                interaction_id,
            ),
        }
    }
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_causal_attempts
             ON interaction_delivery_attempts(interaction_id, id);",
    )
}

/// Read one bounded page from a consistent database snapshot.
pub fn query(viewer: Viewer<'_>, request: &CausalQuery) -> Result<CausalReport> {
    super::agent_messaging::with_db(|conn| read(conn, viewer, request)).map_err(|error| {
        if matches!(
            error.code.as_str(),
            "not_found" | "invalid_query" | "invalid_cursor"
        ) {
            error
        } else {
            Error::new("storage_error", "Execution evidence could not be read.")
        }
    })
}

fn read(conn: &Connection, viewer: Viewer<'_>, request: &CausalQuery) -> Result<CausalReport> {
    let limit = request.attempt_limit.unwrap_or(DEFAULT_ATTEMPT_LIMIT);
    if !safe_ref(&request.id)
        || !(1..=MAX_ATTEMPT_LIMIT).contains(&limit)
        || request
            .after_attempt
            .as_deref()
            .is_some_and(|id| !safe_ref(id))
        || (request.kind == SubjectKind::Worker
            && (request.after_attempt.is_some() || request.attempt_limit.is_some()))
    {
        return Err(Error::new(
            "invalid_query",
            "Invalid execution reference or attempt page.",
        ));
    }

    let tx = conn.unchecked_transaction()?;
    let report = match request.kind {
        SubjectKind::Interaction => interaction(&tx, viewer, request, limit),
        SubjectKind::Worker => worker(&tx, viewer, &request.id),
    }?;
    tx.commit()?;
    Ok(report)
}

fn safe_ref(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_REFERENCE_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

fn unavailable() -> Error {
    Error::new("not_found", "Execution is unavailable to this caller.")
}

fn evidence(kind: EvidenceKind, id: &str) -> EvidenceRef {
    EvidenceRef {
        kind,
        id: id.into(),
    }
}

fn parent_ref(
    subject: &str,
    parent: Option<String>,
    kind: EvidenceKind,
    can_read: impl FnOnce(&str) -> rusqlite::Result<bool>,
) -> rusqlite::Result<Option<EvidenceRef>> {
    let Some(parent) = parent.filter(|id| id != subject && safe_ref(id)) else {
        return Ok(None);
    };
    Ok(can_read(&parent)?.then(|| evidence(kind, &parent)))
}

fn field<T: serde::de::DeserializeOwned>(value: &str) -> Option<T> {
    super::enum_from_value(value).ok()
}

struct Interaction {
    kind: Option<InteractionKind>,
    status: Option<crate::control::InteractionStatus>,
    sender: Option<String>,
    parent: Option<String>,
    automation: Option<(String, String)>,
    remote_user: bool,
    managed_sender: Option<String>,
    managed_state: Option<String>,
    native_phase: Option<NativeDeliveryPhase>,
}

// These target lookups are correlated to the exact interaction and never
// return the target list. A recipient of a fan-out sees only its own delivery.
fn load_interaction(
    conn: &Connection,
    viewer: Viewer<'_>,
    id: &str,
) -> rusqlite::Result<Option<Interaction>> {
    let (_, run, node, interaction) = viewer.automation();
    conn.query_row(
        "SELECT i.kind, i.status, i.sender_session_id, i.parent_interaction_id,
             h.run_id, h.node, r.operation_id IS NOT NULL, d.sender, d.owner, n.phase
         FROM interactions i
         LEFT JOIN agent_message_host_tasks h ON h.interaction_id=i.id
         LEFT JOIN remote_client_message_operations r ON r.operation_id=i.id AND r.native_intent_id=i.id
             AND r.input_mode='message' AND i.sender_session_id IS NULL
             AND r.target_session_id IN (SELECT value FROM json_each(i.target_session_ids))
             AND (?2 IS NULL OR r.target_session_id=?2)
         LEFT JOIN agent_message_delivery d ON d.interaction_id=i.id
             AND d.recipient IN (SELECT value FROM json_each(i.target_session_ids))
             AND (?2 IS NULL OR d.recipient=?2 OR i.sender_session_id=?2)
         LEFT JOIN native_deliveries n ON n.interaction_id=i.id
             AND n.target_agent_id IN (SELECT value FROM json_each(i.target_session_ids))
             AND (?2 IS NULL OR n.target_agent_id=?2 OR i.sender_session_id=?2)
         WHERE i.id=?1 AND
             (i.sender_session_id=?2 OR ?2 IN (SELECT value FROM json_each(i.target_session_ids))
              OR (i.id=?5 AND h.run_id=?3 AND h.node=?4))",
        params![id, viewer.agent(), run, node, interaction],
        |row| {
            let run: Option<String> = row.get(4)?;
            let node: Option<String> = row.get(5)?;
            let native_phase: Option<String> = row.get(9)?;
            Ok(Interaction {
                kind: field(&row.get::<_, String>(0)?),
                status: field(&row.get::<_, String>(1)?),
                sender: row.get(2)?,
                parent: row.get(3)?,
                automation: run.zip(node),
                remote_user: row.get(6)?,
                managed_sender: row.get(7)?,
                managed_state: row.get(8)?,
                native_phase: native_phase.as_deref().and_then(field),
            })
        },
    )
    .optional()
}

fn automation_origin(run_id: String, node_id: String) -> Option<CausalOrigin> {
    (safe_ref(&run_id) && safe_ref(&node_id))
        .then_some(CausalOrigin::Automation { run_id, node_id })
}

fn interaction_origin(row: &Interaction, id: &str) -> (CausalOrigin, Option<EvidenceRef>) {
    let known = if let Some((run, node)) = row.automation.clone() {
        automation_origin(run, node).map(|origin| (origin, EvidenceKind::AutomationAdmission))
    } else if row.remote_user {
        Some((CausalOrigin::User, EvidenceKind::RemoteUserAdmission))
    } else {
        row.sender
            .as_ref()
            .zip(row.managed_sender.as_ref())
            .and_then(|(sender, managed)| {
                // Managed agent identity is a native UUID. Synthetic host and
                // external-controller mailbox owners use distinct namespaces.
                (sender == managed && uuid::Uuid::parse_str(sender).is_ok()).then(|| {
                    (
                        CausalOrigin::Agent {
                            agent_id: sender.clone(),
                        },
                        EvidenceKind::ManagedAdmission,
                    )
                })
            })
    };
    let (origin, authority) = known.unzip();
    (
        origin.unwrap_or(CausalOrigin::Unknown),
        authority.map(|kind| evidence(kind, id)),
    )
}

fn interaction(
    conn: &Connection,
    viewer: Viewer<'_>,
    request: &CausalQuery,
    limit: u32,
) -> Result<CausalReport> {
    let id = request.id.as_str();
    let row = load_interaction(conn, viewer, id)?.ok_or_else(unavailable)?;
    let (origin, authority) = interaction_origin(&row, id);
    let parent = parent_ref(id, row.parent, EvidenceKind::Interaction, |parent| {
        Ok(load_interaction(conn, viewer, parent)?.is_some())
    })?;
    let (reply, mut supersession) = if row.kind == Some(InteractionKind::Task) {
        task_reply(conn, viewer, id)?
    } else {
        (None, Supersession::Unknown)
    };
    let mut links = vec![evidence(EvidenceKind::Interaction, id)];
    if let Some(phase) = row.native_phase {
        let native = evidence(EvidenceKind::NativeDelivery, id);
        if phase == NativeDeliveryPhase::Superseded {
            supersession = Supersession::NativeDeliverySuperseded {
                evidence: native.clone(),
            };
        }
        links.push(native);
    }
    let restricted_target = viewer
        .agent()
        .filter(|agent| row.sender.as_deref() != Some(agent));
    let (attempts, next_attempt) = attempts(
        conn,
        id,
        restricted_target,
        request.after_attempt.as_deref(),
        limit,
    )?;

    Ok(CausalReport {
        schema_version: SCHEMA_VERSION,
        subject_id: id.into(),
        subject: CausalSubject::Interaction {
            interaction_kind: row.kind,
            status: row.status,
            managed_delivery_state: row.managed_state.as_deref().and_then(delivery_state),
            native_phase: row.native_phase,
        },
        origin,
        authority,
        parent,
        reply,
        supersession,
        evidence: links,
        attempts,
        next_attempt,
    })
}

fn task_reply(
    conn: &Connection,
    viewer: Viewer<'_>,
    id: &str,
) -> rusqlite::Result<(Option<CausalReply>, Supersession)> {
    let row = conn.query_row(
        "SELECT r.status, COALESCE(t.settlement='published' AND t.terminal_status<>r.status,0)
         FROM structured_replies r JOIN interactions i ON i.id=r.request_id
         LEFT JOIN agent_message_task_turns t ON t.request_id=r.request_id AND t.recipient=r.target_session_id
         WHERE r.request_id=?1 AND r.target_session_id IN (SELECT value FROM json_each(i.target_session_ids))
           AND (?2 IS NULL OR r.target_session_id=?2 OR i.sender_session_id=?2)",
        params![id, viewer.agent()],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    ).optional()?;
    let Some((status, conflict)) = row else {
        return Ok((None, Supersession::Unknown));
    };
    let reply = field::<ReplyStatus>(&status).map(|status| CausalReply {
        status,
        evidence: evidence(EvidenceKind::StructuredReply, id),
    });
    let supersession = if conflict && reply.is_some() {
        Supersession::ConflictingTurnOutcomeDisregarded {
            evidence: evidence(EvidenceKind::TaskTurn, id),
        }
    } else {
        Supersession::Unknown
    };
    Ok((reply, supersession))
}

fn attempts(
    conn: &Connection,
    subject: &str,
    target: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<(Vec<CausalAttempt>, Option<String>)> {
    const VISIBLE: &str =
        "FROM interaction_delivery_attempts a JOIN interactions i ON i.id=a.interaction_id
         WHERE a.interaction_id=?1 AND (?2 IS NULL OR a.target_session_id=?2)
           AND a.target_session_id IN (SELECT value FROM json_each(i.target_session_ids))";
    if let Some(cursor) = after {
        let sql = format!("SELECT EXISTS(SELECT 1 {VISIBLE} AND a.id=?3)");
        if !conn.query_row(&sql, params![subject, target, cursor], |row| {
            row.get::<_, bool>(0)
        })? {
            return Err(Error::new(
                "invalid_cursor",
                "Attempt cursor is unavailable for this execution.",
            ));
        }
    }
    let sql = format!(
        "SELECT a.id,a.transport,a.generation,a.delivery_state,a.created_at,a.target_session_id {VISIBLE}
          AND a.id>COALESCE(?3,'') AND length(a.id) BETWEEN 1 AND {MAX_REFERENCE_BYTES}
           AND length(CAST(a.id AS BLOB))=length(a.id)
           AND a.id NOT GLOB '*[^a-zA-Z0-9_.:-]*' ORDER BY a.id LIMIT ?4"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut page = statement
        .query_map(params![subject, target, after, limit + 1], |row| {
            let id: String = row.get(0)?;
            let time: String = row.get(4)?;
            let target: String = row.get(5)?;
            Ok(CausalAttempt {
                evidence: evidence(EvidenceKind::DeliveryAttempt, &id),
                target_agent_id: canonical_agent_id(&target),
                transport: field(&row.get::<_, String>(1)?),
                generation: row.get(2)?,
                status: delivery_state(&row.get::<_, String>(3)?),
                created_at: chrono::DateTime::parse_from_rfc3339(&time)
                    .ok()
                    .map(|time| time.to_rfc3339()),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if page.len() > limit as usize {
        page.pop();
        page.last().map(|row| row.evidence.id.clone())
    } else {
        None
    };
    Ok((page, next))
}

fn canonical_agent_id(value: &str) -> Option<String> {
    uuid::Uuid::parse_str(value)
        .ok()
        .map(|uuid| uuid.to_string())
}

fn delivery_state(value: &str) -> Option<String> {
    match value {
        "admitted"
        | "approval_submitted"
        | "blocked_stale_origin"
        | "completed"
        | "delivered"
        | "delivered_without_receipt"
        | "dispatching"
        | "expired"
        | "failed"
        | "failed_before_submit"
        | "native_child_progress"
        | "pending"
        | "provider_accepted"
        | "provider_completed"
        | "provider_visible"
        | "queued"
        | "receiver_available"
        | "rejected"
        | "stale_generation"
        | "stored"
        | "submitted"
        | "submitted_unconfirmed"
        | "thread_provenance_unavailable"
        | "turn_started"
        | "uncertain" => Some(value.into()),
        _ => None,
    }
}

struct Worker {
    kind: Option<crate::temporary_workers::TemporaryWorkerKind>,
    status: Option<crate::temporary_workers::TemporaryWorkerState>,
    origin: Option<CausalOrigin>,
    parent: Option<String>,
    attempt_number: Option<u32>,
}

fn load_worker(
    conn: &Connection,
    viewer: Viewer<'_>,
    id: &str,
    now: &str,
) -> rusqlite::Result<Option<Worker>> {
    let (blueprint, run, node, _) = viewer.automation();
    conn.query_row(
        "SELECT kind,state,run_id,node_id,parent_worker_id,attempt FROM temporary_workers
         WHERE worker_id=?1 AND
             ((root_agent_id=?2 AND (state IN ('requested','running','waiting','unknown') OR detail_retained_until>?3))
              OR (blueprint_id=?4 AND run_id=?5 AND node_id=?6))",
        params![id, viewer.agent(), now, blueprint, run, node],
        |row| {
            let run: Option<String> = row.get(2)?;
            let node: Option<String> = row.get(3)?;
            Ok(Worker {
                kind: field(&row.get::<_, String>(0)?),
                status: field(&row.get::<_, String>(1)?),
                origin: run.zip(node).and_then(|(run, node)| automation_origin(run, node)),
                parent: row.get(4)?,
                attempt_number: row.get(5)?,
            })
        },
    ).optional()
}

fn worker(conn: &Connection, viewer: Viewer<'_>, id: &str) -> Result<CausalReport> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let row = load_worker(conn, viewer, id, &now)?.ok_or_else(unavailable)?;
    let worker_ref = evidence(EvidenceKind::Worker, id);
    let origin = row.origin.unwrap_or_else(|| {
        if row.kind == Some(crate::temporary_workers::TemporaryWorkerKind::ProviderChild) {
            CausalOrigin::ProviderChild
        } else {
            CausalOrigin::Unknown
        }
    });
    let parent = parent_ref(id, row.parent, EvidenceKind::Worker, |parent| {
        Ok(load_worker(conn, viewer, parent, &now)?.is_some())
    })?;
    Ok(CausalReport {
        schema_version: SCHEMA_VERSION,
        subject_id: id.into(),
        subject: CausalSubject::Worker {
            worker_kind: row.kind,
            status: row.status,
            attempt_number: row.attempt_number,
        },
        origin,
        authority: None,
        parent,
        reply: None,
        supersession: Supersession::Unknown,
        evidence: vec![worker_ref],
        attempts: Vec::new(),
        next_attempt: None,
    })
}

#[cfg(test)]
mod tests;
