//! Concrete hegel state-machine execution and fault/network application for [`CellHostMachine`].

use std::convert::Infallible;

use norn_kernel::{CommitError, Consumed, LogicalTime};

use super::{
    ArmedFault, CellHostMachine, CellOp, CellReference, DeliverKind, Expect, FaultKind,
    FaultTarget, Faulted, Firing, InjectKind, LawCommit, ReissueAuth, Route, SimulatedCell,
    law_observed, snapshot,
};
use crate::coverage;
use crate::runner::MachineTest;

macro_rules! rehost {
    ($e:expr; $($v:ident $({ $($f:ident),* })?),* $(,)?) => {
        match $e {
            $(norn_kernel::CommitError::$v $({ $($f),* })? => norn_kernel::CommitError::$v $({ $($f),* })?,)*
            norn_kernel::CommitError::Host(e) => return Err(e),
        }
    };
}

fn hit(label: &str) {
    coverage::hit_prefixed("cell", label);
}

fn without_host<X>(error: CommitError<X>) -> Result<CommitError<Infallible>, X> {
    Ok(rehost!(error;
        ClassifiedLinkMutation, IdentityReuse, AtomicBoundary { key }, AtomicDeliveryBoundary { consumed },
        ImmutableObject { key }, LifecycleInitialization { key, refusal }, Law { key, reason },
        IdentityCollision { owner, key, conflicts }, OwnedRowsProtected { key }, DuplicateKey { key },
        NotPending { consumed }, ReceiptNotAccepted { consumed }, Conflict { key, expected, current },
        DuplicateLink { key }, IdentifierTooLong { field, actual_bytes, max_bytes },
        LinkConflict { key, expected, current }, LinkReadConflict { source_key, link },
        UnsupportedLinkRead { source_key, link }, DuplicateLinkRead { source_key, link },
        LinkReadTooLarge { source_key, link, actual, max }, InvalidLinkRead { source_key, link },
        PredicateReadConflict { object_type }, UnsupportedPredicateRead { object_type },
        InvalidPredicateRead { object_type, reason }, DanglingLink { key, missing },
        LinkTarget { key }, LinkCardinality { key, endpoint }, LinkRequired { parent, link },
        TypeMismatch { key, concrete }, EffectiveValues { key, reason },
        TraversalLimitExceeded { key, reason }, AccountingPosting { key, reason },
        InvariantViolation { key, owner, version, id, message, outcome },
        InvariantBudgetExceeded { key, limit }, InvariantModel { key, interface },
        ObservationAuthorization, EventLimitExceeded { limit, actual }, Overflow,
    ))
}

const fn consumed_label(c: Option<&Consumed>) -> &'static str {
    match c {
        None => "commit.accepted",
        Some(Consumed::Timer { .. }) => "commit.accepted.consumed_timer",
        Some(Consumed::Result { .. }) => "commit.accepted.consumed_result",
        Some(Consumed::Observation { .. }) => "commit.accepted.consumed_observation",
    }
}

fn fault_fired<H: SimulatedCell>(host: &mut H, fault: ArmedFault) -> bool {
    let fired = host.sim_disarm_fault();
    let plan = fault.plan;
    match fault.firing {
        Firing::Fires => assert!(
            fired,
            "law violated: a fault armed for a write transaction the operation runs did not fire\nfault: {plan:?}"
        ),
        Firing::Never => assert!(
            !fired,
            "law violated: a fault fired in a write transaction the operation must not run (a commit is one transaction, a fresh perform two)\nfault: {plan:?}"
        ),
        Firing::Either => {}
    }
    let label = if fired {
        match plan.kind {
            FaultKind::Crash => "fault.crash",
            FaultKind::IoError => "fault.io_error",
            FaultKind::CommitFails => "fault.commit_failed",
        }
    } else {
        "fault.unfired"
    };
    hit(label);
    fired
}

fn apply_commit<H: SimulatedCell>(
    host: &mut H,
    commit: &LawCommit,
    expected: &Expect,
    fault: Option<ArmedFault>,
) {
    let before = snapshot(host);
    if let Some(f) = fault {
        host.sim_arm_fault(f.plan);
    }
    let actual = match host.commit(commit.clone()) {
        Ok(receipt) => Ok(Ok(receipt)),
        Err(error) => without_host(error).map(Err).map_err(|e| e.to_string()),
    };
    if fault.is_some_and(|f| fault_fired(host, f)) {
        hit("fault.commit");
        assert!(
            actual.is_err(),
            "law violated: a faulted commit did not fail with a host error\ncommit: {commit:?}\noutcome: {actual:?}"
        );
        return;
    }
    assert_eq!(
        actual.clone().map(Expect::Commit),
        Ok(expected.clone()),
        "law violated: commit outcome differs from check-then-apply\ncommit: {commit:?}"
    );
    match actual {
        Ok(Ok(receipt)) => {
            hit(consumed_label(commit.consumes.as_ref()));
            if !receipt.linked.is_empty() {
                hit("commit.accepted.linked");
            }
            assert_eq!(
                host.publish(&receipt).map_err(|e| e.to_string()),
                Ok(()),
                "publish of an accepted commit failed"
            );
        }
        Ok(Err(refusal)) => {
            hit(refusal.code());
            assert_eq!(
                snapshot(host),
                before,
                "law violated: a refused commit changed the cell\ncommit: {commit:?}"
            );
        }
        Err(_) => {}
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct TransitionExpectations {
    pub(super) expected: Option<Expect>,
    pub(super) prepared: Option<Expect>,
    pub(super) fault: Option<ArmedFault>,
    pub(super) chain: Vec<Expect>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ReissueAuthorizations {
    pub(super) prepare: Option<ReissueAuth>,
    pub(super) commit: Option<ReissueAuth>,
    pub(super) reissue: Option<ReissueAuth>,
}

impl<H: SimulatedCell> MachineTest for CellHostMachine<H> {
    type SystemUnderTest = H;
    type Reference = Self;
    fn init_test(_: &CellReference) -> H {
        H::sim_new()
    }
    fn apply(mut host: H, reference: &CellReference, op: CellOp) -> H {
        let (st, auth) = (&reference.transition, &reference.authorizations);
        let exp = st.expected.clone().unwrap_or(Expect::Nothing);
        let mut it = st.chain.iter().cloned();
        let mut next = || it.next().unwrap_or(Expect::Nothing);
        match op {
            CellOp::Commit(c) => {
                authorize_reissue(&mut host, auth.commit.as_ref());
                apply_commit(&mut host, &c, &exp, None);
            }
            CellOp::Perform => apply_perform(&mut host, exp, None),
            CellOp::Observe => {
                let obs = host.observe().map_err(|e| e.to_string());
                if matches!(obs, Ok(Some(_))) {
                    hit("observe.delivered");
                }
                assert_eq!(
                    obs.map(Expect::Observe),
                    Ok(exp),
                    "law violated: observe delivered the wrong observation"
                );
            }
            CellOp::Clock => {
                let due = host.clock().map_err(|e| e.to_string());
                if matches!(due, Ok(Some(_))) {
                    hit("clock.due");
                }
                assert_eq!(
                    due.map(Expect::Clock),
                    Ok(exp),
                    "law violated: clock delivered the wrong timer"
                );
            }
            CellOp::Advance(_) => {
                host.sim_advance_to(LogicalTime::from_millis(reference.model.now));
            }
            CellOp::Inject { id, payload } => apply_inject(&mut host, id, payload, &exp),
            CellOp::Reinject(r) => {
                apply_inject(&mut host, r.id, r.payload, &next());
                apply_inject(&mut host, r.id, r.payload, &next());
                apply_commit(&mut host, &r.consume, &next(), None);
                apply_inject(&mut host, r.id, r.payload, &next());
            }
            CellOp::Exchange(ex) => {
                apply_dispatch_chain(
                    &mut host,
                    ex.prepare.as_ref(),
                    Some(&ex.reissue),
                    auth,
                    &mut next,
                );
                for step in ex.tail() {
                    let step_op = step.map_or(CellOp::Lose(0), |d| CellOp::Deliver(Box::new(d)));
                    apply_network(&mut host, &step_op, &next());
                }
            }
            CellOp::Dispatch(d) => apply_dispatch_chain(
                &mut host,
                d.prepare.as_ref(),
                d.reissue.as_ref(),
                auth,
                &mut next,
            ),
            CellOp::Deliver(_) | CellOp::Lose(_) => apply_network(&mut host, &op, &exp),
            CellOp::Faulted(f) => {
                let Faulted {
                    prepare, target, ..
                } = *f;
                if let Some(c) = prepare {
                    authorize_reissue(&mut host, auth.prepare.as_ref());
                    let prep = st.prepared.clone().unwrap_or(Expect::Nothing);
                    apply_commit(&mut host, &c, &prep, None);
                }
                match target {
                    FaultTarget::Commit(c) => apply_commit(&mut host, &c, &exp, st.fault),
                    FaultTarget::Perform => apply_perform(&mut host, exp, st.fault),
                }
            }
        }
        Self::refines(host, reference)
    }
}

fn apply_inject<H: SimulatedCell>(host: &mut H, id: u8, payload: u8, expected: &Expect) {
    host.sim_inject(law_observed(id, payload));
    if let Expect::Inject(InjectKind::Late) = *expected {
        hit("observe.late_ignored");
    } else if let Expect::Inject(InjectKind::Duplicate) = *expected {
        hit("observe.duplicate_ignored");
    }
}

fn authorize_reissue<H: SimulatedCell>(host: &mut H, target: Option<&ReissueAuth>) {
    if let Some(a) = target {
        let res = host.sim_authorize_reissue(&a.command, a.from, a.next);
        assert_eq!(
            res,
            Ok(()),
            "law violated: durable reissue authorization failed for {:?} {:?} -> {:?}",
            a.command,
            a.from,
            a.next
        );
    }
}

fn apply_dispatch_chain<H: SimulatedCell>(
    host: &mut H,
    prepare: Option<&LawCommit>,
    reissue: Option<&LawCommit>,
    auth: &ReissueAuthorizations,
    next: &mut impl FnMut() -> Expect,
) {
    if let Some(c) = prepare {
        authorize_reissue(host, auth.prepare.as_ref());
        apply_commit(host, c, &next(), None);
    }
    dispatch_once(host, next());
    if let Some(c) = reissue {
        authorize_reissue(host, auth.reissue.as_ref());
        apply_commit(host, c, &next(), None);
        dispatch_once(host, next());
    }
}

fn dispatch_once<H: SimulatedCell>(host: &mut H, expected: Expect) {
    let dispatched = host.sim_dispatch();
    hit(if matches!(dispatched, Ok(Some(_))) {
        "network.dispatched"
    } else {
        "network.dispatch_idle"
    });
    assert_eq!(
        dispatched.map(Expect::Dispatch),
        Ok(expected),
        "law violated: dispatch claims a command other than the fresh head"
    );
}

fn apply_network<H: SimulatedCell>(host: &mut H, op: &CellOp, expected: &Expect) {
    if let CellOp::Lose(_) = op {
        hit("network.dropped");
        return;
    }
    let CellOp::Deliver(d) = op else { return };
    let recorded = host.sim_deliver(&d.command, &d.input);
    if let Expect::Deliver { kind, delayed } = *expected {
        hit(match (&recorded, kind) {
            (Ok(true), _) => "network.delivered",
            (_, DeliverKind::Stale) => "result.stale_refused",
            (_, DeliverKind::Recorded | DeliverKind::Duplicate) => "network.duplicate_ignored",
        });
        if delayed {
            hit("network.delayed");
        }
    }
    match d.route {
        Route::InOrder => {}
        Route::OutOfOrder => hit("network.out_of_order"),
        Route::Duplicate => hit("network.duplicate"),
    }
    let exp = Ok(matches!(
        expected,
        Expect::Deliver {
            kind: DeliverKind::Recorded,
            ..
        }
    ));
    assert_eq!(
        recorded, exp,
        "law violated: a result is recorded only as the current head's first result at its generation\ndelivery: {d:?}"
    );
}

fn apply_perform<H: SimulatedCell>(host: &mut H, expected: Expect, fault: Option<ArmedFault>) {
    let executions = host.sim_executions();
    if let Some(f) = fault {
        host.sim_arm_fault(f.plan);
    }
    let delivered = host.perform().map_err(|e| e.to_string());
    let fired = fault.is_some_and(|f| fault_fired(host, f));
    let executed = host.sim_executions() != executions;
    if expected == Expect::Failed {
        hit(match fault {
            Some(f) if fired && f.plan.transaction == 0 => "fault.perform.claim",
            Some(_) if fired => "fault.perform.result",
            Some(_) | None => "perform.outcome_unknown",
        });
        assert!(
            delivered.is_err() && !executed,
            "law violated: a perform whose claim or result is lost delivered or executed\noutcome: {delivered:?}, executed: {executed}"
        );
        return;
    }
    hit(match (&delivered, executed) {
        (Ok(None), _) => "perform.empty",
        (_, true) => "perform.executed",
        (_, false) => "perform.redelivered",
    });
    let actual = delivered.map(|delivered| Expect::Perform {
        delivered,
        executed,
    });
    assert_eq!(
        actual,
        Ok(expected),
        "law violated: perform is not exactly-once per generation"
    );
}
