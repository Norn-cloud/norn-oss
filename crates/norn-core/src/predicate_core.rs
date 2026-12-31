#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Operand {
    Literal(i64),
    Read(u16),
    Param(u16),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Relation {
    Equal,
    Different,
    Less,
    AtMost,
    Greater,
    AtLeast,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Binding {
    pub(crate) name: u32,
    pub(crate) source: Operand,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Code {
    pub(crate) left: Operand,
    pub(crate) right: Operand,
    pub(crate) relation: Relation,
    pub(crate) observed: u64,
    pub(crate) fuel: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn source_truth(op: Relation, a: int, b: int) -> bool {
        match op {
            Relation::Equal => a == b,
            Relation::Different => a != b,
            Relation::Less => a < b,
            Relation::AtMost => a <= b,
            Relation::Greater => b < a,
            Relation::AtLeast => b <= a,
        }
    }

    closed spec fn defines(bindings: Seq<Binding>, name: u32, op: Operand, n: int) -> bool {
        exists |i: int| 0 <= i < n && #[trigger] bindings[i].name == name
            && bindings[i].source == op
    }

    closed spec fn picked(bindings: Seq<Binding>, name: u32, value: Option<Operand>, n: int) -> bool {
        match value {
            Some(op) => defines(bindings, name, op, n),
            None => forall |i: int| 0 <= i < n ==> #[trigger] bindings[i].name != name,
        }
    }

    closed spec fn observed(bindings: Seq<Binding>, bit: u16, n: int) -> bool {
        exists |i: int| 0 <= i < n && #[trigger] bindings[i].source == Operand::Read(bit)
    }

    closed spec fn footprint(bindings: Seq<Binding>, word: u64, n: int) -> bool {
        forall |bit: u16| #[trigger] observed(bindings, bit, n)
            == (bit < 64 && ((word >> bit) & 1u64) == 1u64)
    }

    closed spec fn valid(bindings: Seq<Binding>, lhs: u32, rhs: u32) -> bool {
        bindings.len() < 65535
            && (exists |i: int| 0 <= i < bindings.len() && #[trigger] bindings[i].name == lhs)
            && (exists |i: int| 0 <= i < bindings.len() && #[trigger] bindings[i].name == rhs)
            && (forall |i: int| 0 <= i < bindings.len()
                ==> (#[trigger] bindings[i].source matches Operand::Read(bit) ==> bit < 64))
    }

    closed spec fn lowered(bindings: Seq<Binding>, lhs: u32, rhs: u32, op: Relation, code: Code) -> bool {
        defines(bindings, lhs, code.left, bindings.len() as int)
            && defines(bindings, rhs, code.right, bindings.len() as int)
            && code.relation == op
            && code.fuel as int == 2 * bindings.len() + 4
            && footprint(bindings, code.observed, bindings.len() as int)
    }

    closed spec fn denotes(operand: Operand, reads: Map<u16,i64>, params: Map<u16,i64>, value: i64) -> bool {
        match operand {
            Operand::Literal(n) => value == n,
            Operand::Read(i) => reads.contains_key(i) && reads[i] == value,
            Operand::Param(i) => params.contains_key(i) && params[i] == value,
        }
    }

    closed spec fn input_relation(bindings: Seq<Binding>, env: Map<u32,i64>,
        reads: Map<u16,i64>, params: Map<u16,i64>) -> bool {
        forall |i: int| 0 <= i < bindings.len() ==> env.contains_key(#[trigger] bindings[i].name)
            && denotes(bindings[i].source, reads, params, env[bindings[i].name])
    }

    closed spec fn executes(code: Code, a: i64, b: i64, budget: u64, result: Option<bool>) -> bool {
        if budget < code.fuel { result is None }
        else { result == Some(source_truth(code.relation, a as int, b as int)) }
    }

    #[verifier::verify]
    proof fn bound_operand(bindings: Seq<Binding>, name: u32, slot: Operand,
        env: Map<u32,i64>, reads: Map<u16,i64>, params: Map<u16,i64>, value: i64)
        requires input_relation(bindings, env, reads, params),
            defines(bindings, name, slot, bindings.len() as int),
            denotes(slot, reads, params, value),
        ensures env.contains_key(name), env[name] == value,
    {
        let i = choose |i: int| 0 <= i < bindings.len()
            && #[trigger] bindings[i].name == name && bindings[i].source == slot;
        assert(denotes(bindings[i].source, reads, params, env[bindings[i].name]));
        match slot {
            Operand::Literal(_) => {},
            Operand::Read(_) => {},
            Operand::Param(_) => {},
        }
    }

    #[verifier::verify]
    proof fn advance_name(bindings: Seq<Binding>, n: int, name: u32, prior: Option<Operand>)
        requires 0 <= n < bindings.len(), picked(bindings, name, prior, n),
        ensures picked(bindings, name, if bindings[n].name == name {
            Some(bindings[n].source)
        } else { prior }, n + 1),
    {
        if bindings[n].name == name {
            assert(defines(bindings, name, bindings[n].source, n + 1));
        } else if let Some(slot) = prior {
            let i = choose |i: int| 0 <= i < n && #[trigger] bindings[i].name == name
                && bindings[i].source == slot;
            assert(i < n + 1);
            assert(defines(bindings, name, slot, n + 1));
        }
    }

    #[verifier::verify]
    proof fn advance_reads(bindings: Seq<Binding>, n: int, word: u64, next: u64)
        requires 0 <= n < bindings.len(), footprint(bindings, word, n),
            match bindings[n].source {
                Operand::Read(i) => i < 64 && next == (word | (1u64 << i)),
                _ => next == word,
            },
        ensures footprint(bindings, next, n + 1),
    {
        assert forall |bit: u16| #[trigger] observed(bindings, bit, n + 1)
            == (bit < 64 && ((next >> bit) & 1u64) == 1u64) by {
            assert(observed(bindings, bit, n) == (bit < 64 && ((word >> bit) & 1u64) == 1u64));
            if let Operand::Read(i) = bindings[n].source {
                assert((i < 64u16 && bit < 64u16) ==>
                    (((((word | (1u64 << i)) >> bit) & 1u64) == 1u64)
                    == ((((word >> bit) & 1u64) == 1u64) || i == bit))) by (bit_vector);
            }
            if observed(bindings, bit, n + 1) {
                let j = choose |j: int| 0 <= j < n + 1
                    && #[trigger] bindings[j].source == Operand::Read(bit);
                if j < n { assert(observed(bindings, bit, n)); }
                else { assert(j == n); }
            } else if observed(bindings, bit, n) {
                let j = choose |j: int| 0 <= j < n
                    && #[trigger] bindings[j].source == Operand::Read(bit);
                assert(j < n + 1);
                assert(observed(bindings, bit, n + 1));
            } else if bindings[n].source == Operand::Read(bit) {
                assert(observed(bindings, bit, n + 1));
            }
        }
    }

    #[verifier::verify]
    proof fn predicate_simulation(bindings: Seq<Binding>, lhs: u32, rhs: u32, op: Relation,
        env: Map<u32,i64>, reads: Map<u16,i64>, params: Map<u16,i64>,
        code: Code, a: i64, b: i64, budget: u64, result: Option<bool>)
        requires
            input_relation(bindings, env, reads, params),
            lowered(bindings, lhs, rhs, op, code),
            denotes(code.left, reads, params, a), denotes(code.right, reads, params, b),
            executes(code, a, b, budget, result),
        ensures
            env.contains_key(lhs), env.contains_key(rhs),
            code.fuel as int == 2 * bindings.len() + 4,
            footprint(bindings, code.observed, bindings.len() as int),
            (budget as int) < 2 * bindings.len() + 4 ==> result is None,
            (budget as int) >= 2 * bindings.len() + 4 ==>
                result == Some(source_truth(op, env[lhs] as int, env[rhs] as int)),
    {
        bound_operand(bindings, lhs, code.left, env, reads, params, a);
        bound_operand(bindings, rhs, code.right, env, reads, params, b);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) == valid(bindings@, lhs, rhs),
    result matches Some(code) ==> lowered(bindings@, lhs, rhs, op, code),
))]
pub(crate) fn lower(bindings: &[Binding], lhs: u32, rhs: u32, op: Relation) -> Option<Code> {
    if bindings.len() >= 65_535 {
        return None;
    }
    let mut left = None;
    let mut right = None;
    let mut reads = 0_u64;
    let mut fuel = 4_u64;
    let mut index = 0_usize;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |bit: u16| ! (#[trigger] observed(bindings@, bit, 0))
            && !(bit < 64 && ((0u64 >> bit) & 1u64) == 1u64) by {
            assert(bit < 64u16 ==> ((0u64 >> bit) & 1u64) == 0u64) by (bit_vector);
        }
        assert(footprint(bindings@, 0u64, 0));
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= bindings.len(), bindings.len() < 65535,
            picked(bindings@, lhs, left, index as int),
            picked(bindings@, rhs, right, index as int),
            footprint(bindings@, reads, index as int),
            fuel as int == 2 * index as int + 4,
            forall |i:int| 0 <= i < index ==> (#[trigger] bindings@[i].source matches Operand::Read(bit) ==> bit < 64),
        decreases bindings.len() - index,
    ))]
    while index < bindings.len() {
        let Some(binding) = bindings.get(index) else {
            return None;
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            advance_name(bindings@, index as int, lhs, left);
            advance_name(bindings@, index as int, rhs, right);
        }
        if binding.name == lhs {
            left = Some(binding.source);
        }
        if binding.name == rhs {
            right = Some(binding.source);
        }
        let next = if let Operand::Read(bit) = binding.source {
            if bit >= 64 {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(bindings@[index as int].source == Operand::Read(bit));
                    assert(!valid(bindings@, lhs, rhs));
                }
                return None;
            }
            reads | (1_u64 << bit)
        } else {
            reads
        };
        #[cfg(verus_keep_ghost)]
        proof! {advance_reads(bindings@, index as int, reads, next);}
        reads = next;
        fuel = fuel.saturating_add(2);
        index = index.saturating_add(1);
    }
    let Some(left) = left else {
        return None;
    };
    let Some(right) = right else {
        return None;
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        let l = choose |i: int| 0 <= i < bindings@.len()
            && #[trigger] bindings@[i].name == lhs && bindings@[i].source == left;
        let r = choose |i: int| 0 <= i < bindings@.len()
            && #[trigger] bindings@[i].name == rhs && bindings@[i].source == right;
        assert(bindings@[l].name == lhs);
        assert(bindings@[r].name == rhs);
        assert(valid(bindings@, lhs, rhs));
    }
    Some(Code {
        left,
        right,
        relation: op,
        observed: reads,
        fuel,
    })
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    executes(code, a, b, budget, result),
))]
pub(crate) fn compare(code: Code, a: i64, b: i64, budget: u64) -> Option<bool> {
    if budget < code.fuel {
        return None;
    }
    let answer = if a < b {
        matches!(
            code.relation,
            Relation::Different | Relation::Less | Relation::AtMost
        )
    } else if a == b {
        matches!(
            code.relation,
            Relation::Equal | Relation::AtMost | Relation::AtLeast
        )
    } else {
        matches!(
            code.relation,
            Relation::Different | Relation::Greater | Relation::AtLeast
        )
    };
    Some(answer)
}
