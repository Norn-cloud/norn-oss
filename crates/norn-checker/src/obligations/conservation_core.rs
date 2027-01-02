#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EffectLeg {
    pub(crate) partition: u64,
    pub(crate) binding_id: u64,
    pub(crate) is_produced: bool,
    pub(crate) alias_group: u64,
    pub(crate) constant: i128,
    pub(crate) coeffs: Vec<i128>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct VerifiedBalance {
    leg_count: usize,
    var_count: usize,
}

impl VerifiedBalance {
    #[must_use]
    pub(crate) const fn leg_count(self) -> usize {
        self.leg_count
    }

    #[must_use]
    pub(crate) const fn var_count(self) -> usize {
        self.var_count
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum BalanceVerdict {
    Balanced(VerifiedBalance),
    Empty,
    Aliased {
        left_index: usize,
        right_index: usize,
    },
    Malformed,
    Overflow,
    Unbalanced {
        partition: u64,
    },
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn coeffs_to_int(coeffs: Seq<i128>) -> Seq<int> {
        Seq::new(coeffs.len(), |j: int| coeffs[j] as int)
    }

    spec fn eval_linear(coeffs: Seq<int>, x: Seq<int>, k: nat) -> int
        decreases k,
    {
        if k == 0 {
            0
        } else {
            eval_linear(coeffs, x, (k - 1) as nat) + coeffs[k - 1] * x[k - 1]
        }
    }

    spec fn eval_affine(constant: int, coeffs: Seq<int>, x: Seq<int>, k: nat) -> int {
        constant + eval_linear(coeffs, x, k)
    }

    spec fn eval_partition_net(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        n_vars: nat,
    ) -> int
        decreases m,
    {
        if m == 0 {
            0
        } else {
            let prev = eval_partition_net(legs, p, x, (m - 1) as nat, n_vars);
            if legs[m - 1].partition == p {
                prev + eval_affine(
                    legs[m - 1].constant as int,
                    coeffs_to_int(legs[m - 1].coeffs@),
                    x,
                    n_vars,
                )
            } else {
                prev
            }
        }
    }

    spec fn partition_const_sum(legs: Seq<EffectLeg>, p: u64, m: nat) -> int
        decreases m,
    {
        if m == 0 {
            0
        } else {
            let prev = partition_const_sum(legs, p, (m - 1) as nat);
            if legs[m - 1].partition == p {
                prev + (legs[m - 1].constant as int)
            } else {
                prev
            }
        }
    }

    spec fn partition_col_sum(legs: Seq<EffectLeg>, p: u64, col: int, m: nat) -> int
        decreases m,
    {
        if m == 0 {
            0
        } else {
            let prev = partition_col_sum(legs, p, col, (m - 1) as nat);
            if legs[m - 1].partition == p {
                prev + (legs[m - 1].coeffs@[col] as int)
            } else {
                prev
            }
        }
    }

    spec fn combined_partition_linear(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        k: nat,
    ) -> int
        decreases k,
    {
        if k == 0 {
            0
        } else {
            combined_partition_linear(legs, p, x, m, (k - 1) as nat)
                + partition_col_sum(legs, p, k - 1, m) * x[k - 1]
        }
    }

    spec fn pair_may_alias(a: EffectLeg, b: EffectLeg) -> bool {
        a.binding_id == b.binding_id
            || (!a.is_produced && !b.is_produced && a.alias_group == b.alias_group)
    }

    spec fn legs_alias_free(legs: Seq<EffectLeg>) -> bool {
        forall|i: int, j: int|
            0 <= i < j < legs.len() ==> !pair_may_alias(legs[i], legs[j])
    }

    spec fn legs_well_formed(legs: Seq<EffectLeg>, n_vars: nat) -> bool {
        legs.len() > 0
            && forall|i: int| 0 <= i < legs.len() ==> (#[trigger] legs[i].coeffs@).len() == n_vars
    }

    spec fn partition_is_balanced(legs: Seq<EffectLeg>, p: u64, n_vars: nat) -> bool {
        partition_const_sum(legs, p, legs.len()) == 0
            && forall|j: int|
                0 <= j < n_vars ==> partition_col_sum(legs, p, j, legs.len()) == 0
    }

    spec fn all_partitions_balanced(legs: Seq<EffectLeg>, n_vars: nat) -> bool {
        legs_well_formed(legs, n_vars)
            && legs_alias_free(legs)
            && forall|p: u64| #[trigger] partition_is_balanced(legs, p, n_vars)
    }

    spec fn in_i128(v: int) -> bool {
        i128::MIN as int <= v && v <= i128::MAX as int
    }

    spec fn const_prefix_fits(legs: Seq<EffectLeg>, p: u64, m: nat) -> bool {
        forall|k: nat| k <= m ==> in_i128(#[trigger] partition_const_sum(legs, p, k))
    }

    spec fn col_prefix_fits(legs: Seq<EffectLeg>, p: u64, col: int, m: nat) -> bool {
        forall|k: nat| k <= m ==> in_i128(#[trigger] partition_col_sum(legs, p, col, k))
    }

    spec fn all_sums_fit(legs: Seq<EffectLeg>, n_vars: nat) -> bool {
        forall|i: int| 0 <= i < legs.len() ==> (
            const_prefix_fits(legs, (#[trigger] legs[i]).partition, legs.len())
                && forall|j: int| 0 <= j < n_vars ==>
                    col_prefix_fits(legs, legs[i].partition, j, legs.len())
        )
    }

    proof fn lemma_zero_mul(a: int, b: int)
        by (nonlinear_arith)
        requires a == 0 || b == 0,
        ensures a * b == 0,
    {}

    proof fn lemma_add_mul_right(a: int, b: int, x: int)
        by (nonlinear_arith)
        ensures (a + b) * x == a * x + b * x,
    {}

    proof fn lemma_combined_step_match(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        k: nat,
    )
        requires
            0 < m <= legs.len(),
            legs[m - 1].partition == p,
            k <= legs[m - 1].coeffs@.len(),
            k <= x.len(),
        ensures
            combined_partition_linear(legs, p, x, m, k)
                == combined_partition_linear(legs, p, x, (m - 1) as nat, k)
                    + eval_linear(coeffs_to_int(legs[m - 1].coeffs@), x, k),
        decreases k,
    {
        if k > 0 {
            lemma_combined_step_match(legs, p, x, m, (k - 1) as nat);
            let prev_col = partition_col_sum(legs, p, k - 1, (m - 1) as nat);
            let c = legs[m - 1].coeffs@[k - 1] as int;
            lemma_add_mul_right(prev_col, c, x[k - 1]);
            assert(coeffs_to_int(legs[m - 1].coeffs@)[k - 1] == c);
        }
    }

    proof fn lemma_combined_step_skip(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        k: nat,
    )
        requires
            0 < m <= legs.len(),
            legs[m - 1].partition != p,
            k <= x.len(),
        ensures
            combined_partition_linear(legs, p, x, m, k)
                == combined_partition_linear(legs, p, x, (m - 1) as nat, k),
        decreases k,
    {
        if k > 0 {
            lemma_combined_step_skip(legs, p, x, m, (k - 1) as nat);
        }
    }

    proof fn lemma_combined_at_zero(legs: Seq<EffectLeg>, p: u64, x: Seq<int>, k: nat)
        ensures
            combined_partition_linear(legs, p, x, 0, k) == 0,
        decreases k,
    {
        if k > 0 {
            lemma_combined_at_zero(legs, p, x, (k - 1) as nat);
            lemma_zero_mul(0, x[k - 1]);
        }
    }

    proof fn lemma_net_equals_const_plus_combined(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        n_vars: nat,
    )
        requires
            m <= legs.len(),
            forall|i: int| 0 <= i < legs.len() ==> (#[trigger] legs[i].coeffs@).len() == n_vars,
            x.len() == n_vars,
        ensures
            eval_partition_net(legs, p, x, m, n_vars)
                == partition_const_sum(legs, p, m)
                    + combined_partition_linear(legs, p, x, m, n_vars),
        decreases m,
    {
        if m == 0 {
            lemma_combined_at_zero(legs, p, x, n_vars);
        } else {
            lemma_net_equals_const_plus_combined(legs, p, x, (m - 1) as nat, n_vars);
            if legs[m - 1].partition == p {
                lemma_combined_step_match(legs, p, x, m, n_vars);
            } else {
                lemma_combined_step_skip(legs, p, x, m, n_vars);
            }
        }
    }

    proof fn lemma_combined_zero_when_cols_zero(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        m: nat,
        k: nat,
    )
        requires
            k <= x.len(),
            forall|j: int| 0 <= j < k ==> partition_col_sum(legs, p, j, m) == 0,
        ensures
            combined_partition_linear(legs, p, x, m, k) == 0,
        decreases k,
    {
        if k > 0 {
            lemma_combined_zero_when_cols_zero(legs, p, x, m, (k - 1) as nat);
            lemma_zero_mul(partition_col_sum(legs, p, k - 1, m), x[k - 1]);
        }
    }

    proof fn lemma_combined_at_basis(
        legs: Seq<EffectLeg>,
        p: u64,
        col: int,
        m: nat,
        k: nat,
        n_vars: nat,
    )
        requires
            0 <= col < n_vars,
            k <= n_vars,
        ensures
            combined_partition_linear(
                legs,
                p,
                Seq::new(n_vars, |j: int| if j == col { 1int } else { 0int }),
                m,
                k,
            ) == if col < k { partition_col_sum(legs, p, col, m) } else { 0 },
        decreases k,
    {
        let basis = Seq::new(n_vars, |j: int| if j == col { 1int } else { 0int });
        if k > 0 {
            lemma_combined_at_basis(legs, p, col, m, (k - 1) as nat, n_vars);
            if k - 1 == col {
                let s = partition_col_sum(legs, p, col, m);
                assert(basis[k - 1] == 1int);
                assert(partition_col_sum(legs, p, k - 1, m) == s);
                assert(s * 1int == s) by (nonlinear_arith);
            } else {
                assert(basis[k - 1] == 0int);
                lemma_zero_mul(partition_col_sum(legs, p, k - 1, m), 0int);
            }
        }
    }

    proof fn lemma_combined_at_zero_vec(
        legs: Seq<EffectLeg>,
        p: u64,
        m: nat,
        k: nat,
        n_vars: nat,
    )
        requires
            k <= n_vars,
        ensures
            combined_partition_linear(
                legs,
                p,
                Seq::new(n_vars, |_j: int| 0int),
                m,
                k,
            ) == 0,
        decreases k,
    {
        let zeros = Seq::new(n_vars, |_j: int| 0int);
        if k > 0 {
            lemma_combined_at_zero_vec(legs, p, m, (k - 1) as nat, n_vars);
            assert(zeros[k - 1] == 0int);
            lemma_zero_mul(partition_col_sum(legs, p, k - 1, m), 0int);
        }
    }

    proof fn lemma_absent_partition_const_zero(legs: Seq<EffectLeg>, p: u64, m: nat)
        requires
            m <= legs.len(),
            forall|i: int| 0 <= i < m ==> (#[trigger] legs[i]).partition != p,
        ensures
            partition_const_sum(legs, p, m) == 0,
        decreases m,
    {
        if m > 0 {
            lemma_absent_partition_const_zero(legs, p, (m - 1) as nat);
        }
    }

    proof fn lemma_absent_partition_col_zero(legs: Seq<EffectLeg>, p: u64, col: int, m: nat)
        requires
            m <= legs.len(),
            forall|i: int| 0 <= i < m ==> (#[trigger] legs[i]).partition != p,
        ensures
            partition_col_sum(legs, p, col, m) == 0,
        decreases m,
    {
        if m > 0 {
            lemma_absent_partition_col_zero(legs, p, col, (m - 1) as nat);
        }
    }

    proof fn lemma_zero_residuals_imply_zero_net(
        legs: Seq<EffectLeg>,
        p: u64,
        x: Seq<int>,
        n_vars: nat,
    )
        requires
            legs_well_formed(legs, n_vars),
            partition_is_balanced(legs, p, n_vars),
            x.len() == n_vars,
        ensures
            eval_partition_net(legs, p, x, legs.len(), n_vars) == 0,
    {
        lemma_net_equals_const_plus_combined(legs, p, x, legs.len(), n_vars);
        lemma_combined_zero_when_cols_zero(legs, p, x, legs.len(), n_vars);
    }

    proof fn lemma_nonzero_const_witnesses_imbalance(
        legs: Seq<EffectLeg>,
        p: u64,
        n_vars: nat,
    )
        requires
            legs_well_formed(legs, n_vars),
            partition_const_sum(legs, p, legs.len()) != 0,
        ensures
            exists|x: Seq<int>|
                #![trigger eval_partition_net(legs, p, x, legs.len(), n_vars)]
                x.len() == n_vars && eval_partition_net(legs, p, x, legs.len(), n_vars) != 0,
    {
        let zeros = Seq::new(n_vars, |_j: int| 0int);
        lemma_net_equals_const_plus_combined(legs, p, zeros, legs.len(), n_vars);
        lemma_combined_at_zero_vec(legs, p, legs.len(), n_vars, n_vars);
        assert(zeros.len() == n_vars);
        assert(eval_partition_net(legs, p, zeros, legs.len(), n_vars) != 0);
    }

    proof fn lemma_nonzero_col_witnesses_imbalance(
        legs: Seq<EffectLeg>,
        p: u64,
        col: int,
        n_vars: nat,
    )
        requires
            legs_well_formed(legs, n_vars),
            partition_const_sum(legs, p, legs.len()) == 0,
            0 <= col < n_vars,
            partition_col_sum(legs, p, col, legs.len()) != 0,
        ensures
            exists|x: Seq<int>|
                #![trigger eval_partition_net(legs, p, x, legs.len(), n_vars)]
                x.len() == n_vars && eval_partition_net(legs, p, x, legs.len(), n_vars) != 0,
    {
        let basis = Seq::new(n_vars, |j: int| if j == col { 1int } else { 0int });
        lemma_net_equals_const_plus_combined(legs, p, basis, legs.len(), n_vars);
        lemma_combined_at_basis(legs, p, col, legs.len(), n_vars, n_vars);
        assert(basis.len() == n_vars);
        assert(eval_partition_net(legs, p, basis, legs.len(), n_vars) != 0);
    }

    proof fn lemma_cross_partition_isolation(
        legs: Seq<EffectLeg>,
        extra: EffectLeg,
        p1: u64,
        p2: u64,
        x: Seq<int>,
        n_vars: nat,
    )
        requires
            p1 != p2,
            extra.partition == p2,
            extra.coeffs@.len() == n_vars,
            x.len() == n_vars,
        ensures
            eval_partition_net(legs.push(extra), p1, x, (legs.len() + 1) as nat, n_vars)
                == eval_partition_net(legs, p1, x, legs.len(), n_vars),
    {
        lemma_push_prefix_net_equal(legs, extra, p1, x, legs.len(), n_vars);
    }

    proof fn lemma_all_present_balanced_implies_all_balanced(
        legs: Seq<EffectLeg>,
        n_vars: nat,
    )
        requires
            legs_well_formed(legs, n_vars),
            forall|i: int|
                0 <= i < legs.len() ==> partition_is_balanced(
                    legs,
                    (#[trigger] legs[i]).partition,
                    n_vars,
                ),
        ensures
            forall|p: u64| #[trigger] partition_is_balanced(legs, p, n_vars),
            forall|p: u64, x: Seq<int>|
                x.len() == n_vars ==> eval_partition_net(legs, p, x, legs.len(), n_vars) == 0,
    {
        assert forall|p: u64| #[trigger] partition_is_balanced(legs, p, n_vars) by {
            if exists|i: int| 0 <= i < legs.len() && (#[trigger] legs[i]).partition == p {
                let i = choose|i: int| 0 <= i < legs.len() && (#[trigger] legs[i]).partition == p;
                assert(partition_is_balanced(legs, legs[i].partition, n_vars));
            } else {
                lemma_absent_partition_const_zero(legs, p, legs.len());
                assert forall|j: int| 0 <= j < n_vars implies
                    partition_col_sum(legs, p, j, legs.len()) == 0 by {
                    lemma_absent_partition_col_zero(legs, p, j, legs.len());
                }
            }
        };
        assert forall|p: u64, x: Seq<int>| x.len() == n_vars implies
            eval_partition_net(legs, p, x, legs.len(), n_vars) == 0 by {
            lemma_zero_residuals_imply_zero_net(legs, p, x, n_vars);
        };
    }

    proof fn lemma_push_prefix_net_equal(
        legs: Seq<EffectLeg>,
        extra: EffectLeg,
        p1: u64,
        x: Seq<int>,
        m: nat,
        n_vars: nat,
    )
        requires
            m <= legs.len(),
        ensures
            eval_partition_net(legs.push(extra), p1, x, m, n_vars)
                == eval_partition_net(legs, p1, x, m, n_vars),
        decreases m,
    {
        if m > 0 {
            lemma_push_prefix_net_equal(legs, extra, p1, x, (m - 1) as nat, n_vars);
        }
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some((l, r)) => !legs_alias_free(legs@)
            && l < r
            && r < legs@.len()
            && pair_may_alias(legs@[l as int], legs@[r as int]),
        None => legs_alias_free(legs@),
    }
))]
pub(crate) fn find_alias_pair(legs: &[EffectLeg]) -> Option<(usize, usize)> {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= legs.len(),
            forall|a: int, b: int|
                0 <= a < i && a < b < legs.len() ==> !pair_may_alias(legs@[a], legs@[b]),
        decreases legs.len() - i,
    ))]
    while i < legs.len() {
        let mut j: usize = i.saturating_add(1_usize);
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= i < legs.len(),
                i < j <= legs.len(),
                forall|a: int, b: int|
                    0 <= a < i && a < b < legs.len() ==> !pair_may_alias(legs@[a], legs@[b]),
                forall|b: int|
                    i < b < j ==> !pair_may_alias(legs@[i as int], #[trigger] legs@[b]),
            decreases legs.len() - j,
        ))]
        while j < legs.len() {
            if let (Some(left), Some(right)) = (legs.get(i), legs.get(j)) {
                let aliased = left.binding_id == right.binding_id
                    || (!left.is_produced
                        && !right.is_produced
                        && left.alias_group == right.alias_group);
                if aliased {
                    #[cfg(verus_keep_ghost)]
                    proof! {
                        assert(pair_may_alias(legs@[i as int], legs@[j as int]));
                    }
                    return Some((i, j));
                }
            }
            j = j.saturating_add(1_usize);
        }
        i = i.saturating_add(1_usize);
    }
    None
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(s) => s as int == partition_const_sum(legs@, partition, legs@.len())
            && const_prefix_fits(legs@, partition, legs@.len()),
        None => !const_prefix_fits(legs@, partition, legs@.len()),
    }
))]
pub(crate) fn sum_partition_const(legs: &[EffectLeg], partition: u64) -> Option<i128> {
    let mut acc: i128 = 0_i128;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= legs.len(),
            acc as int == partition_const_sum(legs@, partition, i as nat),
            const_prefix_fits(legs@, partition, i as nat),
        decreases legs.len() - i,
    ))]
    while i < legs.len() {
        match legs.get(i) {
            Some(leg) if leg.partition == partition => {
                let Some(next) = acc.checked_add(leg.constant) else {
                    #[cfg(verus_keep_ghost)]
                    proof! {
                        assert(!in_i128(partition_const_sum(legs@, partition, (i + 1) as nat)));
                    }
                    return None;
                };
                acc = next;
            }
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    Some(acc)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        legs_well_formed(legs@, n_vars as nat),
        col < n_vars,
    ensures
        match result {
            Some(s) => s as int == partition_col_sum(legs@, partition, col as int, legs@.len())
                && col_prefix_fits(legs@, partition, col as int, legs@.len()),
            None => !col_prefix_fits(legs@, partition, col as int, legs@.len()),
        }
))]
pub(crate) fn sum_partition_col(
    legs: &[EffectLeg],
    partition: u64,
    col: usize,
    n_vars: usize,
) -> Option<i128> {
    let _ = n_vars;
    let mut acc: i128 = 0_i128;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= legs.len(),
            legs_well_formed(legs@, n_vars as nat),
            col < n_vars,
            acc as int == partition_col_sum(legs@, partition, col as int, i as nat),
            col_prefix_fits(legs@, partition, col as int, i as nat),
        decreases legs.len() - i,
    ))]
    while i < legs.len() {
        match legs.get(i) {
            Some(leg) if leg.partition == partition => {
                if let Some(&coeff) = leg.coeffs.get(col) {
                    let Some(next) = acc.checked_add(coeff) else {
                        #[cfg(verus_keep_ghost)]
                        proof! {
                            assert(!in_i128(partition_col_sum(legs@, partition, col as int, (i + 1) as nat)));
                        }
                        return None;
                    };
                    acc = next;
                }
            }
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    Some(acc)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Empty) <==> legs@.len() == 0,
    result matches BalanceVerdict::Balanced(witness) ==> (
        all_partitions_balanced(legs@, n_vars as nat)
            && witness.leg_count == legs@.len()
            && witness.var_count == n_vars
            && forall|p: u64, x: Seq<int>|
                x.len() == n_vars ==> eval_partition_net(legs@, p, x, legs@.len(), n_vars as nat) == 0
    ),
    result matches BalanceVerdict::Aliased { left_index, right_index } ==> (
        !legs_alias_free(legs@)
            && left_index < right_index
            && right_index < legs@.len()
            && pair_may_alias(legs@[left_index as int], legs@[right_index as int])
    ),
    result matches BalanceVerdict::Unbalanced { partition } ==> (
        legs_well_formed(legs@, n_vars as nat)
            && !partition_is_balanced(legs@, partition, n_vars as nat)
            && exists|x: Seq<int>|
                #![trigger eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat)]
                x.len() == n_vars
                    && eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat) != 0
    ),
    (all_partitions_balanced(legs@, n_vars as nat) && all_sums_fit(legs@, n_vars as nat))
        ==> (result is Balanced),
))]
pub(crate) fn verify_action_balance(legs: &[EffectLeg], n_vars: usize) -> BalanceVerdict {
    if legs.is_empty() {
        return BalanceVerdict::Empty;
    }
    let mut k: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= k <= legs.len(),
            legs.len() > 0,
            forall|i: int| 0 <= i < k ==> (#[trigger] legs@[i].coeffs@).len() == n_vars,
        decreases legs.len() - k,
    ))]
    while k < legs.len() {
        if !matches!(legs.get(k), Some(leg) if leg.coeffs.len() == n_vars) {
            return BalanceVerdict::Malformed;
        }
        k = k.saturating_add(1_usize);
    }
    if let Some((left_index, right_index)) = find_alias_pair(legs) {
        return BalanceVerdict::Aliased {
            left_index,
            right_index,
        };
    }
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= idx <= legs.len(),
            legs_well_formed(legs@, n_vars as nat),
            legs_alias_free(legs@),
            forall|i: int| 0 <= i < idx ==>
                partition_is_balanced(legs@, (#[trigger] legs@[i]).partition, n_vars as nat),
        decreases legs.len() - idx,
    ))]
    while idx < legs.len() {
        let Some(leg) = legs.get(idx) else {
            return BalanceVerdict::Malformed;
        };
        let partition = leg.partition;
        let Some(const_sum) = sum_partition_const(legs, partition) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(legs@[idx as int].partition == partition && !all_sums_fit(legs@, n_vars as nat));
            }
            return BalanceVerdict::Overflow;
        };
        if const_sum != 0_i128 {
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_nonzero_const_witnesses_imbalance(legs@, partition, n_vars as nat);
                assert(!partition_is_balanced(legs@, partition, n_vars as nat));
                let x = choose|x: Seq<int>| #![trigger eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat)] x.len() == n_vars as nat && eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat) != 0;
                assert(x.len() == n_vars && eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat) != 0);
            }
            return BalanceVerdict::Unbalanced { partition };
        }
        let mut col: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= idx < legs.len(),
                partition == legs@[idx as int].partition,
                0 <= col <= n_vars,
                legs_well_formed(legs@, n_vars as nat),
                legs_alias_free(legs@),
                partition_const_sum(legs@, partition, legs@.len()) == 0,
                forall|j: int| 0 <= j < col ==>
                    partition_col_sum(legs@, partition, j, legs@.len()) == 0,
            decreases n_vars - col,
        ))]
        while col < n_vars {
            let Some(col_sum) = sum_partition_col(legs, partition, col, n_vars) else {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(legs@[idx as int].partition == partition && !all_sums_fit(legs@, n_vars as nat));
                }
                return BalanceVerdict::Overflow;
            };
            if col_sum != 0_i128 {
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_nonzero_col_witnesses_imbalance(legs@, partition, col as int, n_vars as nat);
                    assert(!partition_is_balanced(legs@, partition, n_vars as nat));
                    let x = choose|x: Seq<int>| #![trigger eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat)] x.len() == n_vars as nat && eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat) != 0;
                    assert(x.len() == n_vars && eval_partition_net(legs@, partition, x, legs@.len(), n_vars as nat) != 0);
                }
                return BalanceVerdict::Unbalanced { partition };
            }
            col = col.saturating_add(1_usize);
        }
        idx = idx.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_all_present_balanced_implies_all_balanced(legs@, n_vars as nat);
    }
    BalanceVerdict::Balanced(VerifiedBalance {
        leg_count: legs.len(),
        var_count: n_vars,
    })
}
