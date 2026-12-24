use super::*;

fn may_begin_effect(
    store: &mut AdmissionStore,
    receipt: &CapacityReceipt,
    now_ms: i64,
) -> Result<bool> {
    store
        .with_effect_permission(receipt, || now_ms, || ())
        .map(|result| result.is_some())
}

fn request(id: &str, owner: &str, lane: Lane) -> AdmissionRequest {
    AdmissionRequest {
        key: id.into(),
        owner: owner.into(),
        project: "example".into(),
        provider: "fixture".into(),
        input_digest: "a".repeat(64),
        lane,
    }
}

fn reserve(store: &mut AdmissionStore, id: &str, now: i64) -> Reservation {
    match store.select(id, now, Measurements::default()).unwrap() {
        Selection::Reserved(slot) => slot,
        result => panic!("expected reservation for {id}: {result:?}"),
    }
}

fn finish(store: &mut AdmissionStore, slot: &Reservation, now: i64) {
    let receipt = admitted(store, slot, now, Measurements::default());
    store
        .reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, false)
        .unwrap();
}

fn submit(
    store: &mut AdmissionStore,
    slot: &Reservation,
    now: i64,
    measured: Measurements,
) -> Result<Submission> {
    store.submit(
        slot,
        &format!("fixture:{}:{}", slot.key, slot.attempt),
        now,
        measured,
    )
}

fn admitted(
    store: &mut AdmissionStore,
    slot: &Reservation,
    now: i64,
    measured: Measurements,
) -> CapacityReceipt {
    match submit(store, slot, now, measured).unwrap() {
        Submission::Admitted(receipt) => receipt,
        result => panic!("expected a submitted reservation: {result:?}"),
    }
}

fn small_policy() -> ResourcePolicy {
    ResourcePolicy {
        max_active: 2,
        ..ResourcePolicy::default()
    }
}

#[test]
fn rotating_owners_and_retry_backoff_leave_the_interactive_reserve_available() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store.set_policy(&small_policy()).unwrap();
    for (id, owner, lane) in [
        ("first", "a", Lane::Background),
        ("second", "a", Lane::Background),
        ("different", "b", Lane::Background),
    ] {
        assert_eq!(
            store.enroll(&request(id, owner, lane), 0).unwrap(),
            Enrollment::Attached
        );
    }
    let first = reserve(&mut store, "first", 0);
    assert_eq!(
        store.select("second", 0, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::InteractiveReserve)
    );
    assert_eq!(
        store
            .select("different", 0, Measurements::default())
            .unwrap(),
        Selection::Waiting(WaitingReason::InteractiveReserve)
    );

    store
        .enroll(&request("interactive", "a", Lane::Interactive), 1)
        .unwrap();
    let interactive = reserve(&mut store, "interactive", 1);
    store
        .park(&first, WaitingReason::ConversationBusy, 2)
        .unwrap();
    let parked = store.entry("first").unwrap().unwrap();
    assert_eq!(parked.queued_at_ms, 0);
    assert_eq!(parked.eligible_at_ms, 52);
    assert_eq!(parked.state, AdmissionState::Pending);
    assert!(matches!(
        submit(&mut store, &first, 3, Measurements::default()),
        Err(AdmissionError::StaleAttempt)
    ));
    assert_eq!(
        store.select("second", 3, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::QueueOrder)
    );
    let different = reserve(&mut store, "different", 3);
    finish(&mut store, &different, 4);
    finish(&mut store, &interactive, 5);
    let second = reserve(&mut store, "second", 6);
    finish(&mut store, &second, 7);
    let retried = reserve(&mut store, "first", 53);
    assert_eq!(retried.attempt(), 2);
}

#[test]
fn age_promotes_a_starved_request_without_expanding_background_capacity() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store.set_policy(&small_policy()).unwrap();
    store
        .enroll(&request("waiting", "a", Lane::Background), 0)
        .unwrap();
    store
        .enroll(&request("foreground", "b", Lane::Interactive), 100)
        .unwrap();
    assert_eq!(
        store.snapshot(100).unwrap().dispatch_order,
        ["foreground", "waiting"]
    );
    let background = reserve(&mut store, "waiting", PROMOTE_AFTER_MS);
    store
        .enroll(&request("other", "a", Lane::Background), PROMOTE_AFTER_MS)
        .unwrap();
    assert_eq!(
        store
            .select("other", PROMOTE_AFTER_MS, Measurements::default())
            .unwrap(),
        Selection::Waiting(WaitingReason::InteractiveReserve)
    );
    let foreground = reserve(&mut store, "foreground", PROMOTE_AFTER_MS);
    finish(&mut store, &background, PROMOTE_AFTER_MS);
    finish(&mut store, &foreground, PROMOTE_AFTER_MS);
}

#[test]
fn qa_rotation_shares_capacity_between_owners_with_different_project_counts() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store.set_policy(&small_policy()).unwrap();
    for (id, owner, project) in [
        ("hot-a", "hot", "project-a"),
        ("hot-b", "hot", "project-b"),
        ("hot-c", "hot", "project-c"),
        ("quiet", "quiet", "project-a"),
    ] {
        let mut candidate = request(id, owner, Lane::Background);
        candidate.project = project.into();
        store.enroll(&candidate, 0).unwrap();
    }
    let first = reserve(&mut store, "hot-a", 0);
    finish(&mut store, &first, 1);
    let quiet = reserve(&mut store, "quiet", 2);
    finish(&mut store, &quiet, 3);
    assert_eq!(
        store.snapshot(4).unwrap().dispatch_order,
        ["hot-b", "hot-c"]
    );
}

#[test]
fn qa_unavailable_workspace_measurement_does_not_block_healthy_owner() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store
        .set_policy(&ResourcePolicy {
            min_workspace_free_bytes: Some(100),
            ..small_policy()
        })
        .unwrap();
    let unavailable = request("unavailable", "a", Lane::Interactive);
    let mut healthy = request("healthy", "b", Lane::Interactive);
    healthy.project = "other-workspace".into();
    store.enroll(&unavailable, 0).unwrap();
    store.enroll(&healthy, 0).unwrap();

    assert_eq!(
        store
            .select("unavailable", 1, Measurements::default())
            .unwrap(),
        Selection::Waiting(WaitingReason::DiskUnavailable)
    );
    let enough = Measurements {
        workspace_free_bytes: Some(120),
        ..Measurements::default()
    };
    assert!(matches!(
        store.select("healthy", 1, enough).unwrap(),
        Selection::Reserved(_)
    ));
    let parked = store.entry("unavailable").unwrap().unwrap();
    assert_eq!(parked.eligible_at_ms, 51);
    assert_eq!(parked.queued_at_ms, 0);
    assert!(matches!(
        store.select("unavailable", 51, enough).unwrap(),
        Selection::Reserved(_)
    ));
}

#[test]
fn obsolete_or_refreshing_samples_do_not_obstruct_ready_work() {
    for (now, refreshing, reattached) in [
        (3, true, false),
        (MEASUREMENT_FRESHNESS_MS + 2, false, false),
        (3, false, true),
    ] {
        let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
        store
            .set_policy(&ResourcePolicy {
                max_active: 1,
                min_workspace_free_bytes: Some(100),
                ..ResourcePolicy::default()
            })
            .unwrap();
        let sample = Measurements {
            workspace_free_bytes: Some(120),
            ..Measurements::default()
        };
        let earlier = request("earlier", "a", Lane::Interactive);
        for entry in [
            request("holder", "holder", Lane::Interactive),
            earlier.clone(),
            request("healthy", "b", Lane::Interactive),
        ] {
            store.enroll(&entry, 0).unwrap();
        }
        let Selection::Reserved(holder) = store.select("holder", 0, sample).unwrap() else {
            panic!("the holder starts with available space");
        };
        let holder = admitted(&mut store, &holder, 1, sample);
        assert_eq!(
            store.select("earlier", 1, sample).unwrap(),
            Selection::Waiting(WaitingReason::MachineCapacity)
        );
        store
            .reconcile_terminal(&holder, CapacityClosure::ProcessClosed, false)
            .unwrap();

        if refreshing {
            store.begin_measurement("earlier");
        }
        if reattached {
            store.detach("earlier", None).unwrap();
            assert_eq!(store.enroll(&earlier, 2).unwrap(), Enrollment::Attached);
        }
        assert!(matches!(
            store.select("healthy", now, sample).unwrap(),
            Selection::Reserved(_)
        ));
    }
}

#[test]
fn failed_refresh_during_backoff_revokes_the_previous_sample() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store
        .set_policy(&ResourcePolicy {
            min_workspace_free_bytes: Some(100),
            ..small_policy()
        })
        .unwrap();
    store
        .enroll(&request("earlier", "a", Lane::Interactive), 0)
        .unwrap();
    store
        .enroll(&request("healthy", "a", Lane::Interactive), 1)
        .unwrap();
    let sample = Measurements {
        workspace_free_bytes: Some(120),
        ..Measurements::default()
    };
    let Selection::Reserved(earlier) = store.select("earlier", 0, sample).unwrap() else {
        panic!("the earlier request starts with available space");
    };
    store
        .park(&earlier, WaitingReason::ConversationBusy, 1)
        .unwrap();
    store.begin_measurement("earlier");
    assert_eq!(
        store.select("earlier", 2, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::ConversationBusy)
    );
    assert!(matches!(
        store.select("healthy", 51, sample).unwrap(),
        Selection::Reserved(_)
    ));
}

#[test]
fn failed_settlement_keeps_abandoned_passing_sample_out_of_dispatch() {
    let settlements: [fn(&mut AdmissionStore) -> Result<()>; 3] = [
        |store| store.detach("abandoned", None),
        |store| store.cancel("abandoned").map(drop),
        |store| {
            store
                .reject("abandoned", WaitingReason::DiskUnavailable)
                .map(drop)
        },
    ];
    for settle in settlements {
        assert_busy_settlement_is_suppressed(settle);
    }
}

fn assert_busy_settlement_is_suppressed(settle: impl FnOnce(&mut AdmissionStore) -> Result<()>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    store
        .set_policy(&ResourcePolicy {
            max_active: 1,
            min_workspace_free_bytes: Some(100),
            ..ResourcePolicy::default()
        })
        .unwrap();
    let sample = Measurements {
        workspace_free_bytes: Some(120),
        ..Measurements::default()
    };
    for key in ["holder", "abandoned", "healthy"] {
        store
            .enroll(&request(key, "same-owner", Lane::Interactive), 0)
            .unwrap();
    }
    let Selection::Reserved(holder) = store.select("holder", 0, sample).unwrap() else {
        panic!("the holder starts with available space");
    };
    let holder = admitted(&mut store, &holder, 1, sample);
    assert_eq!(
        store.select("abandoned", 1, sample).unwrap(),
        Selection::Waiting(WaitingReason::MachineCapacity)
    );
    store
        .reconcile_terminal(&holder, CapacityClosure::ProcessClosed, false)
        .unwrap();

    store.begin_measurement("abandoned");
    let peer = Connection::open(&path).unwrap();
    peer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(matches!(
        settle(&mut store),
        Err(AdmissionError::Storage(_))
    ));
    peer.execute_batch("ROLLBACK").unwrap();

    assert!(matches!(
        store.select("healthy", 2, sample).unwrap(),
        Selection::Reserved(_)
    ));
}

#[test]
fn foreground_can_enter_when_background_work_fills_the_shared_queue() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    let policy = ResourcePolicy {
        max_pending: 1,
        ..small_policy()
    };
    store.set_policy(&policy).unwrap();
    store
        .enroll_until(
            &request("background", "owner", Lane::Background),
            0,
            Some(100),
        )
        .unwrap();
    let background = reserve(&mut store, "background", 0);
    assert!(matches!(
        store.enroll(&request("another", "owner", Lane::Background), 1),
        Err(AdmissionError::QueueFull)
    ));
    store
        .park(&background, WaitingReason::ConversationBusy, 1)
        .unwrap();
    store
        .enroll(&request("foreground", "owner", Lane::Interactive), 2)
        .unwrap();
    assert!(matches!(
        store.enroll(&request("extra", "owner", Lane::Interactive), 2),
        Err(AdmissionError::QueueFull)
    ));
    let foreground = reserve(&mut store, "foreground", 2);
    assert_eq!(
        store
            .reject("foreground", WaitingReason::LifecycleBusy)
            .unwrap(),
        AdmissionState::Rejected
    );
    let entry = store.entry("foreground").unwrap().unwrap();
    assert_eq!(entry.reason, Some(WaitingReason::LifecycleBusy));
    assert!(!entry.cancellation_requested);
    assert!(matches!(
        submit(&mut store, &foreground, 3, Measurements::default()),
        Err(AdmissionError::StaleAttempt)
    ));
    store
        .enroll(&request("replacement", "owner", Lane::Background), 100)
        .unwrap();
    let expired = store.entry("background").unwrap().unwrap();
    assert_eq!(expired.state, AdmissionState::Rejected);
    assert_eq!(expired.reason, Some(WaitingReason::DeadlineExpired));
}

#[test]
fn an_expired_unsubmitted_reservation_cannot_strand_host_capacity() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store
        .set_policy(&ResourcePolicy {
            max_active: 1,
            max_pending: 1,
            ..ResourcePolicy::default()
        })
        .unwrap();
    store
        .enroll_until(
            &request("abandoned", "first", Lane::Interactive),
            0,
            Some(10),
        )
        .unwrap();
    let abandoned = reserve(&mut store, "abandoned", 0);
    store
        .enroll(&request("next", "second", Lane::Interactive), 1)
        .unwrap();
    assert_eq!(
        store.select("next", 9, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::MachineCapacity)
    );

    reserve(&mut store, "next", 10);
    let expired = store.entry("abandoned").unwrap().unwrap();
    assert_eq!(expired.state, AdmissionState::Rejected);
    assert_eq!(expired.reason, Some(WaitingReason::DeadlineExpired));
    assert!(matches!(
        submit(&mut store, &abandoned, 11, Measurements::default()),
        Err(AdmissionError::StaleAttempt)
    ));
}

#[test]
fn restart_reconstructs_both_safe_retries_and_unknown_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    let policy = small_policy();
    store.set_policy(&policy).unwrap();
    let started = request("submitted", "a", Lane::Interactive);
    let leased = request("reserved", "b", Lane::Background);
    let waiting = request("waiting", "a", Lane::Background);
    store.enroll_until(&started, 10, Some(12)).unwrap();
    let submitted = reserve(&mut store, "submitted", 10);
    let receipt = admitted(&mut store, &submitted, 11, Measurements::default());
    assert!(may_begin_effect(&mut store, &receipt, 11).unwrap());
    assert!(!may_begin_effect(&mut store, &receipt, 12).unwrap());
    store.enroll_until(&leased, 12, Some(17)).unwrap();
    let old = reserve(&mut store, "reserved", 12);
    store.enroll(&waiting, 13).unwrap();
    drop(store);

    let mut store = AdmissionStore::open(&path).unwrap();
    store.recover(14).unwrap();
    assert_eq!(
        store.entry("submitted").unwrap().unwrap().state,
        AdmissionState::Unknown
    );
    assert!(!may_begin_effect(&mut store, &receipt, 14).unwrap());
    assert_eq!(
        store.entry("waiting").unwrap().unwrap().reason,
        Some(WaitingReason::AwaitingOwner)
    );
    assert!(store.snapshot(14).unwrap().dispatch_order.is_empty());
    assert_eq!(
        store.reattach(&started, 14).unwrap(),
        Enrollment::Existing(AdmissionState::Unknown)
    );
    let missing = request("missing", "a", Lane::Interactive);
    assert!(matches!(
        store.reattach(&missing, 14),
        Err(AdmissionError::Invalid(_))
    ));
    assert!(store.entry(&missing.key).unwrap().is_none());
    assert_eq!(
        store.enroll_until(&leased, 14, Some(25)).unwrap(),
        Enrollment::Attached
    );
    assert_eq!(
        store.entry("reserved").unwrap().unwrap().deadline_at_ms,
        Some(17)
    );
    let new = reserve(&mut store, "reserved", 14);
    assert_eq!(new.attempt(), 2);
    assert_eq!(store.reattach(&waiting, 14).unwrap(), Enrollment::Attached);
    assert!(matches!(
        submit(&mut store, &old, 15, Measurements::default()),
        Err(AdmissionError::StaleAttempt)
    ));
    assert_eq!(
        submit(&mut store, &new, 17, Measurements::default()).unwrap(),
        Submission::Waiting(WaitingReason::DeadlineExpired)
    );
    assert_eq!(store.cancel("submitted").unwrap(), AdmissionState::Unknown);
    assert_eq!(store.cancel("reserved").unwrap(), AdmissionState::Cancelled);
    assert_eq!(store.cancel("waiting").unwrap(), AdmissionState::Cancelled);
    assert!(matches!(
        submit(&mut store, &new, 18, Measurements::default()),
        Err(AdmissionError::StaleAttempt)
    ));
    let wrong_ordinal = CapacityReceipt {
        reservation_attempt: receipt.reservation_attempt + 1,
        ..receipt.clone()
    };
    let wrong_dispatch = CapacityReceipt {
        dispatch_attempt_id: "unrelated-dispatch".into(),
        ..receipt.clone()
    };
    for stale in [wrong_ordinal, wrong_dispatch] {
        assert!(matches!(
            store.reconcile_terminal(&stale, CapacityClosure::ProcessClosed, true),
            Err(AdmissionError::StaleAttempt)
        ));
    }
    assert_eq!(
        store.entry("submitted").unwrap().unwrap().state,
        AdmissionState::Unknown
    );
    for cancelled in [true, false] {
        store
            .reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, cancelled)
            .unwrap();
    }
    assert!(matches!(
        store.reconcile_terminal(&receipt, CapacityClosure::NoProcess, true),
        Err(AdmissionError::StaleAttempt)
    ));
    assert_eq!(
        store.entry("submitted").unwrap().unwrap().state,
        AdmissionState::Cancelled
    );
}

#[test]
fn qa_detached_requests_without_a_caller_deadline_stop_occupying_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    store
        .set_policy(&ResourcePolicy {
            max_pending: 1,
            ..small_policy()
        })
        .unwrap();
    let orphan = request("orphan", "a", Lane::Background);
    store.enroll(&orphan, 0).unwrap();
    store.detach("orphan", None).unwrap();
    assert_eq!(
        store.entry("orphan").unwrap().unwrap().deadline_at_ms,
        Some(DEFAULT_PRE_EFFECT_WAIT_MS)
    );
    store.conn.execute(
        "UPDATE admission_requests SET metadata=json_set(metadata,'$.deadline_at_ms',NULL) WHERE key='orphan'",
        [],
    ).unwrap();
    drop(store);

    let mut reopened = AdmissionStore::open(&path).unwrap();
    let next_day = 24 * 60 * 60 * 1_000;
    reopened.recover(next_day).unwrap();
    assert_eq!(
        reopened.enroll(&orphan, next_day).unwrap(),
        Enrollment::Existing(AdmissionState::Rejected)
    );
    assert_eq!(
        reopened.entry("orphan").unwrap().unwrap().reason,
        Some(WaitingReason::DeadlineExpired)
    );
    assert_eq!(
        reopened
            .enroll(&request("healthy", "b", Lane::Background), next_day)
            .unwrap(),
        Enrollment::Attached
    );
}

#[test]
fn qa_declared_cost_consumption_survives_restart_and_exact_closure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    let mut policy = small_policy();
    policy.providers.insert(
        "fixture".into(),
        ProviderPolicy {
            declared_cost_window: Some(DeclaredCostWindow {
                seconds: 10,
                max_microunits: 100,
                estimated_microunits_per_start: Some(70),
            }),
            ..ProviderPolicy::default()
        },
    );
    store.set_policy(&policy).unwrap();
    store
        .enroll(&request("old", "a", Lane::Interactive), 10)
        .unwrap();
    let old = reserve(&mut store, "old", 10);
    let receipt = admitted(&mut store, &old, 12, Measurements::default());
    drop(store);

    let mut reopened = AdmissionStore::open(&path).unwrap();
    reopened.recover(13).unwrap();
    reopened
        .reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, false)
        .unwrap();
    reopened
        .enroll(&request("new", "b", Lane::Interactive), 13)
        .unwrap();
    assert_eq!(
        reopened
            .select("new", 10_011, Measurements::default())
            .unwrap(),
        Selection::Waiting(WaitingReason::DeclaredCostWindow)
    );
    reserve(&mut reopened, "new", 10_012);
}

#[test]
fn submitted_dispatch_identity_cannot_be_charged_again_after_exact_closure() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store.set_policy(&small_policy()).unwrap();
    store
        .enroll(&request("original", "a", Lane::Interactive), 0)
        .unwrap();
    let original = reserve(&mut store, "original", 0);
    let receipt = admitted(&mut store, &original, 1, Measurements::default());
    assert!(may_begin_effect(&mut store, &receipt, 1).unwrap());
    assert_eq!(store.cancel("original").unwrap(), AdmissionState::Submitted);
    assert!(!may_begin_effect(&mut store, &receipt, 1).unwrap());
    store
        .reconcile_terminal(&receipt, CapacityClosure::NoProcess, true)
        .unwrap();

    store
        .enroll(&request("new-key", "b", Lane::Interactive), 2)
        .unwrap();
    let duplicate = reserve(&mut store, "new-key", 2);
    assert!(matches!(
        store.submit(
            &duplicate,
            &receipt.dispatch_attempt_id,
            3,
            Measurements::default()
        ),
        Err(AdmissionError::KeyConflict)
    ));
    assert_eq!(
        store.entry("new-key").unwrap().unwrap().state,
        AdmissionState::Reserved
    );
    let next = admitted(&mut store, &duplicate, 3, Measurements::default());
    assert!(may_begin_effect(&mut store, &next, 3).unwrap());
}

#[test]
fn incomplete_submission_history_keeps_ownership_fenced() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    let mut policy = small_policy();
    policy.providers.insert(
        "fixture".into(),
        ProviderPolicy {
            start_window: Some(StartWindow {
                seconds: 10,
                max_starts: 1,
            }),
            ..ProviderPolicy::default()
        },
    );
    store.set_policy(&policy).unwrap();
    store
        .enroll(&request("original", "a", Lane::Interactive), 0)
        .unwrap();
    let slot = reserve(&mut store, "original", 0);
    let receipt = admitted(&mut store, &slot, 1, Measurements::default());
    store
        .conn
        .execute("DELETE FROM admission_starts WHERE key='original'", [])
        .unwrap();

    assert!(!may_begin_effect(&mut store, &receipt, 2).unwrap());
    store.recover(3).unwrap();
    assert!(matches!(
        store.reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, false),
        Err(AdmissionError::StaleAttempt)
    ));
    assert_eq!(
        store.entry("original").unwrap().unwrap().state,
        AdmissionState::Unknown
    );
    store
        .enroll(&request("same-provider", "b", Lane::Interactive), 4)
        .unwrap();
    assert_eq!(
        store
            .select("same-provider", 4, Measurements::default())
            .unwrap(),
        Selection::Waiting(WaitingReason::ProviderBudgetUnavailable)
    );
    let mut independent = request("independent", "b", Lane::Interactive);
    independent.provider = "other".into();
    store.enroll(&independent, 4).unwrap();
    reserve(&mut store, "independent", 4);
}

#[test]
fn missing_closed_charge_still_blocks_its_provider_window() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    let mut policy = small_policy();
    policy.providers.insert(
        "fixture".into(),
        ProviderPolicy {
            start_window: Some(StartWindow {
                seconds: 10,
                max_starts: 1,
            }),
            ..ProviderPolicy::default()
        },
    );
    store.set_policy(&policy).unwrap();
    store
        .enroll(&request("closed", "a", Lane::Interactive), 0)
        .unwrap();
    let closed = reserve(&mut store, "closed", 0);
    finish(&mut store, &closed, 1);
    store
        .conn
        .execute("DELETE FROM admission_starts WHERE key='closed'", [])
        .unwrap();

    store
        .enroll(&request("next", "b", Lane::Interactive), 2)
        .unwrap();
    assert_eq!(
        store.select("next", 2, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::ProviderBudgetUnavailable)
    );
    reserve(&mut store, "next", 10_001);
}

#[test]
fn a_failed_drop_write_revokes_live_effect_permission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    store
        .enroll(&request("original", "a", Lane::Interactive), 0)
        .unwrap();
    let slot = reserve(&mut store, "original", 0);
    let receipt = admitted(&mut store, &slot, 1, Measurements::default());
    assert!(may_begin_effect(&mut store, &receipt, 2).unwrap());

    let peer = Connection::open(&path).unwrap();
    peer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(matches!(
        store.mark_unknown(&slot),
        Err(AdmissionError::Storage(_))
    ));
    peer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        store.entry("original").unwrap().unwrap().state,
        AdmissionState::Submitted
    );
    assert!(!may_begin_effect(&mut store, &receipt, 3).unwrap());
    let mut reopened = AdmissionStore::open(&path).unwrap();
    assert!(!may_begin_effect(&mut reopened, &receipt, 3).unwrap());
}

#[test]
fn effect_authorization_and_owner_cancellation_are_serialized() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut store = AdmissionStore::open(&path).unwrap();
    let mut operator = AdmissionStore::open(&path).unwrap();
    operator.conn.busy_timeout(Duration::ZERO).unwrap();
    store
        .enroll(&request("start", "a", Lane::Interactive), 0)
        .unwrap();
    let slot = reserve(&mut store, "start", 0);
    let receipt = admitted(&mut store, &slot, 1, Measurements::default());

    let result = store
        .with_effect_permission(
            &receipt,
            || 2,
            || {
                assert!(matches!(
                    operator.cancel("start"),
                    Err(AdmissionError::Storage(rusqlite::Error::SqliteFailure(error, _)))
                        if error.code == rusqlite::ErrorCode::DatabaseBusy
                ));
                "canonical transition committed"
            },
        )
        .unwrap();
    assert_eq!(result, Some("canonical transition committed"));
    assert_eq!(operator.cancel("start").unwrap(), AdmissionState::Submitted);
    assert_eq!(
        store
            .with_effect_permission(&receipt, || 3, || panic!("cancellation already committed"))
            .unwrap(),
        None::<()>
    );
    assert_eq!(
        store.entry("start").unwrap().unwrap().state,
        AdmissionState::Submitted
    );
    assert!(!store.begin_temporary_effect(&receipt, || 3).unwrap());
    assert_eq!(
        operator
            .entry("start")
            .unwrap()
            .unwrap()
            .temporary_effect_possible_at_ms,
        None
    );
    store
        .reconcile_terminal(&receipt, CapacityClosure::NoProcess, true)
        .unwrap();

    store
        .enroll(&request("temporary", "a", Lane::Interactive), 4)
        .unwrap();
    let slot = reserve(&mut store, "temporary", 4);
    let receipt = admitted(&mut store, &slot, 4, Measurements::default());
    assert!(store.begin_temporary_effect(&receipt, || 5).unwrap());
    assert!(!store.begin_temporary_effect(&receipt, || 6).unwrap());
    assert_eq!(
        operator.cancel("temporary").unwrap(),
        AdmissionState::Submitted
    );
    assert_eq!(
        operator
            .entry("temporary")
            .unwrap()
            .unwrap()
            .temporary_effect_possible_at_ms,
        Some(5)
    );
}

#[test]
fn an_inconsistent_indexed_state_cannot_hide_an_occupied_slot() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    store
        .set_policy(&ResourcePolicy {
            max_active: 1,
            ..ResourcePolicy::default()
        })
        .unwrap();
    store
        .enroll(&request("original", "a", Lane::Interactive), 0)
        .unwrap();
    store
        .enroll(&request("next", "b", Lane::Interactive), 1)
        .unwrap();
    let slot = reserve(&mut store, "original", 0);
    let receipt = admitted(&mut store, &slot, 1, Measurements::default());
    store
        .conn
        .execute(
            "UPDATE admission_requests SET state='completed' WHERE key='original'",
            [],
        )
        .unwrap();

    assert!(matches!(
        store.select("next", 2, Measurements::default()),
        Err(AdmissionError::Invalid(_))
    ));
    assert!(matches!(
        may_begin_effect(&mut store, &receipt, 2),
        Err(AdmissionError::Invalid(_))
    ));
    assert!(matches!(store.snapshot(2), Err(AdmissionError::Invalid(_))));
}

#[test]
fn requires_measurements_and_fences_budget_revision_at_submission() {
    let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
    let mut policy = small_policy();
    policy.max_pending = 1;
    policy.min_available_memory_bytes = Some(100);
    policy.providers.insert(
        "fixture".into(),
        ProviderPolicy {
            max_active: Some(2),
            start_window: Some(StartWindow {
                seconds: 10,
                max_starts: 2,
            }),
            declared_cost_window: Some(DeclaredCostWindow {
                seconds: 10,
                max_microunits: 100,
                estimated_microunits_per_start: Some(70),
            }),
        },
    );
    store.set_policy(&policy).unwrap();
    let first = request("first", "a", Lane::Interactive);
    let second = request("second", "b", Lane::Background);
    store.enroll(&first, 0).unwrap();
    assert!(matches!(
        store.enroll(&second, 0),
        Err(AdmissionError::QueueFull)
    ));
    assert_eq!(
        store.select("first", 0, Measurements::default()).unwrap(),
        Selection::Waiting(WaitingReason::MemoryUnavailable)
    );
    let enough = Measurements {
        available_memory_bytes: Some(120),
        ..Measurements::default()
    };
    let Selection::Reserved(slot) = store.select("first", 50, enough).unwrap() else {
        panic!("expected first slot")
    };
    store.set_policy(&policy).unwrap();
    assert_eq!(
        submit(&mut store, &slot, 50, enough).unwrap(),
        Submission::Waiting(WaitingReason::PolicyChanged)
    );
    store.park(&slot, WaitingReason::PolicyChanged, 50).unwrap();
    let Selection::Reserved(slot) = store.select("first", 150, enough).unwrap() else {
        panic!("expected new first slot")
    };
    let receipt = admitted(&mut store, &slot, 151, enough);
    store
        .reconcile_terminal(&receipt, CapacityClosure::ProcessClosed, false)
        .unwrap();
    store.enroll(&second, 152).unwrap();
    assert_eq!(
        store.select("second", 153, enough).unwrap(),
        Selection::Waiting(WaitingReason::DeclaredCostWindow)
    );
    policy.providers.get_mut("fixture").unwrap().start_window = Some(StartWindow {
        seconds: 10,
        max_starts: 1,
    });
    store.set_policy(&policy).unwrap();
    assert_eq!(
        store.select("second", 154, enough).unwrap(),
        Selection::Waiting(WaitingReason::ProviderStartWindow)
    );
    assert!(matches!(
        store.select("second", 10_151, enough).unwrap(),
        Selection::Reserved(_)
    ));
}

#[test]
fn clock_rollback_cannot_overspend_provider_windows_at_submission() {
    for (limits, expected) in [
        (
            ProviderPolicy {
                start_window: Some(StartWindow {
                    seconds: 10,
                    max_starts: 1,
                }),
                ..ProviderPolicy::default()
            },
            WaitingReason::ProviderStartWindow,
        ),
        (
            ProviderPolicy {
                declared_cost_window: Some(DeclaredCostWindow {
                    seconds: 10,
                    max_microunits: 100,
                    estimated_microunits_per_start: Some(70),
                }),
                ..ProviderPolicy::default()
            },
            WaitingReason::DeclaredCostWindow,
        ),
    ] {
        let mut store = AdmissionStore::initialize(Connection::open_in_memory().unwrap()).unwrap();
        let mut policy = small_policy();
        policy.providers.insert("fixture".into(), limits);
        store.set_policy(&policy).unwrap();
        store
            .enroll(&request("original", "a", Lane::Interactive), 0)
            .unwrap();
        let first = reserve(&mut store, "original", 1_000);
        finish(&mut store, &first, 1_000);
        store
            .enroll(&request("next", "b", Lane::Interactive), 1_001)
            .unwrap();
        let next = reserve(&mut store, "next", 11_000);

        assert_eq!(
            submit(&mut store, &next, 10_900, Measurements::default()).unwrap(),
            Submission::Waiting(expected)
        );
        assert_eq!(
            store.entry("next").unwrap().unwrap().state,
            AdmissionState::Reserved
        );
        admitted(&mut store, &next, 11_000, Measurements::default());
    }
}
