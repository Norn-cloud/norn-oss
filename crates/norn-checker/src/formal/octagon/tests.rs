use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};

use super::{
    Bound, MAX_OCTAGON_VARS, OctagonConstraint, OctagonDomain, OctagonError, VarId, half_floor,
    sat_add_inf,
};
use crate::ints;

const REF_INF: i128 = i128::MAX;

#[derive(Clone)]
struct RefOctagon {
    n: usize,
    bottom: bool,
    mat: Vec<i128>,
    raw_mat: Vec<i128>,
}

fn cell(d: usize, r: usize, c: usize) -> usize {
    r.wrapping_mul(d).wrapping_add(c)
}

fn vpos(i: usize) -> usize {
    i.wrapping_mul(2)
}

fn vneg(i: usize) -> usize {
    i.wrapping_mul(2).wrapping_add(1)
}

impl RefOctagon {
    fn new(n: usize) -> Self {
        let d = n.wrapping_mul(2);
        let mut mat = vec![REF_INF; d.wrapping_mul(d)];
        for i in 0..d {
            mat[cell(d, i, i)] = 0;
        }
        Self {
            n,
            bottom: false,
            raw_mat: mat.clone(),
            mat,
        }
    }

    fn dim(&self) -> usize {
        self.n.wrapping_mul(2)
    }

    fn get(&self, r: usize, c: usize) -> i128 {
        self.mat[cell(self.dim(), r, c)]
    }

    fn min_set(&mut self, r: usize, c: usize, v: i128) {
        let idx = cell(self.dim(), r, c);
        if v < self.mat[idx] {
            self.mat[idx] = v;
        }
        if v < self.raw_mat[idx] {
            self.raw_mat[idx] = v;
        }
    }

    fn has_real_negative_cycle(&self) -> bool {
        let d = self.dim();
        let mut m = self.raw_mat.clone();
        for k in 0..d {
            for i in 0..d {
                let ik = m[cell(d, i, k)];
                if ik == REF_INF {
                    continue;
                }
                for j in 0..d {
                    let kj = m[cell(d, k, j)];
                    if kj == REF_INF {
                        continue;
                    }
                    let cand = sat_add_inf(ik, kj);
                    let ij = cell(d, i, j);
                    if cand < m[ij] {
                        m[ij] = cand;
                    }
                }
            }
        }
        (0..d).any(|i| m[cell(d, i, i)] < 0)
    }

    fn add_constraint(&mut self, c: OctagonConstraint) {
        if self.bottom {
            return;
        }
        let mut changed = false;
        ref_for_each_edge(c, |r, col, bound| {
            if let Some(v) = bound
                && v < REF_INF
            {
                self.min_set(r, col, v);
                changed = true;
            }
        });
        if changed {
            self.close();
        }
    }

    fn close(&mut self) {
        if self.bottom {
            return;
        }
        let d = self.dim();
        for k in 0..d {
            for i in 0..d {
                let ik = self.mat[cell(d, i, k)];
                if ik == REF_INF {
                    continue;
                }
                for j in 0..d {
                    let kj = self.mat[cell(d, k, j)];
                    if kj == REF_INF {
                        continue;
                    }
                    let cand = sat_add_inf(ik, kj);
                    let ij = cell(d, i, j);
                    if cand < self.mat[ij] {
                        self.mat[ij] = cand;
                    }
                }
            }
        }
        for i in 0..d {
            let ii = cell(d, i, i);
            if self.mat[ii] < 0 {
                self.bottom = true;
                self.mat.fill(REF_INF);
                return;
            }
            self.mat[ii] = 0;
        }
        for i in 0..d {
            let idx = cell(d, i, i ^ 1);
            let v = self.mat[idx];
            if v < REF_INF {
                self.mat[idx] = ref_half_floor(v).saturating_mul(2);
            }
        }
        for v in 0..self.n {
            let (p, ng) = (vpos(v), vneg(v));
            let lo = self.mat[cell(d, p, ng)];
            let hi = self.mat[cell(d, ng, p)];
            if lo < REF_INF
                && hi < REF_INF
                && sat_add_inf(ref_half_floor(lo), ref_half_floor(hi)) < 0
            {
                self.bottom = true;
                self.mat.fill(REF_INF);
                return;
            }
        }
        let hf: Vec<i128> = (0..d)
            .map(|a| {
                let v = self.mat[cell(d, a, a ^ 1)];
                if v < REF_INF {
                    ref_half_floor(v)
                } else {
                    REF_INF
                }
            })
            .collect();
        let ht: Vec<i128> = (0..d)
            .map(|b| {
                let v = self.mat[cell(d, b ^ 1, b)];
                if v < REF_INF {
                    ref_half_floor(v)
                } else {
                    REF_INF
                }
            })
            .collect();
        for (a, &ha) in hf.iter().enumerate() {
            if ha == REF_INF {
                continue;
            }
            for (b, &hb) in ht.iter().enumerate() {
                let cand = sat_add_inf(ha, hb);
                let ab = cell(d, a, b);
                if cand < self.mat[ab] {
                    self.mat[ab] = cand;
                }
            }
        }
    }

    fn entails(&self, c: OctagonConstraint) -> bool {
        if self.bottom {
            return true;
        }
        if let OctagonConstraint::UpperBound { bound, .. } = c
            && bound.checked_mul(2).is_none()
        {
            return bound > 0;
        }
        if let OctagonConstraint::LowerBound { bound, .. } = c
            && bound.checked_neg().and_then(|v| v.checked_mul(2)).is_none()
        {
            return bound < 0;
        }
        if let OctagonConstraint::EqualOffset { offset, .. } = c
            && offset.checked_neg().is_none()
        {
            return false;
        }
        let mut ok = true;
        ref_for_each_edge(c, |r, col, bound| {
            ok &= bound.is_some_and(|lim| {
                let v = self.get(r, col);
                v < REF_INF && v <= lim
            });
        });
        ok
    }

    fn join(&self, other: &Self) -> Self {
        if self.bottom {
            return other.clone();
        }
        if other.bottom {
            return self.clone();
        }
        let mat: Vec<i128> = self
            .mat
            .iter()
            .zip(&other.mat)
            .map(|(&a, &b)| {
                if a == REF_INF || b == REF_INF {
                    REF_INF
                } else {
                    a.max(b)
                }
            })
            .collect();
        let mut out = Self {
            n: self.n,
            bottom: false,
            raw_mat: mat.clone(),
            mat,
        };
        out.close();
        out
    }

    fn meet(&self, other: &Self) -> Self {
        if self.bottom {
            return self.clone();
        }
        if other.bottom {
            return other.clone();
        }
        let raw_mat: Vec<i128> = self
            .raw_mat
            .iter()
            .zip(&other.raw_mat)
            .map(|(&a, &b)| a.min(b))
            .collect();
        let mut out = Self {
            n: self.n,
            bottom: false,
            raw_mat,
            mat: self
                .mat
                .iter()
                .zip(&other.mat)
                .map(|(&a, &b)| a.min(b))
                .collect(),
        };
        out.close();
        out
    }

    fn widen(&self, next: &Self) -> Self {
        if next.bottom {
            return self.clone();
        }
        if self.bottom {
            return next.clone();
        }
        let mat: Vec<i128> = self
            .mat
            .iter()
            .zip(&next.mat)
            .map(|(&o, &n)| if o < REF_INF && n <= o { o } else { REF_INF })
            .collect();
        let mut out = Self {
            n: self.n,
            bottom: false,
            raw_mat: mat.clone(),
            mat,
        };
        out.close();
        out
    }
}

fn ref_half_floor(v: i128) -> i128 {
    v.div_euclid(2)
}

fn ref_for_each_edge(c: OctagonConstraint, mut f: impl FnMut(usize, usize, Option<i128>)) {
    match c {
        OctagonConstraint::UpperBound { var, bound } => {
            f(vneg(var.0), vpos(var.0), bound.checked_mul(2));
        }
        OctagonConstraint::LowerBound { var, bound } => {
            f(
                vpos(var.0),
                vneg(var.0),
                bound.checked_neg().and_then(|v| v.checked_mul(2)),
            );
        }
        OctagonConstraint::DiffLe { lhs, rhs, bound } => {
            f(vpos(rhs.0), vpos(lhs.0), Some(bound));
            f(vneg(lhs.0), vneg(rhs.0), Some(bound));
        }
        OctagonConstraint::SumLe { lhs, rhs, bound } => {
            f(vneg(lhs.0), vpos(rhs.0), Some(bound));
            f(vneg(rhs.0), vpos(lhs.0), Some(bound));
        }
        OctagonConstraint::NegSumLe { lhs, rhs, bound } => {
            f(vpos(lhs.0), vneg(rhs.0), Some(bound));
            f(vpos(rhs.0), vneg(lhs.0), Some(bound));
        }
        OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
            let rev = offset.checked_neg();
            f(vpos(rhs.0), vpos(lhs.0), Some(offset));
            f(vneg(lhs.0), vneg(rhs.0), Some(offset));
            f(vpos(lhs.0), vpos(rhs.0), rev);
            f(vneg(rhs.0), vneg(lhs.0), rev);
        }
    }
}

fn draw_constraint(tc: &TestCase, n: usize, bound_pool: &[i128]) -> OctagonConstraint {
    let hi = n.saturating_sub(1);
    let lhs = VarId(tc.draw(ints::<usize>(0, hi)));
    let rhs = VarId(tc.draw(ints::<usize>(0, hi)));
    let bound = if bound_pool.is_empty() {
        tc.draw(ints::<i128>(-12, 12))
    } else {
        tc.draw(gs::sampled_from(bound_pool.to_vec()))
    };
    match tc.draw(ints::<u8>(0, 5)) {
        0 => OctagonConstraint::UpperBound { var: lhs, bound },
        1 => OctagonConstraint::LowerBound { var: lhs, bound },
        2 => OctagonConstraint::DiffLe { lhs, rhs, bound },
        3 => OctagonConstraint::SumLe { lhs, rhs, bound },
        4 => OctagonConstraint::NegSumLe { lhs, rhs, bound },
        _ => OctagonConstraint::EqualOffset {
            lhs,
            rhs,
            offset: bound,
        },
    }
}

fn assert_matches_oracle(
    actual: &OctagonDomain,
    expected: &RefOctagon,
    queries: &[OctagonConstraint],
) {
    assert_eq!(actual.is_satisfiable(), !expected.bottom);
    for i in 0..expected.n {
        let v = VarId(i);
        let exp_lo = (!expected.bottom)
            .then(|| expected.get(vpos(i), vneg(i)))
            .filter(|&x| x < REF_INF)
            .map(ref_half_floor)
            .and_then(i128::checked_neg);
        let exp_hi = (!expected.bottom)
            .then(|| expected.get(vneg(i), vpos(i)))
            .filter(|&x| x < REF_INF)
            .map(ref_half_floor);
        assert_eq!(actual.lower_bound(v), exp_lo);
        assert_eq!(actual.upper_bound(v), exp_hi);
        for j in 0..expected.n {
            let u = VarId(j);
            let exp_diff = (!expected.bottom)
                .then(|| expected.get(vpos(j), vpos(i)))
                .filter(|&x| x < REF_INF);
            let exp_sum = (!expected.bottom)
                .then(|| expected.get(vneg(i), vpos(j)))
                .filter(|&x| x < REF_INF);
            let exp_neg_sum = (!expected.bottom)
                .then(|| expected.get(vpos(i), vneg(j)))
                .filter(|&x| x < REF_INF);
            assert_eq!(actual.difference_upper_bound(v, u), exp_diff);
            assert_eq!(actual.sum_upper_bound(v, u), exp_sum);
            assert_eq!(actual.neg_sum_upper_bound(v, u), exp_neg_sum);
        }
    }
    for &q in queries {
        assert_eq!(actual.entails(q), expected.entails(q));
    }
}

fn make_names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("v{i}")).collect()
}

#[test]
fn octagon_incremental_and_farkas_match_reference_oracle() {
    assert_hegel(256, |tc: TestCase| {
        let n = tc.draw(ints::<usize>(1, 6));
        let names = make_names(n);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut actual = OctagonDomain::with_vars(&refs).expect("valid vars");
        let mut oracle = RefOctagon::new(n);
        let count = tc.draw(ints::<usize>(1, 14));
        let mut constraints = Vec::with_capacity(count);
        for _ in 0..count {
            let c = draw_constraint(&tc, n, &[]);
            constraints.push(c);
            actual.add_constraint(c).expect("valid constraint");
            oracle.add_constraint(c);
            assert_matches_oracle(&actual, &oracle, &constraints);
        }
        let extra: Vec<OctagonConstraint> = (0..6).map(|_| draw_constraint(&tc, n, &[])).collect();
        assert_matches_oracle(&actual, &oracle, &extra);
        if oracle.bottom && oracle.has_real_negative_cycle() {
            assert!(actual.farkas_certificate().is_some());
            assert!(
                actual
                    .verify_farkas_certificate([1; 32], [2; 32], 1, 1)
                    .is_some()
            );
        }
    });
}

#[test]
fn octagon_lattice_ops_and_post_join_farkas_match_reference_oracle() {
    assert_hegel(192, |tc: TestCase| {
        let n = tc.draw(ints::<usize>(1, 5));
        let names = make_names(n);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut a = OctagonDomain::with_vars(&refs).expect("vars a");
        let mut b = OctagonDomain::with_vars(&refs).expect("vars b");
        let mut oa = RefOctagon::new(n);
        let mut ob = RefOctagon::new(n);
        let ca = tc.draw(ints::<usize>(0, 8));
        let cb = tc.draw(ints::<usize>(0, 8));
        let mut queries = Vec::new();
        for _ in 0..ca {
            let c = draw_constraint(&tc, n, &[]);
            a.add_constraint(c).expect("add a");
            oa.add_constraint(c);
            queries.push(c);
        }
        for _ in 0..cb {
            let c = draw_constraint(&tc, n, &[]);
            b.add_constraint(c).expect("add b");
            ob.add_constraint(c);
            queries.push(c);
        }
        let joined = a.join(&b).expect("join");
        let o_joined = oa.join(&ob);
        assert_matches_oracle(&joined, &o_joined, &queries);
        assert_eq!(joined, joined.closed());

        let met = a.meet(&b).expect("meet");
        let o_met = oa.meet(&ob);
        assert_matches_oracle(&met, &o_met, &queries);
        if o_met.bottom && !oa.bottom && !ob.bottom && o_met.has_real_negative_cycle() {
            assert!(
                met.verify_farkas_certificate([3; 32], [4; 32], 1, 1)
                    .is_some()
            );
        }

        let widened = a.widen(&b).expect("widen");
        let o_widened = oa.widen(&ob);
        assert_matches_oracle(&widened, &o_widened, &queries);
        assert!(widened.semantically_eq(&widened.closed()));

        let mut post_join = joined;
        let mut o_post_join = o_joined.clone();
        let contra = OctagonConstraint::EqualOffset {
            lhs: VarId(0),
            rhs: VarId(0),
            offset: 1,
        };
        post_join.add_constraint(contra).expect("contradiction");
        o_post_join.add_constraint(contra);
        assert!(!post_join.is_satisfiable());
        assert!(o_post_join.bottom);
        if !o_joined.bottom {
            assert!(
                post_join
                    .verify_farkas_certificate([5; 32], [6; 32], 1, 1)
                    .is_some()
            );
        }
    });
}

#[test]
fn octagon_i128_extreme_boundaries_match_reference_oracle() {
    let huge_non_clamping = [
        -(1_i128 << 118),
        -(1_i128 << 90),
        -3,
        -1,
        0,
        1,
        3,
        1_i128 << 90,
        1_i128 << 118,
    ];
    let extremes = [
        i128::MIN,
        i128::MIN.saturating_add(1),
        i128::MIN >> 1,
        -(1_i128 << 126),
        -(1_i128 << 125),
        -(1_i128 << 124),
        -3,
        -1,
        0,
        1,
        3,
        1_i128 << 124,
        1_i128 << 125,
        1_i128 << 126,
        i128::MAX >> 1,
        i128::MAX.saturating_sub(1),
        i128::MAX,
    ];
    assert_hegel(192, |tc: TestCase| {
        let v = tc.draw(gs::sampled_from(extremes.to_vec()));
        assert_eq!(half_floor(v), v.div_euclid(2));
        assert_eq!(
            Bound::Finite(v).tighten_even(),
            Bound::Finite(v.div_euclid(2).saturating_mul(2))
        );
        let n = tc.draw(ints::<usize>(1, 4));
        let names = make_names(n);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut actual_huge = OctagonDomain::with_vars(&refs).expect("vars");
        let mut oracle_huge = RefOctagon::new(n);
        let count = tc.draw(ints::<usize>(1, 8));
        let mut queries_huge = Vec::with_capacity(count);
        for _ in 0..count {
            let c = draw_constraint(&tc, n, &huge_non_clamping);
            queries_huge.push(c);
            actual_huge.add_constraint(c).expect("add huge");
            oracle_huge.add_constraint(c);
            assert_matches_oracle(&actual_huge, &oracle_huge, &queries_huge);
        }
        let mut actual_ext = OctagonDomain::with_vars(&refs).expect("vars");
        let mut baseline_ext = BaselineOctagon::new(n);
        let mut queries_ext = Vec::with_capacity(count);
        for _ in 0..count {
            let c = draw_constraint(&tc, n, &extremes);
            queries_ext.push(c);
            actual_ext.add_constraint(c).expect("add extreme");
            baseline_ext.add_constraint(c);
            assert_matches_baseline(&actual_ext, &baseline_ext, &queries_ext);
        }
    });
}

#[derive(Clone)]
struct BaselineOctagon {
    n: usize,
    bottom: bool,
    mat: Vec<i128>,
}

impl BaselineOctagon {
    fn new(n: usize) -> Self {
        let d = n.wrapping_mul(2);
        let mut mat = vec![REF_INF; d.wrapping_mul(d)];
        for i in 0..d {
            mat[cell(d, i, i)] = 0;
        }
        Self {
            n,
            bottom: false,
            mat,
        }
    }

    fn dim(&self) -> usize {
        self.n.wrapping_mul(2)
    }

    fn get(&self, r: usize, c: usize) -> i128 {
        self.mat[cell(self.dim(), r, c)]
    }

    fn add_constraint(&mut self, c: OctagonConstraint) {
        if self.bottom {
            return;
        }
        let mut edges: Vec<(usize, usize, i128)> = Vec::new();
        ref_for_each_edge(c, |r, col, bound| {
            if let Some(v) = bound
                && v < REF_INF
            {
                let (cr, cc) = if (r >> 1) < (col >> 1) || (r == col && (r & 1) == 1) {
                    (col ^ 1, r ^ 1)
                } else {
                    (r, col)
                };
                if let Some(e) = edges.iter_mut().find(|(er, ec, _)| *er == cr && *ec == cc) {
                    e.2 = e.2.min(v);
                } else {
                    edges.push((cr, cc, v));
                }
            }
        });
        for (a, b, w) in edges {
            if !self.incremental_add_edge(a, b, w) {
                return;
            }
        }
    }

    fn incremental_add_edge(&mut self, a: usize, b: usize, w: i128) -> bool {
        let d = self.dim();
        if w >= self.get(a, b) {
            return true;
        }
        if sat_add_inf(w, self.get(b, a)) < 0 {
            self.bottom = true;
            self.mat.fill(REF_INF);
            return false;
        }
        let (na, nb) = (a ^ 1, b ^ 1);
        let self_dual = b == na;
        let (b_flip, a_flip) = (self.get(b, nb), self.get(na, a));
        if !self_dual && sat_add_inf(sat_add_inf(w, b_flip), sat_add_inf(w, a_flip)) < 0 {
            self.bottom = true;
            self.mat.fill(REF_INF);
            return false;
        }
        let col_a: Vec<i128> = (0..d).map(|i| self.get(i, a)).collect();
        let col_nb: Vec<i128> = (0..d).map(|i| self.get(i, nb)).collect();
        let row_b: Vec<i128> = (0..d).map(|i| self.get(b, i)).collect();
        let row_na: Vec<i128> = (0..d).map(|i| self.get(na, i)).collect();
        let w_bb_w = if self_dual {
            REF_INF
        } else {
            sat_add_inf(sat_add_inf(w, b_flip), w)
        };
        let w_aa_w = if self_dual {
            REF_INF
        } else {
            sat_add_inf(sat_add_inf(w, a_flip), w)
        };
        for i in 0..d {
            let (ca_w, cnb_w) = (sat_add_inf(col_a[i], w), sat_add_inf(col_nb[i], w));
            let (ca_bb, cnb_aa) = (
                sat_add_inf(col_a[i], w_bb_w),
                sat_add_inf(col_nb[i], w_aa_w),
            );
            for j in 0..d {
                let best = sat_add_inf(ca_w, row_b[j])
                    .min(sat_add_inf(cnb_w, row_na[j]))
                    .min(sat_add_inf(ca_bb, row_na[j]))
                    .min(sat_add_inf(cnb_aa, row_b[j]));
                let ij = cell(d, i, j);
                if best < self.mat[ij] {
                    self.mat[ij] = best;
                }
            }
        }
        self.tighten_and_strong_close()
    }

    fn tighten_and_strong_close(&mut self) -> bool {
        let d = self.dim();
        for i in 0..d {
            self.mat[cell(d, i, i)] = 0;
        }
        for i in 0..d {
            let idx = cell(d, i, i ^ 1);
            let v = self.mat[idx];
            if v < REF_INF {
                self.mat[idx] = ref_half_floor(v).saturating_mul(2);
            }
        }
        for v in 0..self.n {
            let (p, ng) = (vpos(v), vneg(v));
            let (lo, hi) = (self.get(p, ng), self.get(ng, p));
            if lo < REF_INF
                && hi < REF_INF
                && sat_add_inf(ref_half_floor(lo), ref_half_floor(hi)) < 0
            {
                self.bottom = true;
                self.mat.fill(REF_INF);
                return false;
            }
        }
        let hf: Vec<i128> = (0..d)
            .map(|a| {
                let v = self.get(a, a ^ 1);
                if v < REF_INF {
                    ref_half_floor(v)
                } else {
                    REF_INF
                }
            })
            .collect();
        let ht: Vec<i128> = (0..d)
            .map(|b| {
                let v = self.get(b ^ 1, b);
                if v < REF_INF {
                    ref_half_floor(v)
                } else {
                    REF_INF
                }
            })
            .collect();
        for (a, &ha) in hf.iter().enumerate() {
            if ha == REF_INF {
                continue;
            }
            for (b, &hb) in ht.iter().enumerate() {
                let cand = sat_add_inf(ha, hb);
                let ab = cell(d, a, b);
                if cand < self.mat[ab] {
                    self.mat[ab] = cand;
                }
            }
        }
        true
    }
}

fn assert_matches_baseline(
    actual: &OctagonDomain,
    expected: &BaselineOctagon,
    queries: &[OctagonConstraint],
) {
    let as_ref = RefOctagon {
        n: expected.n,
        bottom: expected.bottom,
        mat: expected.mat.clone(),
        raw_mat: expected.mat.clone(),
    };
    assert_matches_oracle(actual, &as_ref, queries);
}

#[test]
fn octagon_wide_i64_weights_and_farkas_match_reference_oracle() {
    let wide_pool = [
        -5_000_000_000_i128,
        -3_000_000_001,
        -2_147_483_649,
        -100,
        0,
        100,
        2_147_483_648,
        3_000_000_001,
        5_000_000_000,
    ];
    assert_hegel(128, |tc: TestCase| {
        let n = tc.draw(ints::<usize>(1, 4));
        let names = make_names(n);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut actual = OctagonDomain::with_vars(&refs).expect("vars");
        let mut oracle = RefOctagon::new(n);
        let count = tc.draw(ints::<usize>(1, 10));
        let mut queries = Vec::with_capacity(count);
        for _ in 0..count {
            let c = draw_constraint(&tc, n, &wide_pool);
            queries.push(c);
            actual.add_constraint(c).expect("add wide");
            oracle.add_constraint(c);
            assert_matches_oracle(&actual, &oracle, &queries);
        }
        if oracle.bottom && oracle.has_real_negative_cycle() {
            assert!(
                actual
                    .verify_farkas_certificate([7; 32], [8; 32], 1, 1)
                    .is_some()
            );
        }
    });
}

#[test]
fn octagon_var_names_budget_duplicates_and_large_dims_match_oracle() {
    assert_hegel(128, |tc: TestCase| {
        let count = tc.draw(ints::<usize>(0, 40));
        let prefix = if tc.draw(gs::booleans()) {
            "long_variable_prefix_"
        } else {
            "x"
        };
        let mut raw_names = Vec::with_capacity(count);
        for _ in 0..count {
            let idx = tc.draw(ints::<usize>(0, count.max(1)));
            if idx == 0 && tc.draw(gs::booleans()) {
                raw_names.push(String::new());
            } else {
                raw_names.push(format!("{prefix}{idx}"));
            }
        }
        let refs: Vec<&str> = raw_names.iter().map(String::as_str).collect();
        let via_with = OctagonDomain::with_vars(&refs).expect("with_vars");
        let mut via_intern = OctagonDomain::new();
        let mut unique = Vec::new();
        for &name in &refs {
            let expected_id = if let Some(pos) = unique.iter().position(|&u| u == name) {
                VarId(pos)
            } else {
                let id = VarId(unique.len());
                unique.push(name);
                id
            };
            let got = via_intern.intern_var(name).expect("intern_var");
            assert_eq!(got, expected_id);
        }
        assert_eq!(via_with.var_count(), unique.len());
        assert_eq!(via_with, via_intern);
        for (idx, &name) in unique.iter().enumerate() {
            assert_eq!(via_with.lookup_var(name), Some(VarId(idx)));
            assert_eq!(via_intern.lookup_var(name), Some(VarId(idx)));
        }
        assert_eq!(via_with.lookup_var("__missing__"), None);
        if unique.len() >= 2 {
            let last = VarId(unique.len().saturating_sub(1));
            let mut d = via_with;
            let mut oracle = RefOctagon::new(unique.len());
            let c1 = OctagonConstraint::UpperBound {
                var: VarId(0),
                bound: 50,
            };
            let c2 = OctagonConstraint::DiffLe {
                lhs: last,
                rhs: VarId(0),
                bound: 10,
            };
            d.add_constraint(c1).expect("c1");
            d.add_constraint(c2).expect("c2");
            oracle.add_constraint(c1);
            oracle.add_constraint(c2);
            assert_eq!(d.is_satisfiable(), !oracle.bottom);
            assert_eq!(d.upper_bound(last), Some(60));
            assert!(d.entails(OctagonConstraint::UpperBound {
                var: last,
                bound: 60,
            }));
        }
        let max_names: Vec<String> = (0..MAX_OCTAGON_VARS).map(|i| format!("m{i}")).collect();
        let max_refs: Vec<&str> = max_names.iter().map(String::as_str).collect();
        let mut full = OctagonDomain::with_vars(&max_refs).expect("max vars");
        assert_eq!(full.var_count(), MAX_OCTAGON_VARS);
        assert_eq!(full.intern_var("m0"), Ok(VarId(0)));
        assert_eq!(
            full.intern_var("overflow"),
            Err(OctagonError::VariableBudgetExceeded {
                limit: MAX_OCTAGON_VARS,
            })
        );
    });
}
