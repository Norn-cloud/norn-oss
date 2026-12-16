#![doc = " Verus-verified soundness core of the certificate checker (zero crate imports)."]
#![doc = " `farkas_certificate_refutes`: non-negative multipliers cancelling every variable column"]
#![doc = " with a negative constant refute `row · x >= 0` for all rational assignments."]
#![doc = " `substituted_certificate_rejected`: binds goal, definitions, frame assumptions, version, scale."]
#![doc = " `within_shape_is_bounded` & `admit`: nothing outside limits is admitted."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " A SHA-256 digest as four big-endian words."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct DigestWords {
    pub(crate) w0: u64,
    pub(crate) w1: u64,
    pub(crate) w2: u64,
    pub(crate) w3: u64,
}

#[doc = " Everything one certificate is bound to."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct BindingKey {
    pub(crate) goal: DigestWords,
    pub(crate) definition: DigestWords,
    pub(crate) frame_assumptions: DigestWords,
    pub(crate) semantics_version: u32,
    pub(crate) arithmetic_scale: u32,
}

#[doc = " Size and step limits a certificate check runs under."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ShapeLimits {
    pub(crate) hypotheses: u64,
    pub(crate) variables: u64,
    pub(crate) multiplier_bytes: u64,
    pub(crate) cases: u64,
}

#[doc = " The measured shape of one Farkas certificate against its goal."]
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

#[doc = " Outcome of a shape check."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ShapeVerdict {
    Within,
    Oversized,
    Malformed,
}

#[doc = " Outcome of an evidence check."]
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

    #[doc = " A certificate whose binding differs from the goal in any component is"]
    #[doc = " never admitted."]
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

    #[doc = " An admitted shape is inside every limit and well formed."]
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

    #[doc = " `a · x` over the first `n` coordinates."]
    spec fn dot(a: Seq<int>, x: Seq<int>, n: nat) -> int
        decreases n,
    {
        if n == 0 { 0 } else { dot(a, x, (n - 1) as nat) + a[n - 1] * x[n - 1] }
    }

    #[doc = " Column `j` of the combination of the first `k` rows by `m`."]
    spec fn column(m: Seq<int>, rows: Seq<Seq<int>>, k: nat, j: int) -> int
        decreases k,
    {
        if k == 0 { 0 } else { column(m, rows, (k - 1) as nat, j) + m[k - 1] * rows[k - 1][j] }
    }

    #[doc = " The combined row of the first `k` rows, dotted with `x` over `n` coordinates."]
    spec fn combined(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat) -> int
        decreases n,
    {
        if n == 0 { 0 } else { combined(m, rows, x, k, (n - 1) as nat) + column(m, rows, k, n - 1) * x[n - 1] }
    }

    #[doc = " The combination of the first `k` hypothesis values by `m`."]
    spec fn weighted(m: Seq<int>, rows: Seq<Seq<int>>, x: Seq<int>, k: nat, n: nat) -> int
        decreases k,
    {
        if k == 0 { 0 } else { weighted(m, rows, x, (k - 1) as nat, n) + m[k - 1] * dot(rows[k - 1], x, n) }
    }

    #[doc = " Every hypothesis `rows[i] · x >= 0` holds at `x`."]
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

    #[doc = " Farkas soundness: the certificate refutes every point whose last"]
    #[doc = " coordinate (the constant column's homogenizing denominator) is positive."]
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
}

#[doc = " Whether `claimed` binds exactly the goal, definitions, semantics version and"]
#[doc = " scale of `expected`."]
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

#[doc = " Classify a Farkas certificate's shape: oversized before malformed."]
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

#[doc = " Classify a finite-enumeration certificate: it must cover the goal's whole"]
#[doc = " domain, within the case limit."]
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

#[doc = " The Farkas evidence decision over the exactly combined certificate."]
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

#[doc = " Admit a certificate only when its binding matches, its shape is within"]
#[doc = " limits and its evidence checks."]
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
