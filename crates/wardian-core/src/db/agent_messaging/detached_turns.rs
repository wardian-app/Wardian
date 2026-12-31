//! Recipient exclusion after removal of the requester. No content, sender,
//! delivery authority or publication path survives in this index.
use super::*;

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_message_detached_turns (
            request_id TEXT PRIMARY KEY NOT NULL, claim_token TEXT NOT NULL,
            recipient TEXT NOT NULL, generation INTEGER NOT NULL, root TEXT NOT NULL,
            turn TEXT, mode TEXT, phase TEXT NOT NULL CHECK(phase IN ('prepared','bound','uncertain')));
         CREATE INDEX IF NOT EXISTS detached_turn_recipient ON agent_message_detached_turns(recipient);",
    )
}

/// Inside canonical deletion, transfer only unresolved Codex ownership. Before
/// preparation, deleting the dispatching claim already fences the first write.
pub(super) fn detach(conn: &Connection, deleted: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM agent_message_detached_turns WHERE recipient=?1",
        [deleted],
    )?;
    conn.execute(
        "INSERT INTO agent_message_detached_turns
            (request_id,claim_token,recipient,generation,root,turn,mode,phase)
         SELECT d.interaction_id,d.claim_token,d.recipient,d.generation,
                COALESCE(b.provider_session_id,d.recipient_conversation_id),
                b.provider_turn_id,b.admission_mode,
                CASE WHEN b.request_id IS NULL AND d.owner='dispatching' THEN 'prepared'
                     WHEN b.settlement='bound' AND d.owner='provider_accepted'
                      AND b.claim_token=d.claim_token AND b.recipient=d.recipient
                      AND b.generation=d.generation THEN 'bound'
                     ELSE 'uncertain' END
         FROM agent_message_delivery d
         LEFT JOIN agent_message_task_turns b ON b.request_id=d.interaction_id
         WHERE d.sender=?1 AND d.recipient!=?1 AND d.operation='followup_task'
           AND (b.settlement IN ('bound','uncertain') OR
                (b.request_id IS NULL AND d.recipient_provider='codex'
                 AND d.owner IN ('dispatching','uncertain')))",
        [deleted],
    )?;
    Ok(())
}

/// A late ACK can attach the existing observer, never recreate the task.
pub(super) fn bind(conn: &Connection, binding: &TaskTurnBinding) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "UPDATE agent_message_detached_turns SET phase='bound',turn=?6,mode=?7
         WHERE request_id=?1 AND claim_token=?2 AND recipient=?3 AND generation=?4
           AND root=?5 AND phase='prepared'",
        params![
            binding.request_id,
            binding.claim_token,
            binding.recipient,
            binding.generation,
            binding.provider_session_id,
            binding.provider_turn_id,
            binding.admission_mode
        ],
    )? == 1)
}

pub(super) fn finish_prepared(
    conn: &Connection,
    claim: &TaskClaim,
    unsent: bool,
) -> rusqlite::Result<bool> {
    let [recipient] = claim.record.target_session_ids.as_slice() else {
        return Ok(false);
    };
    let sql = if unsent {
        "DELETE FROM agent_message_detached_turns
         WHERE request_id=?1 AND claim_token=?2 AND recipient=?3 AND generation=?4 AND phase='prepared'"
    } else {
        "UPDATE agent_message_detached_turns SET phase='uncertain'
         WHERE request_id=?1 AND claim_token=?2 AND recipient=?3 AND generation=?4 AND phase='prepared'"
    };
    Ok(conn.execute(
        sql,
        params![claim.record.id, claim.token, recipient, claim.generation],
    )? == 1)
}

/// Consume only exact terminal evidence from the original observer. No
/// interaction or reply is recreated, even if the sender ID is reused.
pub fn close_detached_task_turn(conn: &Connection, binding: &TaskTurnBinding) -> Result<bool> {
    transition(conn, binding, true)
}

pub(super) fn transition(
    conn: &Connection,
    binding: &TaskTurnBinding,
    closed: bool,
) -> Result<bool> {
    if binding.provider != "codex" {
        return Ok(false);
    }
    let action = if closed {
        "DELETE FROM agent_message_detached_turns"
    } else {
        "UPDATE agent_message_detached_turns SET phase='uncertain'"
    };
    Ok(conn.execute(
        &format!(
            "{action}
         WHERE request_id=?1 AND claim_token=?2 AND recipient=?3 AND generation=?4
           AND root=?5 AND turn=?6 AND mode=?7 AND phase='bound'"
        ),
        params![
            binding.request_id,
            binding.claim_token,
            binding.recipient,
            binding.generation,
            binding.provider_session_id,
            binding.provider_turn_id,
            binding.admission_mode
        ],
    )? == 1)
}
