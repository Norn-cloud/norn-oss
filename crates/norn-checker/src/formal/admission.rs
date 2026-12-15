//! Declaration-level verification. Only co-enabled transitions compete.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::rule::{RuleConditionV1, RuleDecisionV1, RuleHitPolicyV1};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, EntityRoot, Invariant, JdmNode, Lifecycle, PropertyType,
    RuleRoot,
};

use super::{
    LivenessGraph, LivenessVerdict, SizeChangeGraph, TerminationVerdict, check_fair_liveness,
    check_size_change_termination, finding, has_in, octagon::scaled,
};
use crate::structural::{
    CanonicalNormalizer, NormalizedExpr, RelationProver, SemanticRelation, StructuralEvidenceLevel,
};
use crate::{Diagnostic, DiagnosticSeverity};

const DEAD: &str = "verification.guard.unsatisfiable";
const OVERLAP: &str = "verification.guard.ambiguous";
const ADVISORY: &str = "verification.analysis.advisory";
const REFUSED: &str = "verification.analysis.refused";

fn shares_state(left: &[String], right: &[String]) -> bool {
    left.iter().any(|s| right.contains(s))
}

fn fair_liveness_graph(machine: &Lifecycle) -> LivenessGraph {
    let mut graph = LivenessGraph::from_lifecycle(machine);
    graph.edges.retain(|edge| edge.is_fair);
    graph
}

fn disjoint_equalities(left: &[RuleConditionV1], right: &[RuleConditionV1]) -> bool {
    left.iter().any(|c| {
        let RuleConditionV1::Eq { field, value } = c else {
            return false;
        };
        right.iter().any(
            |o| matches!(o, RuleConditionV1::Eq { field: r, value: l } if field == r && value != l),
        )
    })
}

fn condition(c: &RuleConditionV1) -> Option<String> {
    use RuleConditionV1 as C;
    let (field, op, value) = match c {
        C::Eq { field, value } => (field, "==", value),
        C::Neq { field, value } => (field, "!=", value),
        C::Lt { field, value } => (field, "<", value),
        C::Lte { field, value } => (field, "<=", value),
        C::Gt { field, value } => (field, ">", value),
        C::Gte { field, value } => (field, ">=", value),
        C::Exists { .. } | C::In { .. } | C::Between { .. } => return None,
    };
    let norn_ir::JsonValue::Number(n) = value else {
        return None;
    };
    field
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        .then(|| format!("input.{field} {op} {n}"))
}

fn typed_always_false(program: &CoreProgram) -> bool {
    use crate::lifecycle_guard::Predicate as P;
    fn false_fact(p: &P) -> bool {
        if let P::Bool(false) = p {
            true
        } else if let P::And(a, b) = p {
            false_fact(a) || false_fact(b)
        } else if let P::Or(a, b) = p {
            false_fact(a) && false_fact(b)
        } else if let P::Not(inner) = p {
            matches!(inner.as_ref(), P::Bool(true))
        } else {
            false
        }
    }
    crate::lifecycle_guard::predicate(program).is_some_and(|p| false_fact(&p))
}

struct Checks<'a> {
    id: &'a str,
    integers: BTreeSet<String>,
    decimals: BTreeSet<String>,
    booleans: BTreeSet<String>,
    overlaps: BTreeMap<(String, String), bool>,
    out: Vec<Diagnostic>,
}

impl Checks<'_> {
    fn emit(&mut self, code: &str, at: &str, message: String) {
        if self.out.len() >= 256 {
            if self.out.len() == 256 {
                self.out.push(finding(
                    REFUSED,
                    DiagnosticSeverity::Error,
                    self.id,
                    at,
                    "verification finding budget exceeded".into(),
                ));
            }
            return;
        }
        let sev = if code == ADVISORY || code == OVERLAP {
            DiagnosticSeverity::Warning
        } else {
            DiagnosticSeverity::Error
        };
        self.out.push(finding(code, sev, self.id, at, message));
    }

    fn overlap(&mut self, left: &str, right: &str, at: &str) -> bool {
        if left.len().saturating_add(right.len()) > 4096 {
            return false;
        }
        let pair = (left.to_owned(), right.to_owned());
        if let Some(&res) = self.overlaps.get(&pair) {
            return res;
        }
        if self.overlaps.len() >= 512 {
            if self.overlaps.len() == 512 {
                self.emit(
                    REFUSED,
                    at,
                    "guard-pair analysis exceeds 512 distinct queries".into(),
                );
                self.overlaps.insert(pair, false);
            }
            return false;
        }
        let res = !left.contains('/')
            && !right.contains('/')
            && scaled::check_guards_overlap(left, right) == Ok(true);
        self.overlaps.insert(pair, res);
        res
    }

    fn is_bool_contradiction(&self, expr: &NormalizedExpr, falsum: &NormalizedExpr) -> bool {
        if !expr.var_map.keys().all(|v| has_in(&self.booleans, v)) {
            return false;
        }
        let proof = RelationProver::prove_aligned(expr, falsum);
        proof.relation == SemanticRelation::Equivalent
            && matches!(
                proof.evidence,
                StructuralEvidenceLevel::ExhaustiveFinite | StructuralEvidenceLevel::Structural
            )
    }

    fn dead(&mut self, guard: &str, at: &str) {
        if guard.is_empty() || guard.len() > 4096 {
            return;
        }
        let dec = (!guard.contains('/')).then(|| {
            super::law_lock::declared_guard_satisfiable(guard, &self.integers, &self.decimals)
        });
        let unsat = if let Some(Ok(sat)) = dec {
            !sat
        } else {
            self.is_bool_contradiction(
                &CanonicalNormalizer::normalize(guard),
                &CanonicalNormalizer::normalize("false"),
            )
        };
        if unsat {
            self.emit(DEAD, at, format!("no valuation satisfies {guard}"));
        }
    }

    fn typed_dead(&mut self, program: &CoreProgram, at: &str) {
        if typed_always_false(program) {
            self.emit(DEAD, at, "no valuation satisfies Core guard".to_owned());
            return;
        }
        let expr = CanonicalNormalizer::program(program);
        let falsum = CanonicalNormalizer::program(&crate::core_expr::core_bool_const(false));
        if self.is_bool_contradiction(&expr, &falsum) {
            self.emit(DEAD, at, format!("no valuation satisfies {}", expr.source));
        }
    }

    fn typed_required_guards(&mut self, programs: &[CoreProgram], at: &str) {
        let before = self.out.len();
        for p in programs {
            self.typed_dead(p, at);
        }
        if self.out.len() != before || programs.len() > 16 {
            return;
        }
        let preds: Vec<_> = programs.iter().map(CanonicalNormalizer::program).collect();
        for (i, p) in preds.iter().enumerate() {
            for q in preds.iter().take(i) {
                let bool_dom = p
                    .var_map
                    .keys()
                    .chain(q.var_map.keys())
                    .all(|v| has_in(&self.booleans, v));
                let int_dom = p
                    .var_map
                    .keys()
                    .chain(q.var_map.keys())
                    .all(|v| has_in(&self.integers, v));
                if !bool_dom && !int_dom {
                    continue;
                }
                let proof = RelationProver::prove_aligned(p, q);
                if proof.relation == SemanticRelation::Contradictory
                    && ((bool_dom && proof.evidence == StructuralEvidenceLevel::ExhaustiveFinite)
                        || (int_dom && proof.evidence == StructuralEvidenceLevel::CheckedProof))
                {
                    self.emit(
                        DEAD,
                        at,
                        format!(
                            "required guards are contradictory: {} and {}",
                            p.source, q.source
                        ),
                    );
                    return;
                }
            }
        }
    }

    fn typed_guard_overlap(&self, left: &[CoreProgram], right: &[CoreProgram]) -> Option<bool> {
        let fields: BTreeSet<String> = left
            .iter()
            .chain(right)
            .flat_map(CoreProgram::read_paths)
            .map(|p| p.property.as_str().to_owned())
            .collect();
        if fields.len() > 8 || fields.iter().any(|f| !has_in(&self.booleans, f)) {
            return None;
        }
        let fields: Vec<_> = fields.into_iter().collect();
        for mask in 0..(1_usize << fields.len()) {
            let row: serde_json::Map<_, _> = fields
                .iter()
                .enumerate()
                .map(|(i, f)| (f.clone(), serde_json::Value::Bool(mask & (1 << i) != 0)))
                .collect();
            let mut work = 100_000;
            let eval = |gs: &[CoreProgram], w: &mut u64| {
                for g in gs {
                    match crate::lifecycle_guard::evaluate_json_row(g, &row, w) {
                        Ok(true) => {}
                        Ok(false) => return Some(false),
                        Err(_) => return None,
                    }
                }
                Some(true)
            };
            if eval(left, &mut work)? && eval(right, &mut work)? {
                return Some(true);
            }
        }
        Some(false)
    }

    fn declarations(&mut self, at: &str, invariants: &[Invariant], machines: &[Lifecycle]) {
        for (idx, inv) in invariants.iter().enumerate() {
            if inv.classification.is_integrity() && typed_always_false(&inv.rule.program) {
                self.emit(
                    DEAD,
                    &format!("{at}/invariants/{idx}"),
                    "typed integrity invariant has no satisfying valuation".into(),
                );
            }
        }
        for (i, m) in machines.iter().enumerate() {
            let pat = format!("{at}/lifecycles/{i}");
            if m.transitions
                .iter()
                .map(|t| t.from.len().max(1))
                .sum::<usize>()
                > 512
            {
                self.emit(
                    REFUSED,
                    &pat,
                    "lifecycle verification exceeds 512 transition edges".into(),
                );
                continue;
            }
            let graph = fair_liveness_graph(m);
            if !graph.terminal.is_empty()
                && let LivenessVerdict::Livelock { lassos, .. } = check_fair_liveness(&graph)
                && let Some(lasso) = lassos.first()
            {
                self.emit(
                    ADVISORY,
                    &pat,
                    format!(
                        "a fair execution can remain in states {:?}",
                        lasso.scc_states
                    ),
                );
            }
            for (j, t) in m.transitions.iter().enumerate() {
                for (k, g) in t.guards.iter().enumerate() {
                    if typed_always_false(g) {
                        self.emit(
                            DEAD,
                            &format!("{pat}/transitions/{j}/guards/{k}"),
                            "typed guard has no satisfying valuation".into(),
                        );
                    }
                }
                if t.trigger.is_none() {
                    continue;
                }
                for u in m.transitions.iter().take(j) {
                    if t.trigger == u.trigger
                        && t.to != u.to
                        && shares_state(&t.from, &u.from)
                        && self.typed_guard_overlap(&t.guards, &u.guards) == Some(true)
                    {
                        let msg = format!(
                            "{} and {} have potentially overlapping guards for the same trigger",
                            t.id.as_str(),
                            u.id.as_str()
                        );
                        self.emit(OVERLAP, &format!("{pat}/transitions/{j}"), msg);
                    }
                }
            }
        }
    }

    fn action(&mut self, action: &norn_ir::ActionRoot) {
        if let Some(props) = action
            .input_schema
            .get("properties")
            .and_then(norn_ir::JsonValue::as_object)
        {
            let req: BTreeSet<_> = action
                .input_schema
                .get("required")
                .and_then(norn_ir::JsonValue::as_array)
                .into_iter()
                .flatten()
                .filter_map(norn_ir::JsonValue::as_string)
                .collect();
            for (name, schema) in props.iter().filter(|(n, _)| has_in(&req, n.as_str())) {
                let field = format!("input.{name}");
                match schema
                    .as_object()
                    .and_then(|o| o.get("type"))
                    .and_then(norn_ir::JsonValue::as_string)
                {
                    Some("integer") => {
                        self.integers.insert(field);
                    }
                    Some("number") => {
                        self.decimals.insert(field);
                    }
                    Some("boolean") => {
                        self.booleans.insert(field);
                    }
                    _ => {}
                }
            }
        }
        self.typed_required_guards(&action.preconditions, "/payload/preconditions");
    }

    fn rule(&mut self, rule: &RuleRoot) {
        if let Some(RuleDecisionV1::DecisionTable {
            hit_policy, rows, ..
        }) = &rule.decision
        {
            if *hit_policy == RuleHitPolicyV1::Unique && rows.len() > 256 {
                self.emit(
                    REFUSED,
                    "/payload/decision/rows",
                    "unique-table comparison exceeds 256 rows".into(),
                );
                return;
            }
            let mut earlier: Vec<(&String, String, &[RuleConditionV1])> = Vec::new();
            let mut prev: Option<(&str, String)> = None;
            for (i, row) in rows.iter().enumerate() {
                let at = format!("/payload/decision/rows/{i}/when");
                let Some(atoms) = row.when.iter().map(condition).collect::<Option<Vec<_>>>() else {
                    continue;
                };
                let guard = if atoms.is_empty() {
                    "true".into()
                } else {
                    atoms
                        .iter()
                        .map(|s| format!("({s})"))
                        .collect::<Vec<_>>()
                        .join(" and ")
                };
                self.dead(&guard, &at);
                if *hit_policy == RuleHitPolicyV1::Unique {
                    for &(id, ref other, conds) in &earlier {
                        if !disjoint_equalities(&row.when, conds)
                            && self.overlap(&guard, other, &at)
                        {
                            self.emit(
                                OVERLAP,
                                &at,
                                format!("unique table rows {id} and {} overlap", row.row_id),
                            );
                            break;
                        }
                    }
                    earlier.push((&row.row_id, guard, row.when.as_slice()));
                } else {
                    if let Some((id, prior)) = &prev
                        && scaled::check_guard_entailment(&guard, prior) == Ok(true)
                    {
                        self.emit(
                            ADVISORY,
                            &at,
                            format!("first-hit row {} is shadowed by row {id}", row.row_id),
                        );
                    }
                    prev = Some((&row.row_id, guard));
                }
            }
        }
        if let Some(graph) = &rule.graph {
            self.rule_graph(graph);
        }
    }

    fn rule_graph(&mut self, graph: &norn_ir::JdmGraph) {
        for (i, node) in graph.nodes.iter().enumerate() {
            if let JdmNode::SwitchNode { content, .. } = node {
                for (j, br) in content.statements.iter().enumerate() {
                    if br.is_default != Some(true) {
                        self.typed_dead(
                            &br.condition,
                            &format!("/payload/graph/nodes/{i}/content/statements/{j}/condition"),
                        );
                    }
                }
            }
        }
        if graph.edges.len() > 256 {
            self.emit(
                REFUSED,
                "/payload/graph/edges",
                "flow termination analysis exceeds 256 edges".into(),
            );
            return;
        }
        let edges: Vec<_> = graph
            .edges
            .iter()
            .map(|e| SizeChangeGraph::new(&e.source_id, &e.target_id, &e.id, &[]))
            .collect();
        match check_size_change_termination(&edges) {
            TerminationVerdict::Terminating { .. } => {}
            TerminationVerdict::BudgetExceeded { limit } => {
                self.emit(
                    REFUSED,
                    "/payload/graph/edges",
                    format!("flow termination closure exceeds {limit} graphs"),
                );
            }
            TerminationVerdict::NonTerminating { witness_cycle, .. } => {
                self.emit(
                    ADVISORY,
                    "/payload/graph/edges",
                    format!("flow cycle has no decreasing measure: {witness_cycle:?}"),
                );
            }
        }
    }
}

pub(crate) fn check(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let mut c = Checks {
        id: &artifact.artifact_id,
        integers: BTreeSet::new(),
        decimals: BTreeSet::new(),
        booleans: BTreeSet::new(),
        overlaps: BTreeMap::new(),
        out: Vec::new(),
    };
    if let ArtifactPayload::Entity(p) = &artifact.payload
        && p.is_entity_ir_v2()
    {
        match p.to_json_value().decode::<EntityRoot>() {
            Ok(EntityRoot::V2(r)) => {
                let obj = &r.object_type;
                for prop in obj.properties.iter().filter(|p| !p.constraints.nullable) {
                    let name = format!("self.{}", prop.id.as_str());
                    if matches!(prop.property_type, PropertyType::Integer { .. }) {
                        c.integers.insert(name);
                    } else if matches!(prop.property_type, PropertyType::Decimal { .. }) {
                        c.decimals.insert(name);
                    } else if matches!(prop.property_type, PropertyType::Boolean { .. }) {
                        c.booleans.insert(name);
                    }
                }
                c.declarations("/payload/objectType", &obj.invariants, &obj.lifecycles);
                for (i, m) in obj.lifecycles.iter().enumerate() {
                    if let Some(blocked) = super::lifecycle_ranges::unreachable(m, &obj.properties)
                    {
                        for idx in blocked {
                            c.emit(
                                DEAD,
                                &format!(
                                    "/payload/objectType/lifecycles/{i}/transitions/{idx}/guards"
                                ),
                                "no reachable source state satisfies the immutable integer guards"
                                    .into(),
                            );
                        }
                    }
                }
            }
            Ok(EntityRoot::V2Interface(r)) => c.declarations(
                "/payload/interface",
                &r.interface.invariants,
                &r.interface.lifecycles,
            ),
            _ => {}
        }
    } else if let ArtifactPayload::Action(_) = &artifact.payload {
        if let Some(action) = crate::core_preservation::decode_action(artifact) {
            c.action(&action);
        }
    } else if let ArtifactPayload::Rule(p) = &artifact.payload
        && let Ok(rule) = p.to_json_value().decode::<RuleRoot>()
    {
        c.rule(&rule);
    }
    c.out
}
