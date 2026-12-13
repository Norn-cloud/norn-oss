//! Project admitted predicates into the structural algebra without parsing source text.

use super::{CanonicalNormalizer, NormExpr as N, NormalizedExpr, RawAst as A};
use crate::lifecycle_guard::{Predicate as P, admit, predicate};
use norn_ir::v2::core::CoreProgram;
use std::collections::BTreeMap;

fn ast(term: P) -> Option<A> {
    let child = |value| ast(value).map(Box::new);
    Some(match term {
        P::Read(path) => A::Ident(format!("self.{}", path.property.as_str())),
        P::Bool(value) => A::Bool(value),
        P::Int(value) => A::Int(i128::from(value)),
        P::Enum(value) | P::Text(value) => A::Str(value),
        P::None => A::Null,
        P::Decimal(_) | P::Add(_, _) | P::Sub(_, _) => return None,
        P::Not(a) => A::Not(child(*a)?),
        P::And(a, b) => A::And(child(*a)?, child(*b)?),
        P::Or(a, b) => A::Or(child(*a)?, child(*b)?),
        P::Eq(a, b) => A::Eq(child(*a)?, child(*b)?),
        P::Ne(a, b) => A::Ne(child(*a)?, child(*b)?),
        P::Lt(a, b) => A::Lt(child(*a)?, child(*b)?),
        P::Le(a, b) => A::Le(child(*a)?, child(*b)?),
        P::Gt(a, b) => A::Gt(child(*a)?, child(*b)?),
        P::Ge(a, b) => A::Ge(child(*a)?, child(*b)?),
    })
}

impl CanonicalNormalizer {
    pub(crate) fn program(program: &CoreProgram) -> NormalizedExpr {
        let source = crate::lifecycle_guard::fingerprint(program)
            .unwrap_or_else(|_| format!("core:{program:?}"));
        let tree = admit(program)
            .ok()
            .and_then(|_| predicate(program))
            .and_then(ast);
        let mut vars = BTreeMap::new();
        let raw = tree.unwrap_or_else(|| {
            for path in program.read_paths() {
                let slot = vars.len();
                vars.insert(format!("{}.{}", path.alias, path.property.as_str()), slot);
            }
            A::Raw(source.clone())
        });
        Self::from_ast(&source, raw, &mut vars)
    }

    pub(crate) fn implies(condition: &CoreProgram, response: &CoreProgram) -> NormalizedExpr {
        let cond = Self::program(condition);
        let resp = Self::program(response);
        let mut shared = BTreeMap::new();
        let cond = cond.aligned(&mut shared);
        let resp = resp.aligned(&mut shared);
        let source = format!("(!({})) || ({})", cond.source, resp.source);
        Self::finish(
            &source,
            N::Or(vec![N::Not(Box::new(cond.expr)), resp.expr]),
            &shared,
        )
    }
}

impl NormalizedExpr {
    pub(crate) fn aligned(&self, shared: &mut BTreeMap<String, usize>) -> Self {
        let mut slots = BTreeMap::new();
        for (name, old) in &self.var_map {
            let next = shared.len();
            slots.insert(*old, *shared.entry(name.clone()).or_insert(next));
        }
        let mut expr = self.expr.clone();
        let mut pending = vec![&mut expr];
        while let Some(node) = pending.pop() {
            match node {
                N::Var(id) => {
                    if let Some(new) = slots.get(id) {
                        *id = *new;
                    }
                }
                N::Not(a) | N::Neg(a) => pending.push(a.as_mut()),
                N::Eq(a, b) | N::Ne(a, b) | N::Lt(a, b) | N::Le(a, b) => {
                    pending.extend([a.as_mut(), b.as_mut()]);
                }
                N::And(args) | N::Or(args) | N::Add(args) | N::Mul(args) | N::Call(_, args) => {
                    pending.extend(args.iter_mut());
                }
                N::Bool(_) | N::Int(_) | N::Str(_) | N::Null | N::Raw(_) => {}
            }
        }
        CanonicalNormalizer::finish(&self.source, expr, shared)
    }
}
