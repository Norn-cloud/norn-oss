//! Project admitted predicates into the structural algebra without parsing source text.

use std::collections::BTreeMap;

use norn_ir::v2::core::CoreProgram;

use super::{
    Bin, CanonicalNormalizer, NormExpr as N, NormalizedExpr, RawAst as A, raw_bin, raw_not,
};
use crate::lifecycle_guard::{Predicate as P, admit, predicate};

fn ast(term: P) -> Option<A> {
    Some(match term {
        P::Read(path) => A::Ident(format!("self.{}", path.property.as_str())),
        P::Bool(v) => A::Bool(v),
        P::Int(v) => A::Int(i128::from(v)),
        P::Enum(v) | P::Text(v) => A::Str(v),
        P::None => A::Null,
        P::Decimal(_) | P::Add(..) | P::Sub(..) => return None,
        P::Not(a) => raw_not(ast(*a)?, 0),
        P::And(a, b) => raw_bin(Bin::And, ast(*a)?, ast(*b)?),
        P::Or(a, b) => raw_bin(Bin::Or, ast(*a)?, ast(*b)?),
        P::Eq(a, b) => raw_bin(Bin::Eq, ast(*a)?, ast(*b)?),
        P::Ne(a, b) => raw_bin(Bin::Ne, ast(*a)?, ast(*b)?),
        P::Lt(a, b) => raw_bin(Bin::Lt, ast(*a)?, ast(*b)?),
        P::Le(a, b) => raw_bin(Bin::Le, ast(*a)?, ast(*b)?),
        P::Gt(a, b) => raw_bin(Bin::Lt, ast(*b)?, ast(*a)?),
        P::Ge(a, b) => raw_bin(Bin::Le, ast(*b)?, ast(*a)?),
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
        let mut shared = BTreeMap::new();
        let (cond, resp) = (
            Self::program(condition).aligned(&mut shared),
            Self::program(response).aligned(&mut shared),
        );
        Self::finish(
            &format!("(!({})) || ({})", cond.source, resp.source),
            N::Or(vec![N::Not(Box::new(cond.expr)), resp.expr]),
            &shared,
        )
    }
}

impl NormalizedExpr {
    pub(crate) fn aligned(&self, shared: &mut BTreeMap<String, usize>) -> Self {
        let slots: BTreeMap<usize, usize> = self
            .var_map
            .iter()
            .map(|(name, &old)| {
                let next = shared.len();
                (old, *shared.entry(name.clone()).or_insert(next))
            })
            .collect();
        let mut expr = self.expr.clone();
        let mut pending = vec![&mut expr];
        while let Some(node) = pending.pop() {
            match node {
                N::Var(id) => {
                    if let Some(&new) = slots.get(id) {
                        *id = new;
                    }
                }
                N::Not(a) | N::Neg(a) => pending.push(a.as_mut()),
                N::Eq(a, b) | N::Ne(a, b) | N::Lt(a, b) | N::Le(a, b) => {
                    pending.extend([a.as_mut(), b.as_mut()]);
                }
                N::And(xs) | N::Or(xs) | N::Add(xs) | N::Mul(xs) | N::Call(_, xs) => {
                    pending.extend(xs.iter_mut());
                }
                N::Bool(_) | N::Int(_) | N::Str(_) | N::Null | N::Raw(_) => {}
            }
        }
        CanonicalNormalizer::finish(&self.source, expr, shared)
    }
}
