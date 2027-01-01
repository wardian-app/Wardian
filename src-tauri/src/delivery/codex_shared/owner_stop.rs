//! Writer evidence comes from the captured private owner, never terminal exit alone.
use super::CodexSharedOwner;
use crate::delivery::codex_shared::{json, CodexSharedClient, CodexSharedError};
use std::sync::Arc;
use std::time::Duration;
use wardian_core::conversation_lease::ConversationLease;

const UNLOAD_GRACE: Duration = Duration::from_secs(1);

/// Receipt issued only after the captured owner accounted for the thread's writer
/// and its whole process tree was joined.
/// Its identity cannot be supplied by a caller claiming that a terminal exited.
///
/// ```compile_fail
/// use wardian_app_lib::delivery::codex_shared::CodexThreadExit;
/// let forged = CodexThreadExit {
///     agent_id: "agent".into(), generation: 7, thread_id: "thread".into(),
/// };
/// ```
#[derive(Debug)]
pub struct CodexThreadExit {
    agent_id: String,
    generation: u64,
    thread_id: String,
}

impl CodexThreadExit {
    /// Compare the runtime incarnation and complete persisted hold under the
    /// lease locks. A retargeted or replacement acquisition cannot be released.
    pub(crate) fn release_hold(
        &self,
        hold: &ConversationLease,
        generation: u64,
        on_verified_exit: impl FnOnce(&ConversationLease) -> Result<(), String>,
    ) -> Result<(), String> {
        wardian_core::conversation_lease::release_previous_provider_hold_after_exit(
            hold,
            |current| {
                if self.generation != generation
                    || self.agent_id != current.agent_id
                    || self.thread_id != current.resume_session
                    || current.provider != "codex"
                {
                    return Err("Codex writer exit receipt does not match the held session".into());
                }
                on_verified_exit(current)
            },
        )
    }
}

impl CodexSharedOwner {
    /// Caller holds the generation's owner gate and has already joined its TUI
    /// tree. Unavailable evidence retains the hold, but does not prevent cleanup.
    pub(crate) async fn stop_after_tui(
        &self,
        agent_id: &str,
        generation: u64,
        thread_id: Option<&str>,
        tui_tree_exited: bool,
    ) -> Result<Option<Arc<CodexThreadExit>>, CodexSharedError> {
        let identity = self.client.receipt("stopping").ok().filter(|receipt| {
            receipt.wardian_agent_id == agent_id
                && receipt.generation == generation
                && Some(receipt.provider_session_id.as_str()) == thread_id
                && !receipt.provider_session_id.is_empty()
                && generation != 0
                && self
                    .verified_thread
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_deref()
                    == thread_id
        });
        // Only Windows has retained whole-tree containment for this owner.
        let (writer_accounted, reason) = if !cfg!(windows) {
            (
                false,
                "owner-tree exit verification is unavailable on this platform",
            )
        } else if !tui_tree_exited {
            (false, "contained terminal-tree exit was not verified")
        } else if let Some(identity) = &identity {
            (
                require_contained_writer(&self.client, &identity.provider_session_id)
                    .await
                    .is_ok(),
                "the captured owner's supported API did not account for the thread writer",
            )
        } else {
            (
                false,
                "the thread is not verified on this exact private owner and generation",
            )
        };
        self.shutdown().await?;
        if writer_accounted {
            let identity = identity.expect("writer evidence requires an exact bound owner");
            Ok(Some(Arc::new(CodexThreadExit {
                agent_id: identity.wardian_agent_id,
                generation: identity.generation,
                thread_id: identity.provider_session_id,
            })))
        } else {
            if thread_id.is_some() {
                crate::manager::log_debug(&format!("[WARDIAN] Codex hold retained: {reason}"));
            }
            Ok(None)
        }
    }
}

/// Prove that joining this owner's tree also ends the thread's writer.
///
/// The thread qualifies when this exact private owner still hosts it, because
/// that writer belongs to the tree the caller joins next, or when the owner
/// reports nothing loaded. Codex never unloads a thread while a turn runs and
/// may keep an idle one for a minute, so unload itself is not required.
/// A missing answer or only other threads leaves the writer unknown.
async fn require_contained_writer(
    client: &CodexSharedClient,
    thread_id: &str,
) -> Result<(), CodexSharedError> {
    // Do not discover or query a machine-wide daemon in this owner's place.
    if !hosts_thread(client, thread_id).await? {
        return Ok(());
    }
    // Give an idle thread a short chance to close its history before the join.
    // The outcome is not evidence: the writer is already accounted for.
    let _ = tokio::time::timeout(UNLOAD_GRACE, async {
        client
            .request_with_timeout(
                "thread/unsubscribe",
                json!({"threadId": thread_id}),
                UNLOAD_GRACE,
            )
            .await?;
        while hosts_thread(client, thread_id).await? {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok::<_, CodexSharedError>(())
    })
    .await;
    Ok(())
}

/// Whether the owner hosts the thread, or `false` when it hosts none at all.
/// Other threads may accompany it, such as the ones Codex subagents use.
async fn hosts_thread(
    client: &CodexSharedClient,
    thread_id: &str,
) -> Result<bool, CodexSharedError> {
    let response = client
        .request_with_timeout("thread/loaded/list", json!({}), Duration::from_secs(5))
        .await?;
    let cursor = &response["nextCursor"];
    // One odd element makes the whole answer unusable, even beside the thread.
    let loaded = response["data"]
        .as_array()
        .and_then(|ids| {
            ids.iter()
                .map(|id| id.as_str().filter(|id| !id.is_empty()))
                .collect::<Option<Vec<_>>>()
        })
        .filter(|_| cursor.is_null() || cursor.is_string())
        .ok_or_else(|| CodexSharedError::unsupported("loaded thread list is malformed"))?;
    if loaded.contains(&thread_id) {
        return Ok(true);
    }
    if loaded.is_empty() && cursor.is_null() {
        return Ok(false);
    }
    Err(CodexSharedError::unsupported(
        "the private owner hosts only other threads",
    ))
}

#[cfg(all(test, windows))]
#[path = "owner_stop_tests.rs"]
pub(crate) mod tests;
