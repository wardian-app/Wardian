//! Hold the exact conversation lease for as long as a provider owner starts.

use super::{log_debug, PROVIDER_SPAWN_LEASE_DURATION, PROVIDER_SPAWN_LEASE_HEARTBEAT};
use std::future::Future;
use tokio::time::Instant;
use wardian_core::conversation_lease::ConversationLeaseOwner;

pub(super) fn renew(owner: &ConversationLeaseOwner) -> Result<bool, String> {
    let now = chrono::Utc::now();
    wardian_core::conversation_lease::renew_lease_owner_persisted(
        owner,
        &now.to_rfc3339(),
        &(now + PROVIDER_SPAWN_LEASE_DURATION).to_rfc3339(),
    )
}

/// Returning early drops `prepare`, which cancels the start. The broker keeps
/// the agent fenced until that start's process tree has exited.
///
/// A failed write leaves the last renewal in force, so only a replaced lease
/// or one too close to expiry ends the wait.
pub(super) async fn renew_while<T>(
    owner: &ConversationLeaseOwner,
    prepare: impl Future<Output = Result<T, String>>,
    mut renew: impl FnMut(&ConversationLeaseOwner) -> Result<bool, String>,
) -> Result<T, String> {
    let duration = PROVIDER_SPAWN_LEASE_DURATION
        .to_std()
        .map_err(|error| error.to_string())?;
    let mut renew_by = Instant::now() + duration - PROVIDER_SPAWN_LEASE_HEARTBEAT;
    let mut heartbeat = tokio::time::interval_at(
        Instant::now() + PROVIDER_SPAWN_LEASE_HEARTBEAT,
        PROVIDER_SPAWN_LEASE_HEARTBEAT,
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(prepare);
    loop {
        tokio::select! {
            biased;
            result = &mut prepare => return result,
            _ = heartbeat.tick() => match renew(owner) {
                Ok(true) => {
                    renew_by = Instant::now() + duration - PROVIDER_SPAWN_LEASE_HEARTBEAT;
                }
                Ok(false) => {
                    return Err("Codex startup lost its exact conversation lease".into());
                }
                Err(error) if Instant::now() < renew_by => log_debug(&format!(
                    "[Wardian] Codex startup lease renewal will be retried: {error}"
                )),
                Err(error) => {
                    return Err(format!("Codex startup could not renew its conversation lease: {error}"));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn a_start_longer_than_the_lease_keeps_only_a_lease_it_still_owns() {
        let owner = ConversationLeaseOwner {
            owner_kind: "provider_spawn".into(),
            owner_id: "agent".into(),
            acquisition_id: "exact".into(),
        };
        let lease = PROVIDER_SPAWN_LEASE_DURATION.to_std().unwrap();
        let start = |duration: Duration| async move {
            tokio::time::sleep(duration).await;
            Ok(())
        };

        // One failed write is retried by the next heartbeat.
        let mut renewals = 0;
        let started = Instant::now();
        renew_while(&owner, start(lease * 2), |current| {
            assert_eq!(current, &owner);
            renewals += 1;
            if renewals == 1 {
                Err("lease store is busy".into())
            } else {
                Ok(true)
            }
        })
        .await
        .unwrap();
        assert_eq!(started.elapsed(), lease * 2);
        assert!(renewals >= 39);

        // A replaced acquisition ends the start at the next heartbeat.
        let started = Instant::now();
        assert!(renew_while(&owner, start(lease), |_| Ok(false))
            .await
            .is_err());
        assert_eq!(started.elapsed(), PROVIDER_SPAWN_LEASE_HEARTBEAT);

        // Renewal that never succeeds ends the start before the lease expires.
        let started = Instant::now();
        assert!(
            renew_while(&owner, start(lease * 2), |_| Err("unavailable".into()))
                .await
                .is_err()
        );
        assert!(started.elapsed() < lease);
    }
}
