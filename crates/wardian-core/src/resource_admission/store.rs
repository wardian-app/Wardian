use super::*;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use std::time::Duration;
use std::{collections::BTreeSet, path::Path};

/// One SQLite ledger for a Wardian home. The runtime holds an exclusive host
/// lock when admitting work and calls `recover` once on host takeover.
pub struct AdmissionStore {
    conn: Connection,
    selection_suppressed: BTreeSet<String>,
    live_submissions: BTreeMap<String, CapacityReceipt>,
}

struct Row {
    entry: AdmissionEntry,
    order: i64,
    owner_rotation: i64,
    project_rotation: i64,
    attached: bool,
    misses: u32,
    fence: Option<String>,
}

impl AdmissionStore {
    pub fn open(path: &Path) -> Result<Self> {
        Self::initialize(Connection::open(path)?)
    }

    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_millis(250))?;
        Ok(Self::from_connection(conn))
    }

    fn from_connection(conn: Connection) -> Self {
        Self {
            conn,
            selection_suppressed: BTreeSet::new(),
            live_submissions: BTreeMap::new(),
        }
    }

    fn initialize(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_millis(250))?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS admission_policy (
                 id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL,
                 rotation INTEGER NOT NULL, policy TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS admission_requests (
                 key TEXT PRIMARY KEY NOT NULL, owner TEXT NOT NULL, project TEXT NOT NULL,
                 state TEXT NOT NULL, attached INTEGER NOT NULL, misses INTEGER NOT NULL,
                 fence TEXT, metadata TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS admission_open ON admission_requests(state);
             CREATE INDEX IF NOT EXISTS admission_pre_effect_deadlines
                 ON admission_requests(json_extract(metadata,'$.deadline_at_ms'))
                 WHERE state IN ('pending','reserved');
             CREATE UNIQUE INDEX IF NOT EXISTS admission_dispatch_attempt
                 ON admission_requests(json_extract(metadata,'$.dispatch_attempt_id'))
                 WHERE json_extract(metadata,'$.dispatch_attempt_id') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS admission_recorded_provider_time ON admission_requests(
                  json_extract(metadata,'$.request.provider'),json_extract(metadata,'$.submitted_at_ms')
             ) WHERE json_extract(metadata,'$.submitted_at_ms') IS NOT NULL;
             CREATE TABLE IF NOT EXISTS admission_rotation (
                 owner TEXT NOT NULL, project TEXT NOT NULL, selected INTEGER NOT NULL,
                 PRIMARY KEY(owner,project)
             );
             CREATE INDEX IF NOT EXISTS admission_owner_rotation
                 ON admission_rotation(owner,selected DESC);
             CREATE TABLE IF NOT EXISTS admission_starts (
                 key TEXT NOT NULL, attempt INTEGER NOT NULL, provider TEXT NOT NULL,
                 at_ms INTEGER NOT NULL, estimated_microunits INTEGER,
                 PRIMARY KEY(key,attempt)
             );
             CREATE INDEX IF NOT EXISTS admission_provider_starts ON admission_starts(provider,at_ms);",
        )?;
        tx.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS admission_inconsistent ON admission_requests(key)
             WHERE {ROW_IDENTITY_DISAGREES};"
        ))?;
        tx.execute(
            "INSERT OR IGNORE INTO admission_policy VALUES(1,1,0,?1)",
            [serde_json::to_string(&ResourcePolicy::default())?],
        )?;
        tx.commit()?;
        Ok(Self::from_connection(conn))
    }

    fn transaction(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    pub fn current_policy(&self) -> Result<(ResourcePolicy, u64)> {
        policy(&self.conn)
    }

    /// Replace the entire validated policy and fence reservations made before
    /// this revision. Started attempts retain their capacity and budget charges.
    pub fn set_policy(&mut self, policy: &ResourcePolicy) -> Result<u64> {
        policy.validate()?;
        let tx = self.transaction()?;
        let revision = tx.query_row(
            "UPDATE admission_policy SET revision=revision+1,policy=?1 WHERE id=1 RETURNING revision",
            [serde_json::to_string(policy)?], |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(revision)
    }

    /// Reconstruct from a previous host. A reserved attempt had yet to record
    /// submission, so its fence can be retired and the request reattached. A
    /// submitted attempt retains its charge until the exact owner is reconciled.
    pub fn recover(&mut self, now_ms: i64) -> Result<()> {
        self.selection_suppressed.clear();
        self.live_submissions.clear();
        let tx = self.transaction()?;
        for mut row in open_rows(&tx)? {
            match row.entry.state {
                AdmissionState::Pending | AdmissionState::Reserved => {
                    row.attached = false;
                    row.fence = None;
                    if row.entry.cancellation_requested {
                        row.entry.state = AdmissionState::Cancelled;
                        row.entry.reason = Some(WaitingReason::CancellationRequested);
                    } else {
                        row.entry.state = AdmissionState::Pending;
                        row.entry.reason = Some(WaitingReason::AwaitingOwner);
                        row.entry.deadline_at_ms = Some(pre_effect_deadline(&row.entry));
                        if expire_pre_effect(&tx, &mut row, now_ms)? {
                            continue;
                        }
                    }
                }
                AdmissionState::Submitted => {
                    row.entry.state = AdmissionState::Unknown;
                    row.entry.reason = Some(WaitingReason::ClosureUnverified);
                }
                _ => continue,
            }
            save(&tx, &row)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Enrol one wait owner before any acquisition attempt. Reattachment after
    /// restart reuses the original age, backoff and immutable request binding.
    pub fn enroll(&mut self, request: &AdmissionRequest, now_ms: i64) -> Result<Enrollment> {
        self.enroll_until(request, now_ms, None)
    }

    /// The original enrolment sets either the supplied wall-clock deadline
    /// or a finite default for recovery. Reattachment cannot extend it.
    pub fn enroll_until(
        &mut self,
        request: &AdmissionRequest,
        now_ms: i64,
        deadline_at_ms: Option<i64>,
    ) -> Result<Enrollment> {
        self.attach(request, now_ms, deadline_at_ms, true)
    }

    /// Rejoin an interrupted visit only when it already has a durable record.
    /// An absent row gives no permission to create a new start.
    pub fn reattach(&mut self, request: &AdmissionRequest, now_ms: i64) -> Result<Enrollment> {
        self.attach(request, now_ms, None, false)
    }

    fn attach(
        &mut self,
        request: &AdmissionRequest,
        now_ms: i64,
        deadline_at_ms: Option<i64>,
        allow_new: bool,
    ) -> Result<Enrollment> {
        request.validate()?;
        let tx = self.transaction()?;
        check_indexed_identity(&tx)?;
        if let Some(mut row) = load(&tx, &request.key)? {
            if row.entry.request != *request {
                return Err(AdmissionError::KeyConflict);
            }
            if expire_pre_effect(&tx, &mut row, now_ms)? {
                tx.commit()?;
                return Ok(Enrollment::Existing(AdmissionState::Rejected));
            }
            if row.entry.state != AdmissionState::Pending || row.attached {
                return Ok(Enrollment::Existing(row.entry.state));
            }
            row.attached = true;
            row.entry.reason = Some(WaitingReason::QueueOrder);
            row.entry.measured_at_ms = None;
            save(&tx, &row)?;
        } else {
            if !allow_new {
                return Err(AdmissionError::Invalid(
                    "Interrupted provider start has no durable admission record",
                ));
            }
            let (policy, _) = policy(&tx)?;
            // Reserve queue room as well as execution slots for foreground
            // starts. Reserved requests still count because they can park.
            if !queue_room(&tx, request.lane, &policy)? {
                expire_elapsed_pre_effect(&tx, now_ms)?;
                if !queue_room(&tx, request.lane, &policy)? {
                    tx.commit()?;
                    return Err(AdmissionError::QueueFull);
                }
            }
            let entry = AdmissionEntry {
                request: request.clone(),
                state: AdmissionState::Pending,
                attempt: 0,
                queued_at_ms: now_ms,
                deadline_at_ms: Some(
                    deadline_at_ms
                        .unwrap_or_else(|| now_ms.saturating_add(DEFAULT_PRE_EFFECT_WAIT_MS)),
                ),
                eligible_at_ms: now_ms,
                reason: Some(WaitingReason::QueueOrder),
                measured: None,
                measured_at_ms: None,
                estimated_microunits: None,
                cancellation_requested: false,
                dispatch_attempt_id: None,
                submitted_at_ms: None,
                temporary_effect_possible_at_ms: None,
                closure: None,
            };
            tx.execute(
                "INSERT INTO admission_requests (key,owner,project,state,attached,misses,metadata)
                 VALUES(?1,?2,?3,'pending',1,0,?4)",
                params![
                    request.key,
                    request.owner,
                    request.project,
                    serde_json::to_string(&entry)?
                ],
            )?;
        }
        tx.commit()?;
        Ok(Enrollment::Attached)
    }

    /// Suppress an earlier sample as soon as its attached owner starts a
    /// refresh. The completed sample is still available for diagnostics.
    pub fn begin_measurement(&mut self, key: &str) {
        self.selection_suppressed.insert(key.to_owned());
    }

    /// Poll once without blocking. The caller must release a reserved slot if
    /// a downstream try-only acquisition does not succeed.
    pub fn select(&mut self, key: &str, now_ms: i64, measured: Measurements) -> Result<Selection> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_indexed_identity(&tx)?;
        let mut row = required_row(&tx, key)?;
        if row.entry.state != AdmissionState::Pending || !row.attached {
            self.selection_suppressed.remove(key);
            return Ok(Selection::Existing(row.entry.state));
        }
        if expire_pre_effect(&tx, &mut row, now_ms)? {
            tx.commit()?;
            self.selection_suppressed.remove(key);
            return Ok(Selection::Waiting(WaitingReason::DeadlineExpired));
        }
        let prior_observation = (
            row.entry.measured,
            row.entry.measured_at_ms,
            row.entry.reason,
            row.entry.eligible_at_ms,
        );
        if measured == Measurements::default() {
            row.entry.measured_at_ms = None;
        } else if row.entry.measured != Some(measured) || !measurement_is_fresh(&row.entry, now_ms)
        {
            row.entry.measured_at_ms = Some(now_ms);
        }
        row.entry.measured = Some(measured);
        if row.entry.eligible_at_ms > now_ms {
            if (row.entry.measured, row.entry.measured_at_ms)
                != (prior_observation.0, prior_observation.1)
            {
                save(&tx, &row)?;
            }
            tx.commit()?;
            self.selection_suppressed.remove(key);
            return Ok(Selection::Waiting(
                row.entry.reason.unwrap_or(WaitingReason::Backoff),
            ));
        }
        expire_elapsed_pre_effect(&tx, now_ms)?;
        let (policy, policy_revision) = policy(&tx)?;
        let open = open_rows(&tx)?;
        if !self.selection_suppressed.is_empty() {
            let open_keys: BTreeSet<_> = open
                .iter()
                .map(|row| row.entry.request.key.as_str())
                .collect();
            self.selection_suppressed
                .retain(|blocked| open_keys.contains(blocked.as_str()));
        }
        let used = Usage::new(&tx, &open, &policy, now_ms)?;
        let request = &row.entry.request;
        let pressure = measured_block(&policy, measured);
        let result = if let Some(reason) = pressure.or_else(|| used.block(request, &policy)) {
            if pressure.is_some() {
                park_row(&mut row, reason, now_ms);
            }
            row.entry.reason = Some(reason);
            Selection::Waiting(reason)
        } else if dispatch_order(
            &open,
            &policy,
            &used,
            now_ms,
            &self.selection_suppressed,
            Some((key, measured)),
        )
        .first()
        .is_none_or(|next| next.entry.request.key != key)
        {
            row.entry.reason = Some(WaitingReason::QueueOrder);
            Selection::Waiting(WaitingReason::QueueOrder)
        } else {
            let fence = uuid::Uuid::new_v4().to_string();
            let rank: i64 = tx.query_row(
                "UPDATE admission_policy SET rotation=rotation+1 WHERE id=1 RETURNING rotation",
                [],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO admission_rotation VALUES(?1,?2,?3)
                 ON CONFLICT(owner,project) DO UPDATE SET selected=excluded.selected",
                params![request.owner, request.project, rank],
            )?;
            row.entry.estimated_microunits = estimate(request, &policy);
            row.entry.attempt += 1;
            row.entry.state = AdmissionState::Reserved;
            row.entry.reason = None;
            row.fence = Some(fence.clone());
            Selection::Reserved(Reservation {
                key: key.to_owned(),
                attempt: row.entry.attempt,
                fence,
                policy_revision,
            })
        };
        let observation = (
            row.entry.measured,
            row.entry.measured_at_ms,
            row.entry.reason,
            row.entry.eligible_at_ms,
        );
        if matches!(result, Selection::Reserved(_)) || prior_observation != observation {
            save(&tx, &row)?;
        }
        tx.commit()?;
        self.selection_suppressed.remove(key);
        Ok(result)
    }

    /// Return an unsubmitted slot to the queue, retaining its arrival order.
    pub fn park(&mut self, slot: &Reservation, reason: WaitingReason, now_ms: i64) -> Result<()> {
        let tx = self.transaction()?;
        let mut row = fenced(&tx, slot, &[AdmissionState::Reserved])?;
        park_row(&mut row, reason, now_ms);
        save(&tx, &row)?;
        tx.commit()?;
        Ok(())
    }

    /// The invocation stopped waiting without requesting cancellation. It
    /// remains resumable only by the same durable owner and request binding.
    pub fn detach(&mut self, key: &str, slot: Option<&Reservation>) -> Result<()> {
        self.suppress_during_settlement(key, |store| store.detach_durably(key, slot))
    }

    fn suppress_during_settlement<T>(
        &mut self,
        key: &str,
        settle: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        // A busy ledger may prevent settlement. An in-progress refresh or
        // abandoned request stays out of selection until expiry or settlement.
        let added = self.selection_suppressed.insert(key.to_owned());
        let result = settle(self);
        if result.is_ok() || (added && matches!(result, Err(AdmissionError::StaleAttempt))) {
            self.selection_suppressed.remove(key);
        }
        result
    }

    fn detach_durably(&mut self, key: &str, slot: Option<&Reservation>) -> Result<()> {
        let tx = self.transaction()?;
        let mut row = match slot {
            Some(slot) => fenced(&tx, slot, &[AdmissionState::Reserved])?,
            None => {
                let row = required_row(&tx, key)?;
                if row.entry.state != AdmissionState::Pending {
                    return Ok(());
                }
                row
            }
        };
        row.attached = false;
        row.fence = None;
        row.entry.state = AdmissionState::Pending;
        row.entry.estimated_microunits = None;
        row.entry.reason = Some(WaitingReason::AwaitingOwner);
        save(&tx, &row)?;
        tx.commit()?;
        Ok(())
    }

    /// Recheck measured limits and policy revision after the try-only lease.
    /// Persist the attempt and provider window charge before a provider effect.
    /// On a returned reason the caller still owns an unsubmitted reservation.
    pub fn submit(
        &mut self,
        slot: &Reservation,
        dispatch_attempt_id: &str,
        now_ms: i64,
        measured: Measurements,
    ) -> Result<Submission> {
        if dispatch_attempt_id.is_empty()
            || dispatch_attempt_id.len() > MAX_REFERENCE_BYTES
            || dispatch_attempt_id
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err(AdmissionError::Invalid(
                "An exact dispatch attempt is required",
            ));
        }
        let tx = self.transaction()?;
        check_indexed_identity(&tx)?;
        let mut row = fenced(&tx, slot, &[AdmissionState::Reserved])?;
        if pre_effect_deadline(&row.entry) <= now_ms {
            return Ok(Submission::Waiting(WaitingReason::DeadlineExpired));
        }
        let (policy, revision) = policy(&tx)?;
        if revision != slot.policy_revision {
            return Ok(Submission::Waiting(WaitingReason::PolicyChanged));
        }
        if let Some(reason) = measured_block(&policy, measured) {
            return Ok(Submission::Waiting(reason));
        }
        let provider = &row.entry.request.provider;
        if let Some(limits) = policy
            .providers
            .get(provider)
            .filter(|limits| limits.start_window.is_some() || limits.declared_cost_window.is_some())
        {
            let mut query = tx.prepare(
                "SELECT json_extract(metadata,'$.estimated_microunits') FROM admission_requests
                 WHERE state='reserved' AND key<>?1 AND json_extract(metadata,'$.request.provider')=?2",
            )?;
            let reservations = query
                .query_map(params![slot.key, provider], |record| record.get(0))?
                .collect::<rusqlite::Result<Vec<Option<u64>>>>()?;
            let usage = ProviderUsage::read(&tx, provider, limits, now_ms, &reservations)?;
            if let Some(reason) = usage.block(limits) {
                return Ok(Submission::Waiting(reason));
            }
        }
        let already_bound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM admission_requests
             WHERE json_extract(metadata,'$.dispatch_attempt_id')=?1)",
            [dispatch_attempt_id],
            |row| row.get(0),
        )?;
        if already_bound {
            return Err(AdmissionError::KeyConflict);
        }
        tx.execute(
            "INSERT INTO admission_starts VALUES(?1,?2,?3,?4,?5)",
            params![
                slot.key,
                slot.attempt,
                row.entry.request.provider,
                now_ms,
                row.entry.estimated_microunits
            ],
        )?;
        row.entry.state = AdmissionState::Submitted;
        row.entry.measured = Some(measured);
        row.entry.dispatch_attempt_id = Some(dispatch_attempt_id.to_owned());
        row.entry.submitted_at_ms = Some(now_ms);
        save(&tx, &row)?;
        tx.commit()?;
        let receipt = CapacityReceipt {
            key: slot.key.clone(),
            reservation_attempt: slot.attempt,
            dispatch_attempt_id: dispatch_attempt_id.to_owned(),
        };
        self.live_submissions
            .insert(receipt.key.clone(), receipt.clone());
        Ok(Submission::Admitted(receipt))
    }

    /// Request cancellation. An already submitted or unknown attempt keeps its
    /// capacity until its owner reports verified closure.
    pub fn cancel(&mut self, key: &str) -> Result<AdmissionState> {
        self.suppress_during_settlement(key, |store| {
            let tx = store.transaction()?;
            let mut row = required_row(&tx, key)?;
            match row.entry.state {
                AdmissionState::Pending | AdmissionState::Reserved => {
                    row.entry.state = AdmissionState::Cancelled;
                    row.attached = false;
                    row.fence = None;
                }
                AdmissionState::Submitted | AdmissionState::Unknown => {}
                terminal => return Ok(terminal),
            }
            row.entry.cancellation_requested = true;
            row.entry.reason = Some(WaitingReason::CancellationRequested);
            save(&tx, &row)?;
            tx.commit()?;
            Ok(row.entry.state)
        })
    }

    /// Settle a pre-effect rejection, leaving cancellation and its cause distinct.
    pub fn reject(&mut self, key: &str, reason: WaitingReason) -> Result<AdmissionState> {
        self.suppress_during_settlement(key, |store| {
            let tx = store.transaction()?;
            let mut row = required_row(&tx, key)?;
            match row.entry.state {
                AdmissionState::Pending | AdmissionState::Reserved => {
                    row.entry.state = AdmissionState::Rejected;
                    row.entry.reason = Some(reason);
                    row.attached = false;
                    row.fence = None;
                    save(&tx, &row)?;
                    tx.commit()?;
                }
                AdmissionState::Submitted | AdmissionState::Unknown => {
                    return Err(AdmissionError::StaleAttempt);
                }
                _ => {}
            }
            Ok(row.entry.state)
        })
    }

    /// Preserve a submitted attempt when the observer loses continuity.
    pub fn mark_unknown(&mut self, slot: &Reservation) -> Result<()> {
        if self
            .live_submissions
            .get(&slot.key)
            .is_some_and(|receipt| receipt.reservation_attempt == slot.attempt)
        {
            self.live_submissions.remove(&slot.key);
        }
        let tx = self.transaction()?;
        let mut row = fenced(
            &tx,
            slot,
            &[AdmissionState::Submitted, AdmissionState::Unknown],
        )?;
        row.entry.state = AdmissionState::Unknown;
        row.entry.reason = Some(WaitingReason::ClosureUnverified);
        save(&tx, &row)?;
        tx.commit()?;
        Ok(())
    }

    /// Serialize the canonical dispatch journal's effect transition against
    /// cancellation from a different connection. The closure must only make
    /// that transition. It must never spawn, wait, or reopen the capacity
    /// ledger. An exact closure receipt uses a separate settlement path.
    pub fn with_effect_permission<T>(
        &mut self,
        receipt: &CapacityReceipt,
        now_ms: impl FnOnce() -> i64,
        begin_effect: impl FnOnce() -> T,
    ) -> Result<Option<T>> {
        let Some((tx, _, _)) = self.effect_permission(receipt, now_ms)? else {
            return Ok(None);
        };
        let result = begin_effect();
        // This transaction only holds the write lock. The dispatch transition
        // may already be durable, independent of any capacity ledger I/O.
        drop(tx);
        Ok(Some(result))
    }

    /// Temporary workers have no registered journal. Commit their one-use
    /// effect transition here, under the same lock as operator cancellation.
    pub fn begin_temporary_effect(
        &mut self,
        receipt: &CapacityReceipt,
        now_ms: impl FnOnce() -> i64,
    ) -> Result<bool> {
        let Some((tx, mut row, now)) = self.effect_permission(receipt, now_ms)? else {
            return Ok(false);
        };
        row.entry.temporary_effect_possible_at_ms = Some(now);
        save(&tx, &row)?;
        tx.commit()?;
        Ok(true)
    }

    fn effect_permission(
        &mut self,
        receipt: &CapacityReceipt,
        now_ms: impl FnOnce() -> i64,
    ) -> Result<Option<(Transaction<'_>, Row, i64)>> {
        if self.live_submissions.get(&receipt.key) != Some(receipt) {
            return Ok(None);
        }
        let tx = self.transaction()?;
        check_indexed_identity(&tx)?;
        let Some(row) = load(&tx, &receipt.key)? else {
            return Ok(None);
        };
        if row.entry.state != AdmissionState::Submitted
            || row.entry.cancellation_requested
            || row.entry.temporary_effect_possible_at_ms.is_some()
            || !matches_receipt(&tx, &row, receipt)?
        {
            return Ok(None);
        }
        let now = now_ms();
        if pre_effect_deadline(&row.entry) <= now {
            return Ok(None);
        }
        Ok(Some((tx, row, now)))
    }

    /// Release capacity only for matching, verified closure. Replaying the
    /// same closure is idempotent, including after owner restart.
    pub fn reconcile_terminal(
        &mut self,
        receipt: &CapacityReceipt,
        closure: CapacityClosure,
        cancelled: bool,
    ) -> Result<()> {
        let tx = self.transaction()?;
        let mut row = required_row(&tx, &receipt.key)?;
        if !matches_receipt(&tx, &row, receipt)? {
            return Err(AdmissionError::StaleAttempt);
        }
        if matches!(
            row.entry.state,
            AdmissionState::Completed | AdmissionState::Cancelled
        ) && row.entry.closure == Some(closure)
        {
            // Recovery can observe the same closure without the supervisor's
            // cancellation outcome. Keep the first recorded terminal state.
            return Ok(());
        }
        if !matches!(
            row.entry.state,
            AdmissionState::Submitted | AdmissionState::Unknown
        ) {
            return Err(AdmissionError::StaleAttempt);
        }
        row.entry.state = if cancelled {
            AdmissionState::Cancelled
        } else {
            AdmissionState::Completed
        };
        row.entry.reason = None;
        row.entry.closure = Some(closure);
        row.attached = false;
        row.fence = None;
        save(&tx, &row)?;
        tx.commit()?;
        self.live_submissions.remove(&receipt.key);
        Ok(())
    }

    pub fn entry(&self, key: &str) -> Result<Option<AdmissionEntry>> {
        Ok(load(&self.conn, key)?.map(|row| row.entry))
    }

    pub fn snapshot(&self, now_ms: i64) -> Result<AdmissionSnapshot> {
        let tx = self.conn.unchecked_transaction()?;
        let (policy, policy_revision) = policy(&tx)?;
        let open = open_rows(&tx)?;
        let used = Usage::new(&tx, &open, &policy, now_ms)?;
        let dispatch_order = dispatch_order(
            &open,
            &policy,
            &used,
            now_ms,
            &self.selection_suppressed,
            None,
        )
        .into_iter()
        .map(|row| row.entry.request.key.clone())
        .collect();
        let entries = open.into_iter().map(|row| row.entry).collect();
        tx.commit()?;
        Ok(AdmissionSnapshot {
            policy,
            policy_revision,
            dispatch_order,
            entries,
        })
    }
}

#[cfg(test)]
mod tests;

fn policy(conn: &Connection) -> Result<(ResourcePolicy, u64)> {
    let (json, revision): (String, u64) = conn.query_row(
        "SELECT policy,revision FROM admission_policy WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((serde_json::from_str(&json)?, revision))
}

const ROW_IDENTITY_DISAGREES: &str = "state IS NOT json_extract(metadata,'$.state')
    OR key IS NOT json_extract(metadata,'$.request.key')
    OR owner IS NOT json_extract(metadata,'$.request.owner')
    OR project IS NOT json_extract(metadata,'$.request.project')";

fn check_indexed_identity(conn: &Connection) -> Result<()> {
    // A malformed row must not disappear behind the open-state filter.
    let inconsistent: bool = conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM admission_requests INDEXED BY admission_inconsistent WHERE {ROW_IDENTITY_DISAGREES})"),
        [],
        |row| row.get(0),
    )?;
    if inconsistent {
        return Err(AdmissionError::Invalid(
            "Admission metadata and indexed identity disagree",
        ));
    }
    Ok(())
}

const ROWS: &str = "SELECT r.metadata,r.rowid,
        COALESCE((SELECT MAX(p.selected) FROM admission_rotation p WHERE p.owner=r.owner),0),
        COALESCE(f.selected,0),r.attached,r.misses,r.fence,r.state,r.key,r.owner,r.project
    FROM admission_requests r LEFT JOIN admission_rotation f ON f.owner=r.owner AND f.project=r.project";

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let json: String = row.get(0)?;
    let entry: AdmissionEntry = serde_json::from_str(&json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    for (column, expected) in [
        (7, entry.state.as_str()),
        (8, entry.request.key.as_str()),
        (9, entry.request.owner.as_str()),
        (10, entry.request.project.as_str()),
    ] {
        if row.get::<_, String>(column)? != expected {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                column,
                rusqlite::types::Type::Text,
                std::io::Error::other("Admission metadata and indexed identity disagree").into(),
            ));
        }
    }
    Ok(Row {
        entry,
        order: row.get(1)?,
        owner_rotation: row.get(2)?,
        project_rotation: row.get(3)?,
        attached: row.get(4)?,
        misses: row.get(5)?,
        fence: row.get(6)?,
    })
}

fn open_rows(conn: &Connection) -> Result<Vec<Row>> {
    check_indexed_identity(conn)?;
    let mut query = conn.prepare(&format!(
        "{ROWS} WHERE r.state IN ('pending','reserved','submitted','unknown') ORDER BY r.rowid"
    ))?;
    let rows = query.query_map([], decode)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn load(conn: &Connection, key: &str) -> Result<Option<Row>> {
    Ok(conn
        .query_row(&format!("{ROWS} WHERE r.key=?1"), [key], decode)
        .optional()?)
}

fn required_row(conn: &Connection, key: &str) -> Result<Row> {
    load(conn, key)?.ok_or(AdmissionError::Invalid("Admission request does not exist"))
}

fn queue_room(conn: &Connection, lane: Lane, policy: &ResourcePolicy) -> Result<bool> {
    let occupied: u32 = conn.query_row(
        "SELECT count(*) FROM admission_requests WHERE state IN ('pending','reserved')",
        [],
        |row| row.get(0),
    )?;
    let extra = if lane == Lane::Interactive {
        policy.interactive_reserve
    } else {
        0
    };
    Ok(occupied < policy.max_pending + extra)
}

fn fenced(conn: &Connection, slot: &Reservation, states: &[AdmissionState]) -> Result<Row> {
    let row = required_row(conn, &slot.key)?;
    if row.entry.attempt != slot.attempt
        || row.fence.as_deref() != Some(slot.fence.as_str())
        || !states.contains(&row.entry.state)
    {
        return Err(AdmissionError::StaleAttempt);
    }
    Ok(row)
}

fn save(conn: &Connection, row: &Row) -> Result<()> {
    conn.execute(
        "UPDATE admission_requests SET state=?2,attached=?3,misses=?4,fence=?5,metadata=?6 WHERE key=?1",
        params![row.entry.request.key,row.entry.state.as_str(),row.attached,row.misses,row.fence,serde_json::to_string(&row.entry)?],
    )?;
    Ok(())
}

fn matches_receipt(conn: &Connection, row: &Row, receipt: &CapacityReceipt) -> Result<bool> {
    if row.entry.attempt != receipt.reservation_attempt
        || row.entry.dispatch_attempt_id.as_deref() != Some(receipt.dispatch_attempt_id.as_str())
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM admission_starts
          WHERE key=?1 AND attempt=?2 AND provider=?3 AND estimated_microunits IS ?4 AND at_ms IS ?5)",
        params![
            receipt.key,
            receipt.reservation_attempt,
            row.entry.request.provider,
            row.entry.estimated_microunits,
            row.entry.submitted_at_ms,
        ],
        |record| record.get(0),
    )?)
}

fn pre_effect_deadline(entry: &AdmissionEntry) -> i64 {
    entry.deadline_at_ms.unwrap_or_else(|| {
        entry
            .queued_at_ms
            .saturating_add(DEFAULT_PRE_EFFECT_WAIT_MS)
    })
}

fn expire_elapsed_pre_effect(conn: &Connection, now_ms: i64) -> Result<()> {
    // Recovery backfills old rows before admission starts. On a full queue,
    // inspect only indexed deadlines that could actually free a queue place.
    let mut query = conn.prepare(&format!(
        "{ROWS} WHERE r.key IN (
             SELECT key FROM admission_requests INDEXED BY admission_pre_effect_deadlines
             WHERE state IN ('pending','reserved') AND json_extract(metadata,'$.deadline_at_ms')<=?1
         )"
    ))?;
    let rows = query
        .query_map([now_ms], decode)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for mut row in rows {
        expire_pre_effect(conn, &mut row, now_ms)?;
    }
    Ok(())
}

fn expire_pre_effect(conn: &Connection, row: &mut Row, now_ms: i64) -> Result<bool> {
    let deadline = pre_effect_deadline(&row.entry);
    if !matches!(
        row.entry.state,
        AdmissionState::Pending | AdmissionState::Reserved
    ) || deadline > now_ms
    {
        return Ok(false);
    }
    row.entry.state = AdmissionState::Rejected;
    row.entry.reason = Some(WaitingReason::DeadlineExpired);
    row.entry.deadline_at_ms = Some(deadline);
    row.attached = false;
    row.fence = None;
    save(conn, row)?;
    Ok(true)
}

fn park_row(row: &mut Row, reason: WaitingReason, now_ms: i64) {
    let delay = (50_i64 << row.misses.min(6)).min(2_000);
    row.misses = row.misses.saturating_add(1);
    row.entry.eligible_at_ms = now_ms.saturating_add(delay);
    row.entry.reason = Some(reason);
    row.entry.state = AdmissionState::Pending;
    row.entry.estimated_microunits = None;
    row.fence = None;
}

fn measured_block(policy: &ResourcePolicy, measured: Measurements) -> Option<WaitingReason> {
    fn constraint<T: Ord + Copy>(
        limit: Option<T>,
        observed: Option<T>,
        fails: impl FnOnce(T, T) -> bool,
        unavailable: WaitingReason,
        pressure: WaitingReason,
    ) -> Option<WaitingReason> {
        let limit = limit?;
        match observed {
            Some(value) if fails(value, limit) => Some(pressure),
            None => Some(unavailable),
            Some(_) => None,
        }
    }
    constraint(
        policy.max_machine_processes,
        measured.machine_processes,
        |used, max| used >= max,
        WaitingReason::ProcessCountUnavailable,
        WaitingReason::ProcessPressure,
    )
    .or_else(|| {
        constraint(
            policy.min_available_memory_bytes,
            measured.available_memory_bytes,
            |free, min| free < min,
            WaitingReason::MemoryUnavailable,
            WaitingReason::MemoryPressure,
        )
    })
    .or_else(|| {
        constraint(
            policy.min_workspace_free_bytes,
            measured.workspace_free_bytes,
            |free, min| free < min,
            WaitingReason::DiskUnavailable,
            WaitingReason::DiskPressure,
        )
    })
}

fn estimate(request: &AdmissionRequest, policy: &ResourcePolicy) -> Option<u64> {
    policy
        .providers
        .get(&request.provider)?
        .declared_cost_window?
        .estimated_microunits_per_start
}

fn measurement_is_fresh(entry: &AdmissionEntry, now_ms: i64) -> bool {
    entry.measured_at_ms.is_some_and(|sampled| {
        (0..MEASUREMENT_FRESHNESS_MS).contains(&now_ms.saturating_sub(sampled))
    })
}

fn dispatch_order<'a>(
    open: &'a [Row],
    policy: &ResourcePolicy,
    used: &Usage<'_>,
    now_ms: i64,
    selection_suppressed: &BTreeSet<String>,
    current_sample: Option<(&str, Measurements)>,
) -> Vec<&'a Row> {
    let mut eligible: Vec<_> = open
        .iter()
        .filter(|row| {
            let sample = current_sample.filter(|(key, _)| row.entry.request.key == *key);
            row.attached
                && row.entry.state == AdmissionState::Pending
                && row.entry.eligible_at_ms <= now_ms
                && pre_effect_deadline(&row.entry) > now_ms
                && (sample.is_some() || !selection_suppressed.contains(&row.entry.request.key))
                && used.block(&row.entry.request, policy).is_none()
                && measured_block(
                    policy,
                    sample
                        .map(|(_, measurement)| measurement)
                        .unwrap_or_else(|| {
                            row.entry
                                .measured
                                .filter(|_| measurement_is_fresh(&row.entry, now_ms))
                                .unwrap_or_default()
                        }),
                )
                .is_none()
        })
        .collect();
    eligible.sort_by_key(|row| {
        let aged = now_ms.saturating_sub(row.entry.queued_at_ms) >= PROMOTE_AFTER_MS;
        let priority = row.entry.request.lane == Lane::Background && !aged;
        (
            priority,
            !aged,
            row.owner_rotation,
            row.project_rotation,
            row.order,
        )
    });
    eligible
}

#[derive(Default)]
struct ProviderUsage {
    started: u64,
    cost: u64,
    cost_unknown: bool,
    history_unavailable: bool,
}

impl ProviderUsage {
    fn read(
        conn: &Connection,
        provider: &str,
        limits: &ProviderPolicy,
        now_ms: i64,
        reservations: &[Option<u64>],
    ) -> Result<Self> {
        let mut window = Self::default();
        if limits.start_window.is_some() || limits.declared_cost_window.is_some() {
            let longest_window = limits
                .start_window
                .map_or(0, |limit| limit.seconds)
                .max(limits.declared_cost_window.map_or(0, |limit| limit.seconds));
            let earliest_charge = now_ms.saturating_sub(i64::from(longest_window) * 1_000);
            window.history_unavailable = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM admission_requests r
                 WHERE r.key IN (
                     SELECT key FROM admission_requests
                     WHERE state IN ('submitted','unknown') AND json_extract(metadata,'$.request.provider')=?1
                     UNION ALL
                     SELECT key FROM admission_requests INDEXED BY admission_recorded_provider_time
                     WHERE state IN ('completed','cancelled') AND json_extract(metadata,'$.request.provider')=?1
                       AND json_extract(metadata,'$.submitted_at_ms')>?2
                 )
                   AND NOT EXISTS(SELECT 1 FROM admission_starts s WHERE s.key=r.key
                     AND s.attempt=json_extract(r.metadata,'$.attempt') AND s.provider=?1
                     AND s.at_ms IS json_extract(r.metadata,'$.submitted_at_ms')
                     AND s.estimated_microunits IS json_extract(r.metadata,'$.estimated_microunits')))",
                params![provider, earliest_charge],
                |row| row.get(0),
            )?;
            if window.history_unavailable {
                return Ok(window);
            }
        }
        if let Some(limit) = limits.start_window {
            let floor = now_ms.saturating_sub(i64::from(limit.seconds) * 1_000);
            let starts: u64 = conn.query_row(
                "SELECT count(*) FROM admission_starts WHERE provider=?1 AND at_ms>?2",
                params![provider, floor],
                |row| row.get(0),
            )?;
            window.started = starts.saturating_add(reservations.len() as u64);
        }
        if let Some(limit) = limits.declared_cost_window {
            let floor = now_ms.saturating_sub(i64::from(limit.seconds) * 1_000);
            let mut costs = conn.prepare(
                "SELECT estimated_microunits FROM admission_starts WHERE provider=?1 AND at_ms>?2",
            )?;
            let rows =
                costs.query_map(params![provider, floor], |row| row.get::<_, Option<u64>>(0))?;
            // SQLite's SUM of independently valid amounts can overflow.
            for cost in rows.chain(reservations.iter().copied().map(Ok)) {
                match cost? {
                    Some(value) => window.cost = window.cost.saturating_add(value),
                    None => window.cost_unknown = true,
                }
            }
        }
        Ok(window)
    }

    fn block(&self, limits: &ProviderPolicy) -> Option<WaitingReason> {
        if self.history_unavailable {
            return Some(WaitingReason::ProviderBudgetUnavailable);
        }
        if limits
            .start_window
            .is_some_and(|limit| self.started >= u64::from(limit.max_starts))
        {
            return Some(WaitingReason::ProviderStartWindow);
        }
        if let Some(limit) = limits.declared_cost_window {
            let Some(estimate) = limit
                .estimated_microunits_per_start
                .filter(|_| !self.cost_unknown)
            else {
                return Some(WaitingReason::CostEstimateUnavailable);
            };
            if self.cost.saturating_add(estimate) > limit.max_microunits {
                return Some(WaitingReason::DeclaredCostWindow);
            }
        }
        None
    }
}

struct Usage<'a> {
    active: Vec<&'a AdmissionEntry>,
    windows: BTreeMap<&'a str, ProviderUsage>,
}

impl<'a> Usage<'a> {
    fn new(
        conn: &Connection,
        open: &'a [Row],
        policy: &'a ResourcePolicy,
        now_ms: i64,
    ) -> Result<Self> {
        let active: Vec<_> = open
            .iter()
            .map(|row| &row.entry)
            .filter(|entry| entry.state != AdmissionState::Pending)
            .collect();
        let mut windows = BTreeMap::new();
        for (provider, limits) in &policy.providers {
            let reservations: Vec<_> = active
                .iter()
                .copied()
                .filter(|entry| {
                    entry.state == AdmissionState::Reserved && &entry.request.provider == provider
                })
                .map(|entry| entry.estimated_microunits)
                .collect();
            windows.insert(
                provider.as_str(),
                ProviderUsage::read(conn, provider, limits, now_ms, &reservations)?,
            );
        }
        Ok(Self { active, windows })
    }

    fn block(&self, request: &AdmissionRequest, policy: &ResourcePolicy) -> Option<WaitingReason> {
        if self.active.len() >= policy.max_active as usize {
            return Some(WaitingReason::MachineCapacity);
        }
        if request.lane == Lane::Background
            && self
                .active
                .iter()
                .filter(|entry| entry.request.lane == Lane::Background)
                .count()
                >= (policy.max_active - policy.interactive_reserve) as usize
        {
            return Some(WaitingReason::InteractiveReserve);
        }
        if policy.max_active_per_owner.is_some_and(|limit| {
            self.active
                .iter()
                .filter(|entry| entry.request.owner == request.owner)
                .count()
                >= limit as usize
        }) {
            return Some(WaitingReason::OwnerCapacity);
        }
        if policy.max_active_per_project.is_some_and(|limit| {
            self.active
                .iter()
                .filter(|entry| entry.request.project == request.project)
                .count()
                >= limit as usize
        }) {
            return Some(WaitingReason::ProjectCapacity);
        }
        let limits = policy.providers.get(&request.provider)?;
        let usage = self.windows.get(request.provider.as_str())?;
        if limits.max_active.is_some_and(|limit| {
            self.active
                .iter()
                .filter(|entry| entry.request.provider == request.provider)
                .count()
                >= limit as usize
        }) {
            return Some(WaitingReason::ProviderCapacity);
        }
        usage.block(limits)
    }
}
