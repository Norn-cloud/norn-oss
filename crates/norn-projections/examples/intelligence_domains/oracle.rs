//! Fixed answers from hand enumeration. Nothing here constructs projection inputs.
use super::{
    Result,
    domains::{self, object},
};
use norn_projections::intelligence::{
    anomaly::StructuringFinding,
    blast_radius::BlastRadius,
    ocel_trace::Deviation,
    scoped::{Discovery, Projection},
};

type Edge = (&'static str, &'static str, &'static str, usize, u64, u64);
pub(super) struct Answers {
    pub name: &'static str,
    pub origin: &'static str,
    changes: usize,
    edges: &'static [Edge],
    descendants: &'static [(&'static str, &'static str, usize)],
}

/// Each shift has two waits. The worker sees both interleaved histories.
pub(super) const STAFFING: Answers = Answers {
    name: "staffing",
    origin: "staffing.Worker",
    changes: 6,
    edges: &[
        ("goals.Goal", "budget", "limit", 1, 1, 1),
        ("goals.Goal", "set_goal", "budget", 1, 1, 1),
        ("staffing.Shift", "assign", "finish", 2, 40, 100),
        ("staffing.Shift", "post", "assign", 2, 5, 30),
        ("staffing.Worker", "assign", "assign", 1, 20, 20),
        ("staffing.Worker", "assign", "finish", 1, 40, 40),
        ("staffing.Worker", "finish", "finish", 1, 40, 40),
        ("staffing.Worker", "hire", "post", 1, 9, 9),
        ("staffing.Worker", "post", "assign", 1, 5, 5),
        ("staffing.Worker", "post", "post", 1, 5, 5),
    ],
    descendants: &[("staffing.Shift", "1", 1), ("staffing.Shift", "2", 1)],
};

pub(super) const PROCUREMENT: Answers = Answers {
    name: "procurement",
    origin: "supply.Supplier",
    changes: 3,
    edges: &[
        ("supply.Contract", "quote", "renew", 2, 1, 1),
        ("supply.OrderLine", "request", "ship", 1, 38, 38),
        ("supply.OrderLine", "ship", "receive", 1, 8, 8),
        ("supply.PurchaseOrder", "order", "request", 1, 7, 7),
        ("supply.PurchaseOrder", "request", "ship", 1, 38, 38),
        ("supply.PurchaseOrder", "ship", "receive", 1, 8, 8),
        ("supply.Supplier", "register", "order", 1, 4, 4),
    ],
    descendants: &[
        ("supply.OrderLine", "1", 2),
        ("supply.PurchaseOrder", "1", 1),
    ],
};

pub(super) const COLLECTIONS: Answers = Answers {
    name: "collections",
    origin: "billing.Invoice",
    changes: 3,
    edges: &[
        ("billing.CollectionCase", "open", "remind", 1, 20, 20),
        ("billing.CollectionCase", "remind", "settle", 1, 60, 60),
        ("billing.Invoice", "issue", "open", 1, 9, 9),
        ("billing.Invoice", "open", "remind", 1, 20, 20),
        ("billing.Invoice", "remind", "settle", 1, 60, 60),
    ],
    descendants: &[("billing.CollectionCase", "1", 1)],
};

impl Answers {
    pub(super) fn check(&self, process: &Discovery, graph: &BlastRadius) {
        assert_eq!(process.conformance.checked_transitions, self.changes);
        assert_eq!(process.conformance.violations, []);
        let edges = process.directly_follows.edges.iter().map(|edge| {
            (
                edge.object_type.as_str(),
                edge.from_activity.as_str(),
                edge.to_activity.as_str(),
                edge.count,
                edge.p50_ms,
                edge.p95_ms,
            )
        });
        assert_eq!(edges.collect::<Vec<_>>(), self.edges, "{}", self.name);
        let reached = graph.downstream.iter().map(|step| {
            (
                step.object.object_type.as_str(),
                step.object.object_id.as_str(),
                step.hops,
            )
        });
        assert_eq!(
            reached.collect::<Vec<_>>(),
            self.descendants,
            "{}",
            self.name
        );
        assert!(graph.upstream.is_empty() && graph.cycle_components.is_empty());
    }
}

/// B totals exactly 1000 and must not trigger the strictly greater rule.
pub(super) fn check_split(findings: &[StructuringFinding]) {
    assert_eq!(
        findings,
        &[StructuringFinding {
            subject: "A".into(),
            first_event_id: "1".into(),
            last_event_id: "3".into(),
            event_count: 2,
            amount_minor: 1050,
        }]
    );
}

/// Check scope, link timing, duty conflicts and the missing shipment at commit 4.
pub(super) fn controls() -> Result<()> {
    check_declared_measure()?;
    let mut d = domains::procurement()?;
    let mut future = d.facts.clone();
    let [supplier, order, ..] = future.as_mut_slice() else {
        return Err("missing procurement link".into());
    };
    std::mem::swap(&mut supplier.sequence, &mut order.sequence);
    std::mem::swap(&mut supplier.recorded_ms, &mut order.recorded_ms);
    std::mem::swap(&mut supplier.observed_ms, &mut order.observed_ms);
    assert!(Projection::new(&d.definitions, &d.scope, &future).is_err());
    let projection = Projection::new(&d.definitions, &d.scope, &d.facts)?;
    let one = projection.blast_radius(&object("supply.Supplier", "1"), 1)?;
    assert!(
        matches!(one.evidence.downstream.as_slice(), [only] if only.object == object("supply.PurchaseOrder","1"))
    );
    let policy = norn_projections::intelligence::compliance::Policy {
        id: "receiving".into(),
        segregation_of_duties: [("ship".into(), "receive".into())].into(),
        privileged_actions: std::collections::BTreeMap::new(),
    };
    let audit = projection.compliance(&policy, "approval", 74)?;
    assert_eq!(audit.evidence.checked_events, d.facts.len());
    assert!(matches!(audit.evidence.findings.as_slice(),
        [norn_projections::intelligence::compliance::Finding::SegregationOfDuties {object:line, actor, first_event, second_event}]
        if line == &object("supply.OrderLine","1") && actor == "operator"
        && d.facts.get(3).is_some_and(|f| f.receipt_sha256 == *first_event)
        && d.facts.get(4).is_some_and(|f| f.receipt_sha256 == *second_event)));
    let mut inactive = d.definitions.clone();
    inactive.first_mut().ok_or("missing supplier")?.lifecycle = norn_ir::ArtifactLifecycle::Draft;
    assert!(Projection::new(&inactive, &d.scope, &d.facts).is_err());
    let last = d.facts.last_mut().ok_or("missing receipt")?;
    last.tenant = "foreign".into();
    assert!(Projection::new(&d.definitions, &d.scope, &d.facts).is_err());
    d.facts
        .last_mut()
        .ok_or("missing receipt")?
        .tenant
        .clone_from(&d.scope.tenant);
    d.facts.retain(|f| f.sequence != 4);
    let invalid = Projection::new(&d.definitions, &d.scope, &d.facts)?.discover()?;
    assert!(
        matches!(invalid.evidence.conformance.violations.as_slice(), [v]
        if v.object == object("supply.OrderLine","1") && v.witness_call_ids == ["5"]
        && matches!(&v.deviation, Deviation::UndeclaredTransition{from,to} if from == "requested" && to == "received"))
    );
    Ok(())
}

/// The same objective and predicate must fail without an integer declaration,
/// even when no standalone law is present.
fn check_declared_measure() -> Result<()> {
    let d = domains::staffing_with_headcount(norn_ir::PropertyType::Text { format: None })?;
    let projection = Projection::new(&d.definitions, &d.scope, &d.facts)?;
    assert!(projection.optimize().is_err());
    Ok(())
}
