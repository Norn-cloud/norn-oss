use std::collections::{BTreeMap, BTreeSet};

use norn_core::Value;
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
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

struct GuardTruthTable {
    fields: Vec<String>,
    bits: [u64; 4],
}

impl GuardTruthTable {
    fn get(&self, mask: usize) -> bool {
        self.bits
            .get(mask >> 6)
            .is_some_and(|&word| (word & (1u64 << (mask & 63))) != 0)
    }

    fn set(&mut self, mask: usize) {
        if let Some(word) = self.bits.get_mut(mask >> 6) {
            *word |= 1u64 << (mask & 63);
        }
    }

    fn build(guards: &[CoreProgram], booleans: &BTreeSet<String>) -> Option<Self> {
        let fields: BTreeSet<String> = guards
            .iter()
            .flat_map(CoreProgram::read_paths)
            .map(|p| p.property.as_str().to_owned())
            .collect();
        if fields.len() > 8 || fields.iter().any(|f| !has_in(booleans, f)) {
            return None;
        }
        let fields: Vec<String> = fields.into_iter().collect();
        let field_pos: BTreeMap<&str, usize> = fields
            .iter()
            .enumerate()
            .map(|(i, f)| (f.as_str(), i))
            .collect();
        let admitted: Vec<_> = guards
            .iter()
            .map(crate::lifecycle_guard::admit)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut table = Self {
            fields: fields.clone(),
            bits: [0u64; 4],
        };
        let total = 1_usize << fields.len();
        for mask in 0..total {
            let mut work = 100_000_u64;
            let mut all_true = true;
            for core in &admitted {
                let enabled = crate::lifecycle_guard::evaluate_admitted_with(
                    core,
                    |property, ty| {
                        let Some(&pos) = field_pos.get(property) else {
                            return Ok(None);
                        };
                        if !matches!(ty, CoreType::Bool) {
                            return Err(format!(
                                "state property `{property}` is outside the guard's type"
                            ));
                        }
                        Ok(Some(Value::Bool((mask & (1_usize << pos)) != 0)))
                    },
                    &mut work,
                )
                .ok()?;
                if !enabled {
                    all_true = false;
                    break;
                }
            }
            if all_true {
                table.set(mask);
            }
        }
        Some(table)
    }

    fn overlaps(&self, other: &Self) -> Option<bool> {
        if self.fields == other.fields {
            return Some(
                self.bits
                    .iter()
                    .zip(&other.bits)
                    .any(|(&a, &b)| (a & b) != 0),
            );
        }
        let mut union: Vec<&str> = Vec::with_capacity(8);
        for f in &self.fields {
            union.push(f.as_str());
        }
        for f in &other.fields {
            if !union.contains(&f.as_str()) {
                if union.len() >= 8 {
                    return None;
                }
                union.push(f.as_str());
            }
        }
        let mut self_map = [usize::MAX; 8];
        let mut other_map = [usize::MAX; 8];
        for (u_idx, &name) in union.iter().enumerate() {
            if let Some(pos) = self.fields.iter().position(|f| f == name)
                && let Some(slot) = self_map.get_mut(u_idx)
            {
                *slot = pos;
            }
            if let Some(pos) = other.fields.iter().position(|f| f == name)
                && let Some(slot) = other_map.get_mut(u_idx)
            {
                *slot = pos;
            }
        }
        let total = 1_usize << union.len();
        for mask in 0..total {
            let mut m_self = 0usize;
            let mut m_other = 0usize;
            for u_idx in 0..union.len() {
                if (mask & (1_usize << u_idx)) != 0 {
                    let sp = self_map.get(u_idx).copied().unwrap_or(usize::MAX);
                    if sp != usize::MAX {
                        m_self |= 1_usize << sp;
                    }
                    let op = other_map.get(u_idx).copied().unwrap_or(usize::MAX);
                    if op != usize::MAX {
                        m_other |= 1_usize << op;
                    }
                }
            }
            if self.get(m_self) && other.get(m_other) {
                return Some(true);
            }
        }
        Some(false)
    }
}

enum CachedTable {
    Pending,
    Unsupported,
    Ready(GuardTruthTable),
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
            let mut tables: Vec<CachedTable> = (0..m.transitions.len())
                .map(|_| CachedTable::Pending)
                .collect();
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
                for (u_idx, u) in m.transitions.iter().enumerate().take(j) {
                    if t.trigger == u.trigger && t.to != u.to && shares_state(&t.from, &u.from) {
                        if let Some(slot @ CachedTable::Pending) = tables.get_mut(j) {
                            *slot = GuardTruthTable::build(&t.guards, &self.booleans)
                                .map_or(CachedTable::Unsupported, CachedTable::Ready);
                        }
                        if let Some(slot @ CachedTable::Pending) = tables.get_mut(u_idx) {
                            *slot = GuardTruthTable::build(&u.guards, &self.booleans)
                                .map_or(CachedTable::Unsupported, CachedTable::Ready);
                        }
                        let overlap = match (tables.get(j), tables.get(u_idx)) {
                            (Some(CachedTable::Ready(lt)), Some(CachedTable::Ready(rt))) => {
                                lt.overlaps(rt)
                            }
                            _ => None,
                        };
                        if overlap == Some(true) {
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
}

fn has_non_empty_declarations(
    payload: &std::collections::BTreeMap<String, norn_ir::JsonValue>,
    holder: &str,
) -> bool {
    let Some(obj) = payload.get(holder).and_then(norn_ir::JsonValue::as_object) else {
        return false;
    };
    ["invariants", "lifecycles"].into_iter().any(|field| {
        obj.get(field)
            .and_then(norn_ir::JsonValue::as_array)
            .is_some_and(|items| !items.is_empty())
    })
}

pub(crate) fn check(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let ArtifactPayload::Entity(p) = &artifact.payload else {
        return Vec::new();
    };
    if p.0
        .get("entityVersion")
        .and_then(norn_ir::JsonValue::as_str)
        != Some(norn_ir::ENTITY_IR_V2_VERSION)
    {
        return Vec::new();
    }
    if !has_non_empty_declarations(&p.0, "objectType")
        && !has_non_empty_declarations(&p.0, "interface")
    {
        return Vec::new();
    }
    let mut c = Checks {
        id: &artifact.artifact_id,
        integers: BTreeSet::new(),
        booleans: BTreeSet::new(),
        out: Vec::new(),
    };
    match crate::ir_json::decode_entity_root_ir(&p.0) {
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
        Ok(
            EntityRoot::V2Extension(_) | EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_),
        )
        | Err(_) => {}
    }
    c.out
}
