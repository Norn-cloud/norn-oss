//! Declaration-level verification for typed Core invariants and lifecycle guards.

use std::collections::BTreeSet;

use norn_ir::v2::core::CoreProgram;
use norn_ir::{ArtifactEnvelope, ArtifactPayload, EntityRoot, Invariant, Lifecycle, PropertyType};

use super::{finding, has_in};
use crate::{Diagnostic, DiagnosticSeverity};

const DEAD: &str = "verification.guard.unsatisfiable";
const OVERLAP: &str = "verification.guard.ambiguous";
const REFUSED: &str = "verification.analysis.refused";

fn shares_state(left: &[String], right: &[String]) -> bool {
    left.iter().any(|s| right.contains(s))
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
    booleans: BTreeSet<String>,
    out: Vec<Diagnostic>,
}

impl Checks<'_> {
    fn emit(&mut self, code: &str, at: &str, msg: String) {
        self.out
            .push(finding(code, DiagnosticSeverity::Error, self.id, at, msg));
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
}

pub(crate) fn check(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let mut c = Checks {
        id: &artifact.artifact_id,
        integers: BTreeSet::new(),
        booleans: BTreeSet::new(),
        out: Vec::new(),
    };
    if let ArtifactPayload::Entity(p) = &artifact.payload
        && p.0
            .get("entityVersion")
            .and_then(norn_ir::JsonValue::as_str)
            == Some(norn_ir::ENTITY_IR_V2_VERSION)
    {
        match p.to_json_value().decode::<EntityRoot>() {
            Ok(EntityRoot::V2(r)) => {
                let obj = &r.object_type;
                for prop in obj.properties.iter().filter(|p| !p.constraints.nullable) {
                    let name = format!("self.{}", prop.id.as_str());
                    if matches!(prop.property_type, PropertyType::Integer { .. }) {
                        c.integers.insert(name);
                    } else if matches!(prop.property_type, PropertyType::Boolean { .. }) {
                        c.booleans.insert(name);
                    }
                }
                c.declarations("/payload/objectType", &obj.invariants, &obj.lifecycles);
            }
            Ok(EntityRoot::V2Interface(r)) => c.declarations(
                "/payload/interface",
                &r.interface.invariants,
                &r.interface.lifecycles,
            ),
            _ => {}
        }
    }
    c.out
}
