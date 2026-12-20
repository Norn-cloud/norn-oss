#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct DigestWords {
    pub(crate) w0: u64,
    pub(crate) w1: u64,
    pub(crate) w2: u64,
    pub(crate) w3: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct BindingKey {
    pub(crate) goal: DigestWords,
    pub(crate) definition: DigestWords,
    pub(crate) frame_assumptions: DigestWords,
    pub(crate) semantics_version: u32,
    pub(crate) arithmetic_scale: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ShapeLimits {
    pub(crate) hypotheses: u64,
    pub(crate) variables: u64,
    pub(crate) multiplier_bytes: u64,
    pub(crate) cases: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct FarkasShape {
    pub(crate) hypotheses: u64,
    pub(crate) variables: u64,
    pub(crate) multipliers: u64,
    pub(crate) narrowest_row: u64,
    pub(crate) widest_row: u64,
    pub(crate) longest_multiplier: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ShapeVerdict {
    Within,
    Oversized,
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Evidence {
    Checked,
    Refused,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn same_digest(a: DigestWords, b: DigestWords) -> bool {
        a.w0 == b.w0 && a.w1 == b.w1 && a.w2 == b.w2 && a.w3 == b.w3
    }

    spec fn binding_spec(claimed: BindingKey, expected: BindingKey) -> bool {
        same_digest(claimed.goal, expected.goal)
            && same_digest(claimed.definition, expected.definition)
            && same_digest(claimed.frame_assumptions, expected.frame_assumptions)
            && claimed.semantics_version == expected.semantics_version
            && claimed.arithmetic_scale == expected.arithmetic_scale
    }

    spec fn farkas_shape_spec(shape: FarkasShape, limits: ShapeLimits) -> ShapeVerdict {
        if shape.hypotheses > limits.hypotheses
            || shape.multipliers > limits.hypotheses
            || shape.variables > limits.variables
            || shape.longest_multiplier > limits.multiplier_bytes
        {
            ShapeVerdict::Oversized
        } else if shape.multipliers != shape.hypotheses
            || shape.narrowest_row != shape.variables
            || shape.widest_row != shape.variables
        {
            ShapeVerdict::Malformed
        } else {
            ShapeVerdict::Within
        }
    }

    spec fn finite_shape_spec(cases: u64, domain: u64, limits: ShapeLimits) -> ShapeVerdict {
        if cases > limits.cases || domain > limits.cases {
            ShapeVerdict::Oversized
        } else if cases != domain {
            ShapeVerdict::Malformed
        } else {
            ShapeVerdict::Within
        }
    }

    spec fn is_checked(evidence: Evidence) -> bool { evidence == Evidence::Checked }

    spec fn is_within(verdict: ShapeVerdict) -> bool { verdict == ShapeVerdict::Within }

    proof fn substituted_certificate_rejected(claimed: BindingKey, expected: BindingKey)
        requires
            !same_digest(claimed.goal, expected.goal)
                || !same_digest(claimed.definition, expected.definition)
                || !same_digest(claimed.frame_assumptions, expected.frame_assumptions)
                || claimed.semantics_version != expected.semantics_version
                || claimed.arithmetic_scale != expected.arithmetic_scale,
        ensures
            !binding_spec(claimed, expected),
    {}

    proof fn within_shape_is_bounded(shape: FarkasShape, limits: ShapeLimits)
        requires
            is_within(farkas_shape_spec(shape, limits)),
        ensures
            shape.hypotheses <= limits.hypotheses,
            shape.variables <= limits.variables,
            shape.longest_multiplier <= limits.multiplier_bytes,
            shape.multipliers == shape.hypotheses,
            shape.narrowest_row == shape.variables,
            shape.widest_row == shape.variables,
    {}

    spec fn dot(a: Seq<int>, x: Seq<int>, n: nat) -> int
        decreases n,
    {
        if n == 0 { 0 } else { dot(a, x, (n - 1) as nat) + a[n - 1] * x[n - 1] }
    }

    spec fn column(m: Seq<int>, rows: Seq<Seq<int>>, k: nat, j: int) -> int
        decreases k,
    {
        if k == 0 { 0 } else { column(m, rows, (k - 1) as nat, j) + m[k - 1] * rows[k - 1][j] }
    }

    spec fn combined(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat) -> int
        decreases n,
    {
        if n == 0 { 0 } else { combined(m, rows, x, k, (n - 1) as nat) + column(m, rows, k, n - 1) * x[n - 1] }
    }

    spec fn weighted(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat) -> int
        decreases k,
    {
        if k == 0 { 0 } else { weighted(m, rows, x, (k - 1) as nat, n) + m[k - 1] * dot(rows[k - 1], x, n) }
    }

    spec fn all_hypotheses_hold(rows: Seq<Seq<int>>, x: Seq<int>, n: nat) -> bool {
        forall|i: int| 0 <= i < rows.len() ==> #[trigger] dot(rows[i], x, n) >= 0
    }

    proof fn lemma_mul_nonneg(a: int, b: int)
        by (nonlinear_arith)
        requires 0 <= a, 0 <= b,
        ensures 0 <= a * b,
    {}

    proof fn lemma_mul_neg_pos(a: int, b: int)
        by (nonlinear_arith)
        requires a < 0, 0 < b,
        ensures a * b < 0,
    {}

    proof fn lemma_zero_product(a: int, b: int)
        by (nonlinear_arith)
        requires a == 0 || b == 0,
        ensures a * b == 0,
    {}

    proof fn lemma_distribute(col_k: int, c: int, mk: int, r: int, xv: int, dn: int, d: int)
        by (nonlinear_arith)
        requires col_k == c + mk * r, dn == d + r * xv,
        ensures col_k * xv == c * xv + mk * (r * xv), mk * dn == mk * d + mk * (r * xv),
    {}

    proof fn lemma_combined_at_zero(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, n: nat)
        ensures combined(m, rows, x, 0, n) == 0,
        decreases n,
    {
        if n > 0 {
            lemma_combined_at_zero(m, rows, x, (n - 1) as nat);
            lemma_zero_product(column(m, rows, 0, n - 1), x[n - 1]);
        }
    }

    proof fn lemma_combined_step(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat)
        requires k > 0,
        ensures
            combined(m, rows, x, k, n)
                == combined(m, rows, x, (k - 1) as nat, n) + m[k - 1] * dot(rows[k - 1], x, n),
        decreases n,
    {
        if n == 0 {
            lemma_zero_product(m[k - 1], dot(rows[k - 1], x, n));
        } else {
            lemma_combined_step(m, rows, x, k, (n - 1) as nat);
            lemma_distribute(
                column(m, rows, k, n - 1),
                column(m, rows, (k - 1) as nat, n - 1),
                m[k - 1],
                rows[k - 1][n - 1],
                x[n - 1],
                dot(rows[k - 1], x, n),
                dot(rows[k - 1], x, (n - 1) as nat),
            );
        }
    }

    proof fn lemma_weighted_is_combined(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat)
        ensures weighted(m, rows, x, k, n) == combined(m, rows, x, k, n),
        decreases k,
    {
        if k == 0 {
            lemma_combined_at_zero(m, rows, x, n);
        } else {
            lemma_weighted_is_combined(m, rows, x, (k - 1) as nat, n);
            lemma_combined_step(m, rows, x, k, n);
        }
    }

    proof fn lemma_weighted_nonneg(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat)
        requires
            k <= m.len(),
            k <= rows.len(),
            forall|i: int| 0 <= i < k ==> m[i] >= 0,
            forall|i: int| 0 <= i < k ==> #[trigger] dot(rows[i], x, n) >= 0,
        ensures weighted(m, rows, x, k, n) >= 0,
        decreases k,
    {
        if k > 0 {
            lemma_weighted_nonneg(m, rows, x, (k - 1) as nat, n);
            lemma_mul_nonneg(m[k - 1], dot(rows[k - 1], x, n));
        }
    }

    proof fn lemma_zero_prefix(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, p: nat)
        requires forall|j: int| 0 <= j < p ==> column(m, rows, k, j) == 0,
        ensures combined(m, rows, x, k, p) == 0,
        decreases p,
    {
        if p > 0 {
            lemma_zero_prefix(m, rows, x, k, (p - 1) as nat);
            lemma_zero_product(column(m, rows, k, p - 1), x[p - 1]);
        }
    }

    proof fn farkas_certificate_refutes(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, n: nat)
        requires
            m.len() == rows.len(),
            n > 0,
            x.len() == n,
            x[n - 1] > 0,
            forall|i: int| 0 <= i < rows.len() ==> #[trigger] rows[i].len() == n,
            forall|i: int| 0 <= i < m.len() ==> m[i] >= 0,
            forall|j: int| 0 <= j < n - 1 ==> column(m, rows, m.len(), j) == 0,
            column(m, rows, m.len(), n - 1) < 0,
        ensures
            !all_hypotheses_hold(rows, x, n),
    {
        let k = m.len();
        lemma_weighted_is_combined(m, rows, x, k, n);
        lemma_zero_prefix(m, rows, x, k, (n - 1) as nat);
        lemma_mul_neg_pos(column(m, rows, k, n - 1), x[n - 1]);
        if all_hypotheses_hold(rows, x, n) {
            lemma_weighted_nonneg(m, rows, x, k, n);
            assert(false);
        }
    }

    spec fn fits_i128(v: int) -> bool {
        i128::MIN as int <= v && v <= i128::MAX as int
    }

    spec fn rows_view(rows: Seq<Vec<i128>>) -> Seq<Seq<i128>> {
        Seq::new(rows.len(), |i: int| rows[i]@)
    }

    spec fn seq_i128_to_int(s: Seq<i128>) -> Seq<int> {
        Seq::new(s.len(), |i: int| s[i] as int)
    }

    spec fn matrix_i128_to_int(rows: Seq<Seq<i128>>) -> Seq<Seq<int>> {
        Seq::new(rows.len(), |i: int| seq_i128_to_int(rows[i]))
    }

    spec fn weighted_sum(m: Seq<int>, v: Seq<int>, k: nat) -> int
        decreases k,
    {
        if k == 0 { 0 } else { weighted_sum(m, v, (k - 1) as nat) + m[k - 1] * v[k - 1] }
    }

    spec fn weighted_sum_fits(m: Seq<i128>, v: Seq<i128>, k: nat) -> bool
        decreases k,
    {
        if k == 0 {
            true
        } else {
            weighted_sum_fits(m, v, (k - 1) as nat)
                && fits_i128((m[k - 1] as int) * (v[k - 1] as int))
                && fits_i128(weighted_sum(seq_i128_to_int(m), seq_i128_to_int(v), k))
        }
    }

    spec fn column_sum_fits(m: Seq<i128>, rows: Seq<Seq<i128>>, k: nat, j: int) -> bool
        decreases k,
    {
        if k == 0 {
            true
        } else {
            column_sum_fits(m, rows, (k - 1) as nat, j)
                && fits_i128((m[k - 1] as int) * (rows[k - 1][j] as int))
                && fits_i128(column(seq_i128_to_int(m), matrix_i128_to_int(rows), k, j))
        }
    }

    spec fn uniform_matrix(rows: Seq<Seq<i128>>, cols: nat) -> bool {
        forall|i: int| 0 <= i < rows.len() ==> (#[trigger] rows[i]).len() == cols
    }

    spec fn multipliers_nonneg(multipliers: Seq<i128>) -> bool {
        forall|i: int| 0 <= i < multipliers.len() ==> #[trigger] multipliers[i] >= 0
    }

    spec fn farkas_matrix_valid(
        rows: Seq<Seq<i128>>,
        rhs: Seq<i128>,
        multipliers: Seq<i128>,
    ) -> bool {
        rows.len() > 0
            && rows.len() == rhs.len()
            && rows.len() == multipliers.len()
            && uniform_matrix(rows, rows[0].len())
            && multipliers_nonneg(multipliers)
            && (forall|j: int| 0 <= j < rows[0].len() ==>
                column(seq_i128_to_int(multipliers), matrix_i128_to_int(rows), rows.len(), j) == 0)
            && weighted_sum(seq_i128_to_int(multipliers), seq_i128_to_int(rhs), rows.len()) < 0
    }

    spec fn farkas_matrix_no_overflow(
        rows: Seq<Seq<i128>>,
        rhs: Seq<i128>,
        multipliers: Seq<i128>,
    ) -> bool {
        rows.len() > 0
            && rows.len() == rhs.len()
            && rows.len() == multipliers.len()
            && uniform_matrix(rows, rows[0].len())
            && (forall|j: int| 0 <= j < rows[0].len() ==>
                column_sum_fits(multipliers, rows, rows.len(), j))
            && weighted_sum_fits(multipliers, rhs, rows.len())
    }

    spec fn all_le_constraints_hold(
        rows: Seq<Seq<int>>,
        rhs: Seq<int>,
        x: Seq<int>,
        cols: nat,
    ) -> bool {
        forall|i: int| 0 <= i < rows.len() ==> #[trigger] dot(rows[i], x, cols) <= rhs[i]
    }

    spec fn all_ge_constraints_hold(
        rows: Seq<Seq<int>>,
        rhs: Seq<int>,
        x: Seq<int>,
        cols: nat,
    ) -> bool {
        forall|i: int| 0 <= i < rows.len() ==> #[trigger] dot(rows[i], x, cols) + rhs[i] >= 0
    }

    proof fn lemma_weighted_sum_fits_prefix(m: Seq<i128>, v: Seq<i128>, k: nat, n: nat)
        requires
            k <= n,
            weighted_sum_fits(m, v, n),
        ensures
            weighted_sum_fits(m, v, k),
        decreases n,
    {
        if k < n {
            lemma_weighted_sum_fits_prefix(m, v, k, (n - 1) as nat);
        }
    }

    proof fn lemma_column_sum_fits_prefix(m: Seq<i128>, rows: Seq<Seq<i128>>, k: nat, n: nat, j: int)
        requires
            k <= n,
            column_sum_fits(m, rows, n, j),
        ensures
            column_sum_fits(m, rows, k, j),
        decreases n,
    {
        if k < n {
            lemma_column_sum_fits_prefix(m, rows, k, (n - 1) as nat, j);
        }
    }

    proof fn lemma_dot_push(a: Seq<int>, b: int, x: Seq<int>, y: int, n: nat)
        requires
            n <= a.len(),
            n <= x.len(),
        ensures
            dot(a.push(b), x.push(y), n) == dot(a, x, n),
        decreases n,
    {
        if n > 0 {
            lemma_dot_push(a, b, x, y, (n - 1) as nat);
            assert(a.push(b)[n - 1] == a[n - 1]);
            assert(x.push(y)[n - 1] == x[n - 1]);
        }
    }

    proof fn lemma_dot_neg(a: Seq<int>, x: Seq<int>, n: nat)
        requires
            n <= x.len(),
        ensures
            dot(a, Seq::new(x.len(), |j: int| -x[j]), n) == -dot(a, x, n),
        decreases n,
    {
        let neg_x = Seq::new(x.len(), |j: int| -x[j]);
        if n > 0 {
            lemma_dot_neg(a, x, (n - 1) as nat);
            assert(neg_x[n - 1] == -x[n - 1]);
            assert(a[n - 1] * (-x[n - 1]) == -(a[n - 1] * x[n - 1])) by (nonlinear_arith);
        }
    }

    proof fn lemma_column_augmented(
        m: Seq<int>,
        mat: Seq<Seq<int>>,
        rhs: Seq<int>,
        aug: Seq<Seq<int>>,
        k: nat,
        cols: nat,
        j: int,
    )
        requires
            k <= mat.len(),
            mat.len() == rhs.len(),
            aug.len() == mat.len(),
            0 <= j < cols,
            forall|i: int| 0 <= i < mat.len() ==> (#[trigger] mat[i]).len() == cols,
            forall|i: int| 0 <= i < mat.len() ==> #[trigger] aug[i] == mat[i].push(rhs[i]),
        ensures
            column(m, aug, k, j) == column(m, mat, k, j),
        decreases k,
    {
        if k > 0 {
            lemma_column_augmented(m, mat, rhs, aug, (k - 1) as nat, cols, j);
            assert(aug[k - 1] == mat[k - 1].push(rhs[k - 1]));
            assert(aug[k - 1][j] == mat[k - 1][j]);
        }
    }

    proof fn lemma_column_augmented_rhs(
        m: Seq<int>,
        mat: Seq<Seq<int>>,
        rhs: Seq<int>,
        aug: Seq<Seq<int>>,
        k: nat,
        cols: nat,
    )
        requires
            k <= mat.len(),
            mat.len() == rhs.len(),
            aug.len() == mat.len(),
            forall|i: int| 0 <= i < mat.len() ==> (#[trigger] mat[i]).len() == cols,
            forall|i: int| 0 <= i < mat.len() ==> #[trigger] aug[i] == mat[i].push(rhs[i]),
        ensures
            column(m, aug, k, cols as int) == weighted_sum(m, rhs, k),
        decreases k,
    {
        if k > 0 {
            lemma_column_augmented_rhs(m, mat, rhs, aug, (k - 1) as nat, cols);
            assert(aug[k - 1] == mat[k - 1].push(rhs[k - 1]));
            assert(aug[k - 1][cols as int] == rhs[k - 1]);
        }
    }

    proof fn lemma_farkas_matrix_refutes_ge(
        rows: Seq<Seq<i128>>,
        rhs: Seq<i128>,
        multipliers: Seq<i128>,
        x: Seq<int>,
    )
        requires
            farkas_matrix_valid(rows, rhs, multipliers),
            x.len() == rows[0].len(),
        ensures
            !all_ge_constraints_hold(
                matrix_i128_to_int(rows),
                seq_i128_to_int(rhs),
                x,
                rows[0].len(),
            ),
    {
        let m = seq_i128_to_int(multipliers);
        let mat = matrix_i128_to_int(rows);
        let b = seq_i128_to_int(rhs);
        let cols = rows[0].len();
        let n = (cols + 1) as nat;
        let aug = Seq::new(rows.len(), |i: int| mat[i].push(b[i]));
        let x_aug = x.push(1int);
        assert(m.len() == aug.len());
        assert(x_aug.len() == n);
        assert(x_aug[n - 1] == 1int);
        assert forall|i: int| 0 <= i < mat.len() implies (#[trigger] mat[i]).len() == cols by {
            assert(rows[i].len() == cols);
        }
        assert forall|i: int| 0 <= i < aug.len() implies #[trigger] aug[i].len() == n by {
            assert(aug[i] == mat[i].push(b[i]));
        }
        assert forall|i: int| 0 <= i < m.len() implies m[i] >= 0 by {
            assert(multipliers[i] >= 0);
        }
        assert forall|j: int| 0 <= j < n - 1 implies column(m, aug, m.len(), j) == 0 by {
            lemma_column_augmented(m, mat, b, aug, m.len(), cols, j);
        }
        lemma_column_augmented_rhs(m, mat, b, aug, m.len(), cols);
        assert(column(m, aug, m.len(), n - 1) < 0);
        farkas_certificate_refutes(m, aug, x_aug, n);
        if all_ge_constraints_hold(mat, b, x, cols) {
            assert forall|i: int| 0 <= i < aug.len() implies #[trigger] dot(aug[i], x_aug, n) >= 0 by {
                assert(aug[i] == mat[i].push(b[i]));
                lemma_dot_push(mat[i], b[i], x, 1int, cols);
                assert(aug[i][cols as int] == b[i]);
                assert(x_aug[cols as int] == 1int);
                assert(dot(aug[i], x_aug, n) == dot(mat[i], x, cols) + b[i] * 1int);
                assert(dot(mat[i], x, cols) + b[i] >= 0);
            }
            assert(all_hypotheses_hold(aug, x_aug, n));
            assert(false);
        }
    }

    proof fn verify_farkas_matrix_implies_unsat(
        rows: Seq<Seq<i128>>,
        rhs: Seq<i128>,
        multipliers: Seq<i128>,
        x: Seq<int>,
    )
        requires
            farkas_matrix_valid(rows, rhs, multipliers),
            x.len() == rows[0].len(),
        ensures
            !all_le_constraints_hold(
                matrix_i128_to_int(rows),
                seq_i128_to_int(rhs),
                x,
                rows[0].len(),
            ),
            !all_ge_constraints_hold(
                matrix_i128_to_int(rows),
                seq_i128_to_int(rhs),
                x,
                rows[0].len(),
            ),
    {
        let mat = matrix_i128_to_int(rows);
        let b = seq_i128_to_int(rhs);
        let cols = rows[0].len();
        lemma_farkas_matrix_refutes_ge(rows, rhs, multipliers, x);
        let neg_x = Seq::new(cols, |j: int| -x[j]);
        lemma_farkas_matrix_refutes_ge(rows, rhs, multipliers, neg_x);
        if all_le_constraints_hold(mat, b, x, cols) {
            assert forall|i: int| 0 <= i < mat.len()
                implies #[trigger] dot(mat[i], neg_x, cols) + b[i] >= 0 by {
                lemma_dot_neg(mat[i], x, cols);
                assert(dot(mat[i], x, cols) <= b[i]);
            }
            assert(all_ge_constraints_hold(mat, b, neg_x, cols));
            assert(false);
        }
    }

    proof fn lemma_farkas_matrix_soundness(
        rows: Seq<Seq<i128>>,
        rhs: Seq<i128>,
        multipliers: Seq<i128>,
    )
        ensures
            farkas_matrix_valid(rows, rhs, multipliers) ==> (
                forall|x: Seq<int>| x.len() == rows[0].len() ==>
                    !(#[trigger] all_le_constraints_hold(
                        matrix_i128_to_int(rows),
                        seq_i128_to_int(rhs),
                        x,
                        rows[0].len(),
                    ))
            ),
            farkas_matrix_valid(rows, rhs, multipliers) ==> (
                forall|x: Seq<int>| x.len() == rows[0].len() ==>
                    !(#[trigger] all_ge_constraints_hold(
                        matrix_i128_to_int(rows),
                        seq_i128_to_int(rhs),
                        x,
                        rows[0].len(),
                    ))
            ),
    {
        if farkas_matrix_valid(rows, rhs, multipliers) {
            assert forall|x: Seq<int>| x.len() == rows[0].len() implies
                !(#[trigger] all_le_constraints_hold(
                    matrix_i128_to_int(rows),
                    seq_i128_to_int(rhs),
                    x,
                    rows[0].len(),
                ))
            by {
                verify_farkas_matrix_implies_unsat(rows, rhs, multipliers, x);
            }
            assert forall|x: Seq<int>| x.len() == rows[0].len() implies
                !(#[trigger] all_ge_constraints_hold(
                    matrix_i128_to_int(rows),
                    seq_i128_to_int(rhs),
                    x,
                    rows[0].len(),
                ))
            by {
                verify_farkas_matrix_implies_unsat(rows, rhs, multipliers, x);
            }
        }
    }

    proof fn farkas_matrix_non_vacuous()
        ensures
            farkas_matrix_valid(
                seq![seq![1_i128], seq![-1_i128]],
                seq![0_i128, -1_i128],
                seq![1_i128, 1_i128],
            ),
            farkas_matrix_no_overflow(
                seq![seq![1_i128], seq![-1_i128]],
                seq![0_i128, -1_i128],
                seq![1_i128, 1_i128],
            ),
    {
        let rows = seq![seq![1_i128], seq![-1_i128]];
        let rhs = seq![0_i128, -1_i128];
        let multipliers = seq![1_i128, 1_i128];
        let m = seq_i128_to_int(multipliers);
        let mat = matrix_i128_to_int(rows);
        let b = seq_i128_to_int(rhs);
        assert(rows.len() == 2);
        assert(rows[0].len() == 1);
        assert(rows[1].len() == 1);
        assert(uniform_matrix(rows, 1));
        assert(multipliers_nonneg(multipliers));
        assert(m[0] == 1 && m[1] == 1);
        assert(mat[0][0] == 1 && mat[1][0] == -1);
        assert(b[0] == 0 && b[1] == -1);
        assert(m[0] * mat[0][0] == 1 && m[1] * mat[1][0] == -1) by (nonlinear_arith)
            requires m[0] == 1, m[1] == 1, mat[0][0] == 1, mat[1][0] == -1;
        assert(m[0] * b[0] == 0 && m[1] * b[1] == -1) by (nonlinear_arith)
            requires m[0] == 1, m[1] == 1, b[0] == 0, b[1] == -1;
        assert(column(m, mat, 0, 0) == 0);
        assert(column(m, mat, 1, 0) == 1);
        assert(column(m, mat, 2, 0) == 0);
        assert(weighted_sum(m, b, 0) == 0);
        assert(weighted_sum(m, b, 1) == 0);
        assert(weighted_sum(m, b, 2) == -1);
        assert(column_sum_fits(multipliers, rows, 0, 0));
        assert(column_sum_fits(multipliers, rows, 1, 0));
        assert(column_sum_fits(multipliers, rows, 2, 0));
        assert(weighted_sum_fits(multipliers, rhs, 0));
        assert(weighted_sum_fits(multipliers, rhs, 1));
        assert(weighted_sum_fits(multipliers, rhs, 2));
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == binding_spec(claimed, expected),
))]
pub(crate) const fn binding_matches(claimed: BindingKey, expected: BindingKey) -> bool {
    claimed.goal.w0 == expected.goal.w0
        && claimed.goal.w1 == expected.goal.w1
        && claimed.goal.w2 == expected.goal.w2
        && claimed.goal.w3 == expected.goal.w3
        && claimed.definition.w0 == expected.definition.w0
        && claimed.definition.w1 == expected.definition.w1
        && claimed.definition.w2 == expected.definition.w2
        && claimed.definition.w3 == expected.definition.w3
        && claimed.frame_assumptions.w0 == expected.frame_assumptions.w0
        && claimed.frame_assumptions.w1 == expected.frame_assumptions.w1
        && claimed.frame_assumptions.w2 == expected.frame_assumptions.w2
        && claimed.frame_assumptions.w3 == expected.frame_assumptions.w3
        && claimed.semantics_version == expected.semantics_version
        && claimed.arithmetic_scale == expected.arithmetic_scale
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == farkas_shape_spec(shape, limits),
))]
pub(crate) const fn classify_farkas_shape(shape: FarkasShape, limits: ShapeLimits) -> ShapeVerdict {
    if shape.hypotheses > limits.hypotheses
        || shape.multipliers > limits.hypotheses
        || shape.variables > limits.variables
        || shape.longest_multiplier > limits.multiplier_bytes
    {
        ShapeVerdict::Oversized
    } else if shape.multipliers != shape.hypotheses
        || shape.narrowest_row != shape.variables
        || shape.widest_row != shape.variables
    {
        ShapeVerdict::Malformed
    } else {
        ShapeVerdict::Within
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == finite_shape_spec(cases, domain, limits),
))]
pub(crate) const fn classify_finite_shape(
    cases: u64,
    domain: u64,
    limits: ShapeLimits,
) -> ShapeVerdict {
    if cases > limits.cases || domain > limits.cases {
        ShapeVerdict::Oversized
    } else if cases != domain {
        ShapeVerdict::Malformed
    } else {
        ShapeVerdict::Within
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r.is_some() <==> (values@.len() == multipliers@.len()
        && weighted_sum_fits(multipliers@, values@, values@.len())),
    r matches Some(total) ==> total as int
        == weighted_sum(seq_i128_to_int(multipliers@), seq_i128_to_int(values@), values@.len()),
))]
pub(crate) fn farkas_weighted_sum(values: &[i128], multipliers: &[i128]) -> Option<i128> {
    if values.len() != multipliers.len() {
        return None;
    }
    let mut acc: i128 = 0_i128;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            values@.len() == multipliers@.len(),
            i <= values@.len(),
            weighted_sum_fits(multipliers@, values@, i as nat),
            acc as int == weighted_sum(
                seq_i128_to_int(multipliers@),
                seq_i128_to_int(values@),
                i as nat,
            ),
        decreases values@.len() - i,
    ))]
    while i < values.len() {
        let &m = multipliers.get(i)?;
        let &v = values.get(i)?;
        let Some(product) = m.checked_mul(v) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                if weighted_sum_fits(multipliers@, values@, values@.len()) {
                    lemma_weighted_sum_fits_prefix(
                        multipliers@,
                        values@,
                        (i + 1) as nat,
                        values@.len(),
                    );
                    assert(false);
                }
            }
            return None;
        };
        let Some(next) = acc.checked_add(product) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                if weighted_sum_fits(multipliers@, values@, values@.len()) {
                    lemma_weighted_sum_fits_prefix(
                        multipliers@,
                        values@,
                        (i + 1) as nat,
                        values@.len(),
                    );
                    assert(false);
                }
            }
            return None;
        };
        acc = next;
        i = i.saturating_add(1_usize);
    }
    Some(acc)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r.is_some() <==> (rows@.len() == multipliers@.len()
        && (forall|i: int| 0 <= i < rows@.len() ==> (col as int) < (#[trigger] rows_view(rows@)[i]).len())
        && column_sum_fits(multipliers@, rows_view(rows@), rows@.len(), col as int)),
    r matches Some(total) ==> total as int
        == column(
            seq_i128_to_int(multipliers@),
            matrix_i128_to_int(rows_view(rows@)),
            rows@.len(),
            col as int,
        ),
))]
pub(crate) fn farkas_column_sum(
    rows: &[Vec<i128>],
    multipliers: &[i128],
    col: usize,
) -> Option<i128> {
    if rows.len() != multipliers.len() {
        return None;
    }
    let mut acc: i128 = 0_i128;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            rows@.len() == multipliers@.len(),
            i <= rows@.len(),
            forall|k: int| 0 <= k < i as int ==> (col as int) < (#[trigger] rows_view(rows@)[k]).len(),
            column_sum_fits(multipliers@, rows_view(rows@), i as nat, col as int),
            acc as int == column(
                seq_i128_to_int(multipliers@),
                matrix_i128_to_int(rows_view(rows@)),
                i as nat,
                col as int,
            ),
        decreases rows@.len() - i,
    ))]
    while i < rows.len() {
        let row = rows.get(i)?;
        let Some(&coeff) = row.get(col) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert((col as int) >= rows_view(rows@)[i as int].len());
            }
            return None;
        };
        let &m = multipliers.get(i)?;
        let Some(product) = m.checked_mul(coeff) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                if column_sum_fits(multipliers@, rows_view(rows@), rows@.len(), col as int) {
                    lemma_column_sum_fits_prefix(
                        multipliers@,
                        rows_view(rows@),
                        (i + 1) as nat,
                        rows@.len(),
                        col as int,
                    );
                    assert(false);
                }
            }
            return None;
        };
        let Some(next) = acc.checked_add(product) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                if column_sum_fits(multipliers@, rows_view(rows@), rows@.len(), col as int) {
                    lemma_column_sum_fits_prefix(
                        multipliers@,
                        rows_view(rows@),
                        (i + 1) as nat,
                        rows@.len(),
                        col as int,
                    );
                    assert(false);
                }
            }
            return None;
        };
        acc = next;
        i = i.saturating_add(1_usize);
    }
    Some(acc)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == multipliers_nonneg(multipliers@),
))]
fn all_multipliers_nonneg(multipliers: &[i128]) -> bool {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= multipliers@.len(),
            forall|k: int| 0 <= k < i as int ==> #[trigger] multipliers@[k] >= 0,
        decreases multipliers@.len() - i,
    ))]
    while i < multipliers.len() {
        let Some(&m) = multipliers.get(i) else {
            return false;
        };
        if m < 0_i128 {
            return false;
        }
        i = i.saturating_add(1_usize);
    }
    true
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == uniform_matrix(rows_view(rows@), cols as nat),
))]
fn uniform_row_widths(rows: &[Vec<i128>], cols: usize) -> bool {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= rows@.len(),
            forall|k: int| 0 <= k < i as int ==> (#[trigger] rows_view(rows@)[k]).len() == cols as nat,
        decreases rows@.len() - i,
    ))]
    while i < rows.len() {
        let Some(row) = rows.get(i) else {
            return false;
        };
        if row.len() != cols {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(rows_view(rows@)[i as int].len() != cols as nat);
            }
            return false;
        }
        i = i.saturating_add(1_usize);
    }
    true
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (farkas_matrix_valid(rows_view(rows@), rhs@, multipliers@)
        && farkas_matrix_no_overflow(rows_view(rows@), rhs@, multipliers@)),
    r ==> farkas_matrix_valid(rows_view(rows@), rhs@, multipliers@),
    r ==> (forall|x: Seq<int>| x.len() == rows_view(rows@)[0].len() ==>
        !(#[trigger] all_le_constraints_hold(
            matrix_i128_to_int(rows_view(rows@)),
            seq_i128_to_int(rhs@),
            x,
            rows_view(rows@)[0].len(),
        ))),
    r ==> (forall|x: Seq<int>| x.len() == rows_view(rows@)[0].len() ==>
        !(#[trigger] all_ge_constraints_hold(
            matrix_i128_to_int(rows_view(rows@)),
            seq_i128_to_int(rhs@),
            x,
            rows_view(rows@)[0].len(),
        ))),
))]
pub(crate) fn verify_farkas_matrix(rows: &[Vec<i128>], rhs: &[i128], multipliers: &[i128]) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_farkas_matrix_soundness(rows_view(rows@), rhs@, multipliers@);
    }
    let Some(first) = rows.first() else {
        return false;
    };
    if rows.len() != rhs.len() || rows.len() != multipliers.len() {
        return false;
    }
    let cols = first.len();
    if !uniform_row_widths(rows, cols) {
        return false;
    }
    if !all_multipliers_nonneg(multipliers) {
        return false;
    }
    let mut col: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            rows@.len() > 0,
            rows@.len() == rhs@.len(),
            rows@.len() == multipliers@.len(),
            cols as nat == rows_view(rows@)[0].len(),
            uniform_matrix(rows_view(rows@), cols as nat),
            col <= cols,
            forall|j: int| 0 <= j < col as int ==>
                #[trigger] column_sum_fits(multipliers@, rows_view(rows@), rows@.len(), j),
            forall|j: int| 0 <= j < col as int ==>
                #[trigger] column(
                    seq_i128_to_int(multipliers@),
                    matrix_i128_to_int(rows_view(rows@)),
                    rows@.len(),
                    j,
                ) == 0,
        decreases cols - col,
    ))]
    while col < cols {
        match farkas_column_sum(rows, multipliers, col) {
            Some(col_sum) => {
                if col_sum != 0_i128 {
                    return false;
                }
            }
            None => return false,
        }
        col = col.saturating_add(1_usize);
    }
    let Some(rhs_sum) = farkas_weighted_sum(rhs, multipliers) else {
        return false;
    };
    if rhs_sum >= 0_i128 {
        return false;
    }
    matches!(farkas_evidence(0_u64, 0_u64, rhs_sum), Evidence::Checked)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    is_checked(r) == (negative_multipliers == 0 && uncancelled_columns == 0 && constant_column < 0),
))]
pub(crate) const fn farkas_evidence(
    negative_multipliers: u64,
    uncancelled_columns: u64,
    constant_column: i128,
) -> Evidence {
    if negative_multipliers == 0_u64 && uncancelled_columns == 0_u64 && constant_column < 0_i128 {
        Evidence::Checked
    } else {
        Evidence::Refused
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (binding_spec(claimed, expected) && is_within(shape) && is_checked(evidence)),
))]
pub(crate) const fn admit(
    claimed: BindingKey,
    expected: BindingKey,
    shape: ShapeVerdict,
    evidence: Evidence,
) -> bool {
    match shape {
        ShapeVerdict::Within => match evidence {
            Evidence::Checked => binding_matches(claimed, expected),
            Evidence::Refused => false,
        },
        ShapeVerdict::Oversized | ShapeVerdict::Malformed => false,
    }
}
