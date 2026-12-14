use std::fmt::{self, Write as _};

use norn_ir::canonical::write_canonical_string;

use super::{
    ColumnarError, ColumnarOptimizationInput, ColumnarSeriesView, CooperativePlan, ForecastBound,
    NumericColumn, compile_plan,
};
use crate::common::normalize_float;
use crate::data_science::TournamentConfig;

const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

#[rustfmt::skip]
const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

fn is_plain_ascii(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\')
}

struct CanonicalHasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
    scratch: String,
}

impl CanonicalHasher {
    fn new(domain: &[u8]) -> Self {
        let mut h = Self {
            state: SHA256_INIT,
            block: [0; 64],
            block_len: 0,
            total_bytes: 0,
            scratch: String::with_capacity(64),
        };
        h.raw(domain);
        h
    }

    fn raw(&mut self, mut bytes: &[u8]) {
        self.total_bytes = self
            .total_bytes
            .wrapping_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if self.block_len > 0 {
            let take = 64_usize.saturating_sub(self.block_len).min(bytes.len());
            if let (Some(dst), Some(src)) = (
                self.block
                    .get_mut(self.block_len..self.block_len.saturating_add(take)),
                bytes.get(..take),
            ) {
                dst.copy_from_slice(src);
            }
            self.block_len = self.block_len.saturating_add(take);
            bytes = bytes.get(take..).unwrap_or_default();
            if self.block_len == 64 {
                compress(&mut self.state, &self.block);
                self.block_len = 0;
            }
        }
        let (chunks, rem) = bytes.as_chunks::<64>();
        for block in chunks {
            compress(&mut self.state, block);
        }
        if !rem.is_empty() {
            if let Some(dst) = self.block.get_mut(..rem.len()) {
                dst.copy_from_slice(rem);
            }
            self.block_len = rem.len();
        }
    }

    fn sep(&mut self, idx: usize) {
        if idx > 0 {
            self.raw(b",");
        }
    }

    fn fmt(&mut self, args: fmt::Arguments<'_>) {
        self.scratch.clear();
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible"
        )]
        let _ = self.scratch.write_fmt(args);
        let bytes = std::mem::take(&mut self.scratch);
        self.raw(bytes.as_bytes());
        self.scratch = bytes;
    }

    fn disp(&mut self, value: impl fmt::Display) {
        self.fmt(format_args!("{value}"));
    }

    fn f64(&mut self, value: f64) {
        if !value.is_finite() {
            self.raw(b"null");
        } else if value.abs() <= 0.0 {
            self.raw(b"0");
        } else {
            self.disp(value);
        }
    }

    fn str(&mut self, value: &str) {
        if is_plain_ascii(value) {
            self.raw(b"\"");
            self.raw(value.as_bytes());
            self.raw(b"\"");
        } else {
            self.scratch.clear();
            write_canonical_string(value, &mut self.scratch);
            let bytes = std::mem::take(&mut self.scratch);
            self.raw(bytes.as_bytes());
            self.scratch = bytes;
        }
    }

    fn array<T>(&mut self, items: impl IntoIterator<Item = T>, mut emit: impl FnMut(&mut Self, T)) {
        self.raw(b"[");
        for (i, item) in items.into_iter().enumerate() {
            self.sep(i);
            emit(self, item);
        }
        self.raw(b"]");
    }

    fn finish(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        if let Some(slot) = self.block.get_mut(self.block_len) {
            *slot = 0x80;
        }
        self.block_len = self.block_len.saturating_add(1);
        if self.block_len > 56 {
            if let Some(tail) = self.block.get_mut(self.block_len..) {
                tail.fill(0);
            }
            compress(&mut self.state, &self.block);
            self.block_len = 0;
        }
        if let Some(pad) = self.block.get_mut(self.block_len..56) {
            pad.fill(0);
        }
        if let Some(len_slot) = self.block.get_mut(56..64) {
            len_slot.copy_from_slice(&bit_len.to_be_bytes());
        }
        compress(&mut self.state, &self.block);
        let mut out = String::with_capacity(64);
        for word in self.state {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "fmt::Write for String is infallible"
            )]
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

#[expect(
    clippy::many_single_char_names,
    reason = "FIPS 180-4 SHA-256 working variables a..h"
)]
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0_u32; 64];
    for (slot, &chunk) in schedule.iter_mut().take(16).zip(block.as_chunks::<4>().0) {
        *slot = u32::from_be_bytes(chunk);
    }
    for i in 16_usize..64 {
        let w15 = schedule.get(i.saturating_sub(15)).copied().unwrap_or(0);
        let w2 = schedule.get(i.saturating_sub(2)).copied().unwrap_or(0);
        let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
        let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
        let sum = schedule
            .get(i.saturating_sub(16))
            .copied()
            .unwrap_or(0)
            .wrapping_add(s0)
            .wrapping_add(schedule.get(i.saturating_sub(7)).copied().unwrap_or(0))
            .wrapping_add(s1);
        if let Some(slot) = schedule.get_mut(i) {
            *slot = sum;
        }
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (k, wi) in SHA256_K.into_iter().zip(schedule) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add((e & f) ^ ((!e) & g))
            .wrapping_add(k)
            .wrapping_add(wi);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    for (slot, delta) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot = slot.wrapping_add(delta);
    }
}

pub(super) fn hash_series(
    view: &ColumnarSeriesView<'_>,
    config: &TournamentConfig,
    alpha: f64,
) -> String {
    let mut h = CanonicalHasher::new(b"norn.columnar.series.v1\0");
    h.raw(b"[");
    h.array(view.effective_time, |h, &t| h.disp(t));
    h.raw(b",");
    h.array(view.knowledge_time, |h, &t| h.disp(t));
    h.raw(b",");
    match view.values {
        NumericColumn::Float(values) => {
            h.raw(b"{\"float\":");
            h.array(values, |h, &v| h.f64(v));
            h.raw(b"}");
        }
        NumericColumn::Decimal { values, scale } => {
            h.fmt(format_args!(
                "{{\"decimal\":{{\"scale\":{scale},\"values\":"
            ));
            h.array(values, |h, &v| h.fmt(format_args!("\"{v}\"")));
            h.raw(b"}}");
        }
    }
    h.raw(b",");
    h.array(view.censored, |h, &c| {
        h.raw(if c { b"true" } else { b"false" });
    });
    h.raw(b",");
    h.array(&view.markings, |h, s| h.str(s));
    h.fmt(format_args!(
        ",[{},{},{},{},",
        config.horizon, config.season_length, config.min_train_len, config.max_origins
    ));
    h.f64(config.target_quantile);
    h.raw(b",");
    match config.knowledge_cutoff {
        Some(cutoff) => h.disp(cutoff),
        None => h.raw(b"null"),
    }
    h.raw(b",");
    h.f64(alpha);
    h.raw(b"]]");
    h.finish()
}

pub(super) fn hash_constraints(input: &ColumnarOptimizationInput<'_>) -> String {
    let mut h = CanonicalHasher::new(b"norn.columnar.constraints.v1\0");
    h.raw(b"[");
    h.array(input.resources, |h, &r| h.str(r));
    h.raw(b",");
    h.array(input.unit_costs, |h, &c| h.f64(c));
    h.raw(b",");
    h.array(input.capacities, |h, &cap| h.f64(cap));
    h.raw(b",");
    h.array(&input.markings, |h, s| h.str(s));
    h.raw(b"]");
    h.finish()
}

pub(super) fn hash_plan_problem(
    forecast_bounds: &[ForecastBound],
    options: &[(&str, f64, f64)],
) -> Result<String, ColumnarError> {
    if !options.iter().all(|(r, _, _)| is_plain_ascii(r)) {
        return Ok(compile_plan(forecast_bounds, options).problem_sha256()?);
    }
    let mut res_order: Vec<usize> = (0..options.len()).collect();
    res_order.sort_by_key(|&i| options.get(i).map_or("", |(r, _, _)| *r));
    let mut per_order: Vec<usize> = (0..forecast_bounds.len()).collect();
    if forecast_bounds.len() > 10 {
        per_order.sort_by_key(|&i| forecast_bounds.get(i).map_or(0, |f| f.period).to_string());
    }
    let mut hasher = CanonicalHasher::new(b"norn.optimization-problem.v1\0");
    hasher.raw(b"{\"constraints\":[");
    for (bi, bound) in forecast_bounds.iter().enumerate() {
        hasher.sep(bi);
        for (idx, (prefix, rhs, with_short)) in
            [("floor.", bound.p50, false), ("cover.", bound.upper, true)]
                .into_iter()
                .enumerate()
        {
            hasher.sep(idx);
            hasher.fmt(format_args!(
                "{{\"name\":\"{prefix}{}\",\"rhs\":",
                bound.period
            ));
            hasher.f64(normalize_float(rhs));
            hasher.raw(b",\"sense\":\"ge\",\"terms\":{");
            for (ri, &r_idx) in res_order.iter().enumerate() {
                hasher.sep(ri);
                let res = options.get(r_idx).map_or("", |(r, _, _)| *r);
                hasher.fmt(format_args!("\"q.{}.{res}\":1", bound.period));
            }
            if with_short {
                if !res_order.is_empty() {
                    hasher.raw(b",");
                }
                hasher.fmt(format_args!("\"short.{}\":1", bound.period));
            }
            hasher.raw(b"}}");
        }
    }
    hasher.raw(b"],\"kind\":\"lexicographic_milp\",\"stages\":[{\"constant\":0,\"epsilonTolerance\":0,\"label\":\"upper_coverage\",\"sense\":\"minimize\",\"terms\":{");
    for (pi, &idx) in per_order.iter().enumerate() {
        hasher.sep(pi);
        hasher.fmt(format_args!(
            "\"short.{}\":1",
            forecast_bounds.get(idx).map_or(0, |f| f.period)
        ));
    }
    hasher.raw(b"},\"tier\":\"safety_harm_floor\"},{\"constant\":0,\"epsilonTolerance\":0,\"label\":\"cost\",\"sense\":\"minimize\",\"terms\":{");
    let mut term_idx = 0_usize;
    for &p_idx in &per_order {
        let period = forecast_bounds.get(p_idx).map_or(0, |f| f.period);
        for &r_idx in &res_order {
            hasher.sep(term_idx);
            term_idx = term_idx.saturating_add(1);
            let (res, cost, _) = options.get(r_idx).copied().unwrap_or(("", 0.0, 0.0));
            hasher.fmt(format_args!("\"q.{period}.{res}\":"));
            hasher.f64(normalize_float(cost));
        }
    }
    hasher.raw(b"},\"tier\":\"operational_target\"}],\"variables\":[");
    let mut var_idx = 0_usize;
    for &p_idx in &per_order {
        let period = forecast_bounds.get(p_idx).map_or(0, |f| f.period);
        for &r_idx in &res_order {
            hasher.sep(var_idx);
            var_idx = var_idx.saturating_add(1);
            let (res, _, cap) = options.get(r_idx).copied().unwrap_or(("", 0.0, 0.0));
            hasher.fmt(format_args!(
                "{{\"kind\":\"continuous\",\"lower\":0,\"name\":\"q.{period}.{res}\",\"upper\":"
            ));
            hasher.f64(normalize_float(cap));
            hasher.raw(b"}");
        }
    }
    for &p_idx in &per_order {
        if let Some(bound) = forecast_bounds.get(p_idx) {
            hasher.sep(var_idx);
            var_idx = var_idx.saturating_add(1);
            hasher.fmt(format_args!(
                "{{\"kind\":\"continuous\",\"lower\":0,\"name\":\"short.{}\",\"upper\":",
                bound.period
            ));
            hasher.f64(normalize_float(bound.upper));
            hasher.raw(b"}");
        }
    }
    hasher.raw(b"]}");
    Ok(hasher.finish())
}

pub(super) fn hash_cooperative_plan(plan: &CooperativePlan) -> String {
    let mut h = CanonicalHasher::new(b"norn.columnar.plan.v1\0");
    h.raw(b"{\"constraints_sha256\":");
    h.str(&plan.constraints_sha256);
    h.raw(b",\"decisions\":");
    h.array(&plan.decisions, |h, d| {
        h.fmt(format_args!("{{\"period\":{},\"quantity\":", d.period));
        h.f64(d.quantity);
        h.raw(b",\"resource\":");
        h.str(&d.resource);
        h.raw(b"}");
    });
    h.raw(b",\"forecast_bounds\":");
    h.array(&plan.forecast_bounds, |h, b| {
        h.raw(b"{\"p50\":");
        h.f64(b.p50);
        h.fmt(format_args!(",\"period\":{},\"upper\":", b.period));
        h.f64(b.upper);
        h.raw(b"}");
    });
    h.raw(b",\"forecast_input_sha256\":");
    h.str(&plan.forecast_input_sha256);
    h.raw(b",\"markings\":");
    h.array(&plan.markings, |h, s| h.str(s));
    h.raw(b",\"problem_sha256\":");
    h.str(&plan.problem_sha256);
    h.raw(b",\"stages\":");
    h.array(&plan.stages, |h, s| {
        h.raw(b"{\"label\":");
        h.str(&s.label);
        h.raw(b",\"tier\":");
        h.str(s.tier);
        h.raw(b",\"value\":");
        match s.value {
            Some(val) => h.f64(val),
            None => h.raw(b"null"),
        }
        h.raw(b"}");
    });
    h.raw(b",\"status\":");
    h.str(plan.status);
    h.raw(b"}");
    h.finish()
}
