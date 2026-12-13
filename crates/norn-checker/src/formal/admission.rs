//! Declaration-level verification. Only co-enabled transitions compete. Named
//! action transitions and ordered decision rows can legitimately be disjoint or overlap.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    LivenessGraph, LivenessVerdict, SizeChangeGraph, TerminationVerdict, check_fair_liveness,
    check_size_change_termination, finding, octagon::scaled,
};
use crate::{Diagnostic, DiagnosticSeverity};
use norn_ir::rule::{RuleConditionV1, RuleDecisionV1, RuleHitPolicyV1};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, EntityRoot, Invariant, JdmNode, Lifecycle, RuleRoot,
};

const DEAD: &str = "verification.guard.unsatisfiable";
const OVERLAP: &str = "verification.guard.ambiguous";
const ADVISORY: &str = "verification.analysis.advisory";

fn conjunction<'a>(expressions: impl IntoIterator<Item = &'a str>) -> String {
    expressions
        .into_iter()
        .map(|s| format!("({s})"))
        .collect::<Vec<_>>()
        .join(" and ")
}

struct Checks<'a> {
    id: &'a str,
    integer_fields: BTreeSet<String>,
    decimal_fields: BTreeSet<String>,
    boolean_fields: BTreeSet<String>,
    overlaps: BTreeMap<(String, String), bool>,
    out: Vec<Diagnostic>,
}

impl Checks<'_> {
    fn emit(&mut self, code: &str, at: &str, message: String) {
        if self.out.len() >= 256 {
            if self.out.len() == 256 {
                self.out.push(finding(
                    "verification.analysis.refused",
                    DiagnosticSeverity::Error,
                    self.id,
                    at,
                    "verification finding budget exceeded".into(),
                ));
            }
            return;
        }
        let severity = if code == ADVISORY || code == OVERLAP {
            DiagnosticSeverity::Warning
        } else {
            DiagnosticSeverity::Error
        };
        self.out.push(finding(code, severity, self.id, at, message));
    }

    fn overlap(&mut self, left: &str, right: &str, at: &str) -> bool {
        if left.len().saturating_add(right.len()) > 4096 {
            return false;
        }
        let pair = (left.to_owned(), right.to_owned());
        if let Some(result) = self.overlaps.get(&pair) {
            return *result;
        }
        if self.overlaps.len() >= 512 {
            if self.overlaps.len() == 512 {
                self.emit(
                    "verification.analysis.refused",
                    at,
                    "guard-pair analysis exceeds 512 distinct queries".into(),
                );
                self.overlaps.insert(pair, false);
            }
            return false;
        }
        let overlapping = !left.contains('/')
            && !right.contains('/')
            && scaled::check_guards_overlap(left, right) == Ok(true);
        self.overlaps.insert(pair, overlapping);
        overlapping
    }

    fn dead(&mut self, guard: &str, at: &str) {
        use crate::structural::{
            CanonicalNormalizer, RelationProver, SemanticRelation, StructuralEvidenceLevel,
        };
        if guard.is_empty() || guard.len() > 4096 {
            return;
        }
        let decimal = (!guard.contains('/')).then(|| {
            super::law_lock::declared_guard_satisfiable(
                guard,
                &self.integer_fields,
                &self.decimal_fields,
            )
        });
        let contradiction = if let Some(Ok(sat)) = decimal {
            !sat
        } else {
            let expr = CanonicalNormalizer::normalize(guard);
            if !expr.var_map.keys().all(|v| self.boolean_fields.contains(v)) {
                return;
            }
            let proof =
                RelationProver::prove_aligned(&expr, &CanonicalNormalizer::normalize("false"));
            proof.relation == SemanticRelation::Equivalent
                && matches!(
                    proof.evidence,
                    StructuralEvidenceLevel::ExhaustiveFinite | StructuralEvidenceLevel::Structural
                )
        };
        if contradiction {
            self.emit(DEAD, at, format!("no valuation satisfies {guard}"));
        }
    }

    fn required_guards<'a>(
        &mut self,
        expressions: impl Iterator<Item = &'a str>,
        at: &str,
    ) -> String {
        use crate::structural::{
            CanonicalNormalizer, RelationProver, SemanticRelation, StructuralEvidenceLevel,
        };
        let guards: Vec<_> = expressions.collect();
        let combined = conjunction(guards.iter().copied());
        let before = self.out.len();
        self.dead(&combined, at);
        if self.out.len() != before || guards.len() > 16 {
            return combined;
        }
        let predicates: Vec<_> = guards
            .iter()
            .filter(|g| g.len() <= 4096)
            .map(|g| CanonicalNormalizer::normalize(g))
            .collect();
        for (i, p) in predicates.iter().enumerate() {
            for q in predicates.iter().take(i) {
                let names = p.var_map.keys().chain(q.var_map.keys());
                let boolean = names.clone().all(|v| self.boolean_fields.contains(v));
                let integer = names.clone().all(|v| self.integer_fields.contains(v));
                if !boolean && !integer {
                    continue;
                }
                let proof = RelationProver::prove_aligned(p, q);
                if proof.relation == SemanticRelation::Contradictory
                    && ((boolean && proof.evidence == StructuralEvidenceLevel::ExhaustiveFinite)
                        || (integer && proof.evidence == StructuralEvidenceLevel::CheckedProof))
                {
                    self.emit(
                        DEAD,
                        at,
                        format!(
                            "required guards are contradictory: {} and {}",
                            p.source, q.source
                        ),
                    );
                    return combined;
                }
            }
        }
        combined
    }

    fn typed_dead(&mut self, program: &norn_ir::v2::core::CoreProgram, at: &str) {
        use crate::structural::{
            CanonicalNormalizer, RelationProver, SemanticRelation, StructuralEvidenceLevel,
        };
        if Self::typed_guard_always_false(program) {
            self.emit(DEAD, at, "no valuation satisfies Core guard".to_owned());
            return;
        }
        let expr = CanonicalNormalizer::program(program);
        if !expr.var_map.keys().all(|v| self.boolean_fields.contains(v)) {
            return;
        }
        let proof = RelationProver::prove_aligned(
            &expr,
            &CanonicalNormalizer::program(&crate::core_expr::core_bool_const(false)),
        );
        if proof.relation == SemanticRelation::Equivalent
            && matches!(
                proof.evidence,
                StructuralEvidenceLevel::ExhaustiveFinite | StructuralEvidenceLevel::Structural
            )
        {
            self.emit(DEAD, at, format!("no valuation satisfies {}", expr.source));
        }
    }

    fn pair_domain_flags(
        &self,
        p: &crate::structural::NormalizedPredicate,
        q: &crate::structural::NormalizedPredicate,
    ) -> (bool, bool) {
        let names = p.var_map.keys().chain(q.var_map.keys());
        let boolean = names.clone().all(|v| self.boolean_fields.contains(v));
        let integer = names.clone().all(|v| self.integer_fields.contains(v));
        (boolean, integer)
    }

    fn typed_required_guards(&mut self, programs: &[norn_ir::v2::core::CoreProgram], at: &str) {
        use crate::structural::{
            CanonicalNormalizer, RelationProver, SemanticRelation, StructuralEvidenceLevel,
        };
        let before = self.out.len();
        for program in programs {
            self.typed_dead(program, at);
        }
        if self.out.len() != before || programs.len() > 16 {
            return;
        }
        let predicates: Vec<_> = programs.iter().map(CanonicalNormalizer::program).collect();
        for (i, p) in predicates.iter().enumerate() {
            for q in predicates.iter().take(i) {
                let (boolean, integer) = self.pair_domain_flags(p, q);
                if !boolean && !integer {
                    continue;
                }
                let proof = RelationProver::prove_aligned(p, q);
                if proof.relation == SemanticRelation::Contradictory
                    && ((boolean && proof.evidence == StructuralEvidenceLevel::ExhaustiveFinite)
                        || (integer && proof.evidence == StructuralEvidenceLevel::CheckedProof))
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

    fn typed_guard_always_false(program: &norn_ir::v2::core::CoreProgram) -> bool {
        use crate::lifecycle_guard::Predicate as P;
        fn false_fact(predicate: &P) -> bool {
            match predicate {
                P::Bool(false) => true,
                P::And(a, b) => false_fact(a) || false_fact(b),
                P::Or(a, b) => false_fact(a) && false_fact(b),
                P::Not(inner) => matches!(inner.as_ref(), P::Bool(true)),
                P::Bool(true)
                | P::Read(_)
                | P::Add(..)
                | P::Sub(..)
                | P::Eq(..)
                | P::Ne(..)
                | P::Lt(..)
                | P::Le(..)
                | P::Gt(..)
                | P::Ge(..)
                | P::Int(_)
                | P::Decimal(_)
                | P::Text(_)
                | P::Enum(_)
                | P::None => false,
            }
        }
        crate::lifecycle_guard::predicate(program).is_some_and(|p| false_fact(&p))
    }

    /// Exhaustively check typed transition guards whose complete read set is
    /// at most eight Boolean object fields. Other domains remain unclassified
    /// until a typed relational solver handles them.
    fn typed_guard_overlap(
        &self,
        left: &[norn_ir::v2::core::CoreProgram],
        right: &[norn_ir::v2::core::CoreProgram],
    ) -> Option<bool> {
        let fields: BTreeSet<String> = left
            .iter()
            .chain(right)
            .flat_map(norn_ir::v2::core::CoreProgram::read_paths)
            .map(|path| path.property.as_str().to_owned())
            .collect();
        if fields.len() > 8
            || fields
                .iter()
                .any(|field| !self.boolean_fields.contains(field))
        {
            return None;
        }
        let fields: Vec<_> = fields.into_iter().collect();
        for mask in 0..(1_usize << fields.len()) {
            let mut row = serde_json::Map::new();
            for (index, field) in fields.iter().enumerate() {
                row.insert(
                    field.clone(),
                    serde_json::Value::Bool(mask & (1 << index) != 0),
                );
            }
            let mut work = 100_000;
            let matches = |guards: &[norn_ir::v2::core::CoreProgram], work: &mut u64| {
                for guard in guards {
                    match crate::lifecycle_guard::evaluate_json_row(guard, &row, work) {
                        Ok(true) => {}
                        Ok(false) => return Some(false),
                        Err(_) => return None,
                    }
                }
                Some(true)
            };
            let left_matches = matches(left, &mut work)?;
            if !left_matches {
                continue;
            }
            if matches(right, &mut work)? {
                return Some(true);
            }
        }
        Some(false)
    }

    fn declarations(&mut self, at: &str, invariants: &[Invariant], machines: &[Lifecycle]) {
        for (index, invariant) in invariants
            .iter()
            .enumerate()
            .filter(|(_, invariant)| invariant.classification.is_integrity())
        {
            if Self::typed_guard_always_false(&invariant.rule.program) {
                self.emit(
                    DEAD,
                    &format!("{at}/invariants/{index}"),
                    "typed integrity invariant has no satisfying valuation".to_owned(),
                );
            }
        }
        for (i, machine) in machines.iter().enumerate() {
            let at = format!("{at}/lifecycles/{i}");
            if machine
                .transitions
                .iter()
                .map(|t| t.from.len().max(1))
                .sum::<usize>()
                > 512
            {
                self.emit(
                    "verification.analysis.refused",
                    &at,
                    "lifecycle verification exceeds 512 transition edges".into(),
                );
                continue;
            }
            let mut graph = LivenessGraph::from_lifecycle(machine);
            graph.edges.retain(|edge| edge.is_fair);
            if !graph.terminal.is_empty()
                && let LivenessVerdict::Livelock { lassos, .. } = check_fair_liveness(&graph)
                && let Some(lasso) = lassos.first()
            {
                self.emit(
                    ADVISORY,
                    &at,
                    format!(
                        "a fair execution can remain in states {:?}",
                        lasso.scc_states
                    ),
                );
            }
            for (j, t) in machine.transitions.iter().enumerate() {
                for (index, guard) in t.guards.iter().enumerate() {
                    if Self::typed_guard_always_false(guard) {
                        self.emit(
                            DEAD,
                            &format!("{at}/transitions/{j}/guards/{index}"),
                            "typed guard has no satisfying valuation".to_owned(),
                        );
                    }
                }
                if t.trigger.is_none() {
                    continue;
                }
                for u in machine.transitions.iter().take(j) {
                    if t.trigger == u.trigger
                        && t.to != u.to
                        && t.from.iter().any(|s| u.from.contains(s))
                        && self.typed_guard_overlap(&t.guards, &u.guards) == Some(true)
                    {
                        self.emit(
                            OVERLAP,
                            &format!("{at}/transitions/{j}"),
                            format!(
                                "{} and {} have potentially overlapping guards for the same trigger",
                                t.id.as_str(),
                                u.id.as_str()
                            ),
                        );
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
            let required: BTreeSet<_> = action
                .input_schema
                .get("required")
                .and_then(norn_ir::JsonValue::as_array)
                .into_iter()
                .flatten()
                .filter_map(norn_ir::JsonValue::as_string)
                .collect();
            for (name, schema) in props
                .iter()
                .filter(|(name, _)| required.contains(name.as_str()))
            {
                let field = format!("input.{name}");
                match schema
                    .as_object()
                    .and_then(|o| o.get("type"))
                    .and_then(norn_ir::JsonValue::as_string)
                {
                    Some("integer") => {
                        self.integer_fields.insert(field);
                    }
                    Some("number") => {
                        self.decimal_fields.insert(field);
                    }
                    Some("boolean") => {
                        self.boolean_fields.insert(field);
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
                    "verification.analysis.refused",
                    "/payload/decision/rows",
                    "unique-table comparison exceeds 256 rows".into(),
                );
                return;
            }
            let mut earlier: Vec<(&String, String, &[RuleConditionV1])> = Vec::new();
            let mut previous: Option<(&str, String)> = None;
            for (i, row) in rows.iter().enumerate() {
                let at = format!("/payload/decision/rows/{i}/when");
                let Some(atoms) = row.when.iter().map(condition).collect::<Option<Vec<_>>>() else {
                    continue;
                };
                let guard = if atoms.is_empty() {
                    "true".into()
                } else {
                    conjunction(atoms.iter().map(String::as_str))
                };
                self.dead(&guard, &at);
                if *hit_policy == RuleHitPolicyV1::Unique {
                    for &(id, ref other, conditions) in &earlier {
                        if disjoint_equalities(&row.when, conditions) {
                            continue;
                        }
                        if self.overlap(&guard, other, &at) {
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
                    if let Some((id, prior)) = &previous
                        && scaled::check_guard_entailment(&guard, prior) == Ok(true)
                    {
                        self.emit(
                            ADVISORY,
                            &at,
                            format!("first-hit row {} is shadowed by row {id}", row.row_id),
                        );
                    }
                    previous = Some((&row.row_id, guard));
                }
            }
        }
        let Some(graph) = &rule.graph else { return };
        for (i, node) in graph.nodes.iter().enumerate() {
            if let JdmNode::SwitchNode { content, .. } = node {
                for (j, branch) in content.statements.iter().enumerate() {
                    if branch.is_default == Some(true) {
                        continue;
                    }
                    self.typed_dead(
                        &branch.condition,
                        &format!("/payload/graph/nodes/{i}/content/statements/{j}/condition"),
                    );
                }
            }
        }
        if graph.edges.len() > 256 {
            self.emit(
                "verification.analysis.refused",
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
            TerminationVerdict::BudgetExceeded { limit } => self.emit(
                "verification.analysis.refused",
                "/payload/graph/edges",
                format!("flow termination closure exceeds {limit} graphs"),
            ),
            TerminationVerdict::NonTerminating { witness_cycle, .. } => self.emit(
                ADVISORY,
                "/payload/graph/edges",
                format!("flow cycle has no decreasing measure: {witness_cycle:?}"),
            ),
        }
    }
}

fn disjoint_equalities(left: &[RuleConditionV1], right: &[RuleConditionV1]) -> bool {
    left.iter().any(|condition| {
        let RuleConditionV1::Eq { field, value } = condition else { return false };
        right.iter().any(|other| matches!(other, RuleConditionV1::Eq { field: rhs, value: literal } if field == rhs && value != literal))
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
    let norn_ir::JsonValue::Number(number) = value else {
        return None;
    };
    if !field
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    Some(format!("input.{field} {op} {number}"))
}

pub(crate) fn check(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let mut checks = Checks {
        id: &artifact.artifact_id,
        integer_fields: BTreeSet::new(),
        decimal_fields: BTreeSet::new(),
        boolean_fields: BTreeSet::new(),
        overlaps: BTreeMap::new(),
        out: Vec::new(),
    };
    match &artifact.payload {
        ArtifactPayload::Entity(p) if p.is_entity_ir_v2() => {
            match p.to_json_value().decode::<EntityRoot>() {
                Ok(EntityRoot::V2(r)) => {
                    let object = &r.object_type;
                    for p in object.properties.iter().filter(|p| !p.constraints.nullable) {
                        let name = format!("self.{}", p.id.as_str());
                        if matches!(p.property_type, norn_ir::PropertyType::Integer { .. }) {
                            checks.integer_fields.insert(name);
                        } else if matches!(p.property_type, norn_ir::PropertyType::Decimal { .. }) {
                            checks.decimal_fields.insert(name);
                        } else if matches!(p.property_type, norn_ir::PropertyType::Boolean { .. }) {
                            checks.boolean_fields.insert(name);
                        }
                    }
                    checks.declarations(
                        "/payload/objectType",
                        &object.invariants,
                        &object.lifecycles,
                    );
                    for (i, machine) in object.lifecycles.iter().enumerate() {
                        if let Some(blocked) =
                            super::lifecycle_ranges::unreachable(machine, &object.properties)
                        {
                            for index in blocked {
                                checks.emit(DEAD,&format!("/payload/objectType/lifecycles/{i}/transitions/{index}/guards"),"no reachable source state satisfies the immutable integer guards".into());
                            }
                        }
                    }
                }
                Ok(EntityRoot::V2Interface(r)) => checks.declarations(
                    "/payload/interface",
                    &r.interface.invariants,
                    &r.interface.lifecycles,
                ),
                _ => {}
            }
        }
        ArtifactPayload::Action(_) => {
            if let Some(action) = crate::core_preservation::decode_action(artifact) {
                checks.action(&action);
            }
        }
        ArtifactPayload::Rule(p) => {
            if let Ok(rule) = p.to_json_value().decode::<RuleRoot>() {
                checks.rule(&rule);
            }
        }
        ArtifactPayload::Entity(_)
        | ArtifactPayload::Relation(_)
        | ArtifactPayload::Connector(_)
        | ArtifactPayload::Widget(_)
        | ArtifactPayload::Customization(_)
        | ArtifactPayload::Setting(_)
        | ArtifactPayload::BusinessPack(_)
        | ArtifactPayload::Policy(_)
        | ArtifactPayload::Derived(_)
        | ArtifactPayload::SourceSchema(_)
        | ArtifactPayload::Mapping(_)
        | ArtifactPayload::Law(_)
        | ArtifactPayload::DefinedConcept(_)
        | ArtifactPayload::Labels(_)
        | ArtifactPayload::Model(_) => {}
    }
    checks.out
}
