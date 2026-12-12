//! Public synthetic ledger after-images, in commit order. Reused local ids are intentional.
use norn_ir::{
    ArtifactEnvelope, JsonValue, PropertyAdditivity, PropertyType, canonical::domain_hash_hex,
};
use norn_projections::intelligence::{
    ObjectRef,
    scoped::{Fact, Scope},
};

use super::{Result, model::entity};

pub(super) struct Domain {
    pub definitions: Vec<ArtifactEnvelope>,
    pub scope: Scope,
    pub facts: Vec<Fact>,
}

pub(super) fn object(kind: &str, key: &str) -> ObjectRef {
    ObjectRef {
        object_type: kind.into(),
        object_id: key.into(),
    }
}

impl Domain {
    fn new(definitions: Vec<ArtifactEnvelope>) -> Self {
        Self {
            definitions,
            facts: vec![],
            scope: Scope {
                world: "main".into(),
                tenant: "sample".into(),
                sequence: 0,
                clearance: std::collections::BTreeSet::new(),
            },
        }
    }

    fn commit(
        &mut self,
        ms: i64,
        action: &str,
        object: ObjectRef,
        fields: &[(&str, &str)],
        link: Option<(&str, ObjectRef)>,
    ) -> Result<()> {
        let values = fields
            .iter()
            .map(|&(id, value)| (id.into(), JsonValue::String(value.into())))
            .collect();
        self.write(ms, action, object, values, link)
    }

    fn write(
        &mut self,
        ms: i64,
        action: &str,
        object: ObjectRef,
        values: std::collections::BTreeMap<String, JsonValue>,
        link: Option<(&str, ObjectRef)>,
    ) -> Result<()> {
        let sequence = self
            .scope
            .sequence
            .checked_add(1)
            .ok_or("sequence overflow")?;
        let links = link
            .into_iter()
            .map(|(role, target)| (role.into(), vec![target]))
            .collect();
        let receipt_sha256 = domain_hash_hex(
            b"norn.benchmark.fact.v1\0",
            &(
                &self.scope.world,
                &self.scope.tenant,
                sequence,
                ms,
                action,
                &object,
                &values,
                &links,
            ),
        )?;
        self.facts.push(Fact {
            world: self.scope.world.clone(),
            tenant: self.scope.tenant.clone(),
            sequence,
            recorded_ms: ms,
            observed_ms: ms,
            actor: "operator".into(),
            action: action.into(),
            receipt_sha256,
            object,
            values,
            links,
            markings: std::collections::BTreeSet::new(),
        });
        self.scope.sequence = sequence;
        Ok(())
    }
}

const TEXT: PropertyType = PropertyType::Text { format: None };
const INTEGER: PropertyType = PropertyType::Integer {
    additivity: PropertyAdditivity::Additive {},
};

pub(super) fn staffing() -> Result<Domain> {
    staffing_with_headcount(INTEGER)
}

pub(super) fn staffing_with_headcount(headcount: PropertyType) -> Result<Domain> {
    let mut d = Domain::new(vec![
        entity("staffing.Worker", &[("trade", TEXT)], None, None)?,
        entity(
            "staffing.Shift",
            &[("headcount", headcount)],
            Some(("worker", "staffing.Worker")),
            Some((["open", "assigned", "complete"], ["assign", "finish"])),
        )?,
    ]);
    d.commit(
        1,
        "hire",
        object("staffing.Worker", "1"),
        &[("trade", "nursing")],
        None,
    )?;
    for (ms, key, action, phase) in [
        (10, "1", "post", "open"),
        (15, "2", "post", "open"),
        (20, "2", "assign", "assigned"),
        (40, "1", "assign", "assigned"),
        (80, "1", "finish", "complete"),
        (120, "2", "finish", "complete"),
    ] {
        d.commit(
            ms,
            action,
            object("staffing.Shift", key),
            &[("phase", phase), ("headcount", "4")],
            Some(("worker", object("staffing.Worker", "1"))),
        )?;
    }
    coverage(&mut d)?;
    Ok(d)
}

pub(super) fn procurement() -> Result<Domain> {
    let mut d = Domain::new(vec![
        entity("supply.Supplier", &[("region", TEXT)], None, None)?,
        entity(
            "supply.PurchaseOrder",
            &[("currency", TEXT)],
            Some(("supplier", "supply.Supplier")),
            None,
        )?,
        entity(
            "supply.OrderLine",
            &[("units", INTEGER)],
            Some(("order", "supply.PurchaseOrder")),
            Some((["requested", "shipped", "received"], ["ship", "receive"])),
        )?,
    ]);
    d.commit(
        1,
        "register",
        object("supply.Supplier", "1"),
        &[("region", "north")],
        None,
    )?;
    d.commit(
        5,
        "order",
        object("supply.PurchaseOrder", "1"),
        &[("currency", "EUR")],
        Some(("supplier", object("supply.Supplier", "1"))),
    )?;
    for (ms, action, phase) in [
        (12, "request", "requested"),
        (50, "ship", "shipped"),
        (58, "receive", "received"),
    ] {
        d.commit(
            ms,
            action,
            object("supply.OrderLine", "1"),
            &[("phase", phase), ("units", "5")],
            Some(("order", object("supply.PurchaseOrder", "1"))),
        )?;
    }
    replenishment(&mut d)?;
    Ok(d)
}

pub(super) fn collections() -> Result<Domain> {
    let mut d = Domain::new(vec![
        entity(
            "billing.Invoice",
            &[("account", TEXT), ("currency", TEXT), ("cents", INTEGER)],
            None,
            None,
        )?,
        entity(
            "billing.CollectionCase",
            &[],
            Some(("invoice", "billing.Invoice")),
            Some((["due", "contacted", "paid"], ["remind", "settle"])),
        )?,
    ]);
    for (ms, key, account, cents) in [
        (1, "1", "A", "600"),
        (2, "2", "B", "600"),
        (3, "3", "A", "450"),
        (4, "4", "B", "400"),
    ] {
        d.commit(
            ms,
            "issue",
            object("billing.Invoice", key),
            &[("account", account), ("currency", "GBP"), ("cents", cents)],
            None,
        )?;
    }
    for (ms, action, phase) in [
        (10, "open", "due"),
        (30, "remind", "contacted"),
        (90, "settle", "paid"),
    ] {
        d.commit(
            ms,
            action,
            object("billing.CollectionCase", "1"),
            &[("phase", phase)],
            Some(("invoice", object("billing.Invoice", "1"))),
        )?;
    }
    Ok(d)
}

fn coverage(d: &mut Domain) -> Result<()> {
    for artifact in [
        include_str!("../../../../registry/packs/goals/artifacts/goals.Driver.entity.json"),
        include_str!("../../../../registry/packs/goals/artifacts/goals.Goal.entity.json"),
        include_str!("../../../../registry/packs/goals/artifacts/goals.Objective.entity.json"),
        include_str!("../../../../registry/packs/goals/artifacts/goals.Constraint.entity.json"),
    ] {
        d.definitions.push(serde_json::from_str(artifact)?);
    }
    let goal = object("goals.Goal", "coverage");
    d.commit(
        121,
        "set_goal",
        goal.clone(),
        &[
            ("id", "coverage"),
            ("name", "Ward coverage"),
            ("status", "active"),
            ("scope_owner", "ward"),
            ("priority_tier", "operational_target"),
        ],
        None,
    )?;
    d.commit(
        122,
        "budget",
        object("goals.Objective", "min_staff"),
        &[
            ("id", "min_staff"),
            ("name", "Minimize headcount"),
            ("scope_owner", "ward"),
            ("direction", "minimize"),
            ("priority_tier", "operational_target"),
            ("metric_expr", "staffing.Shift.headcount"),
            ("unit_code", "1"),
        ],
        Some(("goal", goal.clone())),
    )?;
    d.write(
        123,
        "limit",
        object("goals.Constraint", "roster"),
        [
            ("id".into(), JsonValue::String("roster".into())),
            ("name".into(), JsonValue::String("Roster limits".into())),
            (
                "rationale".into(),
                JsonValue::String("Minimum staffing and ward capacity".into()),
            ),
            (
                "priority_tier".into(),
                JsonValue::String("operational_target".into()),
            ),
            (
                "predicate_expr".into(),
                JsonValue::String(
                    "staffing.Shift.headcount >= 3 and staffing.Shift.headcount <= 6".into(),
                ),
            ),
            ("non_compensatory".into(), JsonValue::Bool(true)),
            ("unit_code".into(), JsonValue::String("1".into())),
        ]
        .into(),
        Some(("goal", goal)),
    )?;
    Ok(())
}

fn replenishment(d: &mut Domain) -> Result<()> {
    d.definitions.extend([
        entity(
            "supply.Contract",
            &[
                ("cents", INTEGER),
                ("capacity", INTEGER),
                ("currency", TEXT),
                ("unit", TEXT),
            ],
            None,
            None,
        )?,
        entity(
            "supply.Offer",
            &[("cents", INTEGER), ("capacity", INTEGER), ("unit", TEXT)],
            None,
            None,
        )?,
        entity(
            "supply.Withdrawal",
            &[("units", INTEGER), ("unit", TEXT)],
            None,
            None,
        )?,
    ]);
    for (ms, action, key, cost, capacity) in [
        (60, "quote", "local", "3", "2"),
        (60, "quote", "remote", "8", "7"),
        (61, "renew", "local", "4", "3"),
        (61, "renew", "remote", "8", "7"),
    ] {
        d.commit(
            ms,
            action,
            object("supply.Contract", key),
            &[
                ("cents", cost),
                ("capacity", capacity),
                ("currency", "EUR"),
                ("unit", "box"),
            ],
            None,
        )?;
    }
    for (key, cents, capacity) in [("local", "5", "3"), ("remote", "9", "8")] {
        d.commit(
            62,
            "offer",
            object("supply.Offer", key),
            &[("cents", cents), ("capacity", capacity), ("unit", "box")],
            None,
        )?;
    }
    for ms in 63..=74 {
        d.commit(
            ms,
            "withdraw",
            object("supply.Withdrawal", &ms.to_string()),
            &[("units", "5"), ("unit", "box")],
            None,
        )?;
    }
    Ok(())
}
