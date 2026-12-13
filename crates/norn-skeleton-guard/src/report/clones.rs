//! Normalized Rust function shingles and exact Jaccard matching.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};

use super::Location;
use super::complexity::{as_float, ratio};
use crate::config::Clones;

const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100_0000_01b3)
}

fn spelling(text: &str) -> u64 {
    text.bytes().map(u64::from).fold(HASH_SEED, mix)
}

fn keyword(text: &str) -> bool {
    matches!(
        text,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "else"
            | "enum"
            | "extern"
            | "fn"
            | "for"
            | "gen"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "static"
            | "struct"
            | "trait"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
    )
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "punctuation is encoded directly from its source spelling"
)]
fn normalized_tokens(body: &str) -> Vec<u64> {
    let mut tokens = Vec::new();
    let mut cursor = Cursor::new(body, FrontmatterAllowed::No);
    loop {
        let before = cursor.as_str();
        let kind = cursor.advance_token().kind;
        let text = before
            .get(..before.len().saturating_sub(cursor.as_str().len()))
            .unwrap_or_default();
        let token = match kind {
            TokenKind::Eof => break,
            TokenKind::Whitespace
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. } => continue,
            TokenKind::Ident if matches!(text, "true" | "false") => 2,
            TokenKind::Ident if keyword(text) => spelling(text),
            TokenKind::Ident | TokenKind::RawIdent => 1,
            TokenKind::Literal { .. } => 2,
            TokenKind::Lifetime { .. } | TokenKind::RawLifetime => 3,
            _ => spelling(text),
        };
        tokens.push(token);
    }
    tokens
}

#[derive(Default)]
struct Structure(Vec<u64>);

impl<'ast> Visit<'ast> for Structure {
    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        let kind = match node {
            syn::Expr::Array(_) => 1,
            syn::Expr::Assign(_) => 2,
            syn::Expr::Async(_) => 3,
            syn::Expr::Await(_) => 4,
            syn::Expr::Binary(_) => 5,
            syn::Expr::Block(_) => 6,
            syn::Expr::Break(_) => 7,
            syn::Expr::Call(_) => 8,
            syn::Expr::Cast(_) => 9,
            syn::Expr::Closure(_) => 10,
            syn::Expr::Continue(_) => 11,
            syn::Expr::Field(_) => 12,
            syn::Expr::ForLoop(_) => 13,
            syn::Expr::If(_) => 14,
            syn::Expr::Index(_) => 15,
            syn::Expr::Let(_) => 16,
            syn::Expr::Lit(_) => 17,
            syn::Expr::Loop(_) => 18,
            syn::Expr::Macro(_) => 19,
            syn::Expr::Match(_) => 20,
            syn::Expr::MethodCall(_) => 21,
            syn::Expr::Path(_) => 22,
            syn::Expr::Range(_) => 23,
            syn::Expr::Reference(_) => 24,
            syn::Expr::Return(_) => 25,
            syn::Expr::Struct(_) => 26,
            syn::Expr::Try(_) => 27,
            syn::Expr::Tuple(_) => 28,
            syn::Expr::Unary(_) => 29,
            syn::Expr::While(_) => 30,
            syn::Expr::Const(_) => 31,
            syn::Expr::Group(_) => 32,
            syn::Expr::Infer(_) => 33,
            syn::Expr::Paren(_) => 34,
            syn::Expr::RawAddr(_) => 35,
            syn::Expr::Repeat(_) => 36,
            syn::Expr::TryBlock(_) => 37,
            syn::Expr::Unsafe(_) => 38,
            syn::Expr::Verbatim(_) => 39,
            syn::Expr::Yield(_) => 40,
            _ => 41,
        };
        self.0.push(kind);
        visit::visit_expr(self, node);
        self.0.push(0);
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let kind = match stmt {
            syn::Stmt::Local(_) => 42,
            syn::Stmt::Item(_) => 43,
            syn::Stmt::Expr(_, Some(_)) => 44,
            syn::Stmt::Expr(_, None) => 45,
            syn::Stmt::Macro(_) => 46,
        };
        self.0.push(kind);
        visit::visit_stmt(self, stmt);
        self.0.push(0);
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Fingerprint {
    tokens: usize,
    lines: usize,
    features: Vec<u64>,
}

impl Fingerprint {
    pub(super) fn from_body(source: &str, block: &syn::Block) -> Self {
        let span = block.brace_token.span;
        let body = source
            .get(span.open().byte_range().start..span.close().byte_range().end)
            .unwrap_or_default();
        let inner = body
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or(body);
        let lines = inner.lines().filter(|line| !line.trim().is_empty()).count();
        let tokens = normalized_tokens(body);
        let mut structure = Structure::default();
        structure.visit_block(block);
        let mut features = Vec::new();
        for (atoms, width, tag) in [(tokens.as_slice(), 5, 1), (structure.0.as_slice(), 4, 2)] {
            if atoms.is_empty() {
                continue;
            }
            features.extend(
                atoms
                    .windows(width.min(atoms.len()))
                    .map(|window| window.iter().copied().fold(mix(HASH_SEED, tag), mix)),
            );
        }
        features.sort_unstable();
        let mut previous = None;
        let mut ordinal = 0_u64;
        for hash in &mut features {
            if previous == Some(*hash) {
                ordinal = ordinal.saturating_add(1);
            } else {
                previous = Some(*hash);
                ordinal = 0;
            }
            *hash = mix(*hash, ordinal);
        }
        features.sort_unstable();
        features.dedup();
        Self {
            tokens: tokens.len(),
            lines,
            features,
        }
    }
}

pub(super) struct Candidate<'a> {
    pub(super) path: &'a Path,
    pub(super) name: &'a str,
    pub(super) line: usize,
    pub(super) fingerprint: Fingerprint,
}

#[derive(Serialize)]
struct Pair {
    left: Location,
    right: Location,
    similarity: f64,
    similarity_percent: f64,
}

#[derive(Serialize)]
pub(super) struct CloneReport {
    functions_compared: usize,
    pub(super) matching_pairs: usize,
    top_pairs: Vec<Pair>,
}

fn prefix_len(len: usize, threshold: f64) -> usize {
    if threshold <= 0.0 {
        return len;
    }
    let minimum = (threshold * as_float(len)).floor();
    let mut keep = 0_usize;
    while keep < len && as_float(len.saturating_sub(keep)) >= minimum {
        keep = keep.saturating_add(1);
    }
    keep
}

fn jaccard_u32(mut a: &[u32], mut b: &[u32], threshold: f64) -> f64 {
    let total = a.len().saturating_add(b.len());
    let min_inter = ((threshold / (1.0 + threshold)) * as_float(total)).floor();
    let mut intersection = 0_usize;
    while let (Some((&left, tail_a)), Some((&right, tail_b))) = (a.split_first(), b.split_first()) {
        if as_float(intersection.saturating_add(a.len().min(b.len()))) < min_inter {
            return 0.0;
        }
        match left.cmp(&right) {
            Ordering::Less => a = tail_a,
            Ordering::Greater => b = tail_b,
            Ordering::Equal => {
                intersection = intersection.saturating_add(1);
                a = tail_a;
                b = tail_b;
            }
        }
    }
    let union = total.saturating_sub(intersection);
    if union == 0 {
        0.0
    } else {
        ratio(intersection, union)
    }
}

fn rank_features(functions: &[Candidate<'_>]) -> (Vec<Vec<u32>>, usize) {
    let mut frequency = HashMap::<u64, u32>::new();
    for candidate in functions {
        for &feature in &candidate.fingerprint.features {
            let count = frequency.entry(feature).or_default();
            *count = count.saturating_add(1);
        }
    }
    let mut vocabulary: Vec<_> = frequency
        .into_iter()
        .map(|(feature, count)| (count, feature))
        .collect();
    vocabulary.sort_unstable();
    let vocab_len = vocabulary.len();
    let ranks: HashMap<u64, u32> = (0_u32..)
        .zip(vocabulary)
        .map(|(rank, (_, feature))| (feature, rank))
        .collect();
    let ranked = functions
        .iter()
        .map(|candidate| {
            let mut out: Vec<u32> = candidate
                .fingerprint
                .features
                .iter()
                .filter_map(|feature| ranks.get(feature).copied())
                .collect();
            out.sort_unstable();
            out
        })
        .collect();
    (ranked, vocab_len)
}

fn build_postings(ranked: &[Vec<u32>], vocab_len: usize, threshold: f64) -> Vec<Vec<u32>> {
    let mut postings = vec![Vec::<u32>::new(); vocab_len];
    for (idx, features) in ranked.iter().enumerate() {
        let Ok(doc_id) = u32::try_from(idx) else {
            continue;
        };
        let pref = prefix_len(features.len(), threshold);
        for &rank in features.iter().take(pref) {
            if let Ok(slot) = usize::try_from(rank)
                && let Some(list) = postings.get_mut(slot)
            {
                list.push(doc_id);
            }
        }
    }
    postings
}

type TopKey = (u64, Reverse<usize>, Reverse<usize>);

fn push_top(top: &mut BinaryHeap<Reverse<TopKey>>, key: TopKey, top_limit: usize) {
    if top.len() < top_limit {
        top.push(Reverse(key));
    } else if let Some(mut worst) = top.peek_mut()
        && key > worst.0
    {
        *worst = Reverse(key);
    }
}

struct WorkerState {
    matches: usize,
    heap: BinaryHeap<Reverse<TopKey>>,
    stamps: Vec<u32>,
    stamp: u32,
    cands: Vec<usize>,
}

fn collect_candidates(
    functions: &[Candidate<'_>],
    ranked: &[Vec<u32>],
    postings: &[Vec<u32>],
    right: usize,
    threshold: f64,
    state: &mut WorkerState,
) {
    let Some(r_feats) = ranked.get(right) else {
        return;
    };
    state.stamp = state.stamp.wrapping_add(1);
    if state.stamp == 0 {
        state.stamps.fill(0);
        state.stamp = 1;
    }
    state.cands.clear();
    let min_left = if threshold > 0.0 {
        functions.partition_point(|other| {
            ratio(other.fingerprint.features.len(), r_feats.len()) < threshold
        })
    } else {
        0
    };
    if threshold <= 0.0 {
        state.cands.extend(min_left..right);
        return;
    }
    let min_left_u32 = u32::try_from(min_left).unwrap_or(u32::MAX);
    let right_u32 = u32::try_from(right).unwrap_or(u32::MAX);
    let pref = prefix_len(r_feats.len(), threshold);
    for &rank in r_feats.iter().take(pref) {
        let Ok(rank_idx) = usize::try_from(rank) else {
            continue;
        };
        let Some(list) = postings.get(rank_idx) else {
            continue;
        };
        let lo = list.partition_point(|&id| id < min_left_u32);
        let hi = list.partition_point(|&id| id < right_u32);
        for &doc_id in list.get(lo..hi).unwrap_or_default() {
            if let Ok(left) = usize::try_from(doc_id)
                && let Some(slot) = state.stamps.get_mut(left)
                && *slot != state.stamp
            {
                *slot = state.stamp;
                state.cands.push(left);
            }
        }
    }
}

fn score_candidates(
    functions: &[Candidate<'_>],
    ranked: &[Vec<u32>],
    right: usize,
    config: &Clones,
    top_limit: usize,
    state: &mut WorkerState,
) {
    let (Some(candidate), Some(r_feats)) = (functions.get(right), ranked.get(right)) else {
        return;
    };
    let threshold = config.similarity_threshold;
    for &left in &state.cands {
        let (Some(other), Some(l_feats)) = (functions.get(left), ranked.get(left)) else {
            continue;
        };
        if config.cross_file == (candidate.path == other.path) {
            continue;
        }
        if ratio(l_feats.len(), r_feats.len()) < threshold {
            continue;
        }
        let score = jaccard_u32(l_feats, r_feats, threshold);
        if score >= threshold {
            state.matches = state.matches.saturating_add(1);
            push_top(
                &mut state.heap,
                (score.to_bits(), Reverse(left), Reverse(right)),
                top_limit,
            );
        }
    }
}

impl CloneReport {
    pub(super) fn compare(
        mut functions: Vec<Candidate<'_>>,
        config: &Clones,
        top_limit: usize,
    ) -> Self {
        let top_limit = if top_limit == 0 {
            usize::MAX
        } else {
            top_limit
        };
        functions.retain(|candidate| {
            candidate.fingerprint.tokens >= config.min_tokens
                && candidate.fingerprint.lines >= config.min_lines
                && !candidate.fingerprint.features.is_empty()
        });
        functions.sort_unstable_by(|a, b| {
            a.fingerprint
                .features
                .len()
                .cmp(&b.fingerprint.features.len())
                .then_with(|| a.path.cmp(b.path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.name.cmp(b.name))
        });
        let (ranked, vocab_len) = rank_features(&functions);
        let threshold = config.similarity_threshold;
        let postings = build_postings(&ranked, vocab_len, threshold);
        let total_fns = functions.len();

        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(total_fns.max(1));
        let next_idx = AtomicUsize::new(0);
        let (matching_pairs, top) = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut state = WorkerState {
                            matches: 0,
                            heap: BinaryHeap::new(),
                            stamps: vec![0_u32; total_fns],
                            stamp: 0,
                            cands: Vec::new(),
                        };
                        loop {
                            let start = next_idx.fetch_add(64, AtomicOrdering::Relaxed);
                            if start >= total_fns {
                                break;
                            }
                            let end = start.saturating_add(64).min(total_fns);
                            for right in start..end {
                                collect_candidates(
                                    &functions, &ranked, &postings, right, threshold, &mut state,
                                );
                                score_candidates(
                                    &functions, &ranked, right, config, top_limit, &mut state,
                                );
                            }
                        }
                        (state.matches, state.heap)
                    })
                })
                .collect();
            let mut total_matches = 0_usize;
            let mut merged = BinaryHeap::new();
            for handle in handles {
                if let Ok((m, h)) = handle.join() {
                    total_matches = total_matches.saturating_add(m);
                    for Reverse(key) in h {
                        push_top(&mut merged, key, top_limit);
                    }
                }
            }
            (total_matches, merged)
        });

        let top_pairs = top
            .into_sorted_vec()
            .into_iter()
            .filter_map(|Reverse((score, Reverse(left), Reverse(right)))| {
                let left = functions.get(left)?;
                let right = functions.get(right)?;
                let similarity = f64::from_bits(score);
                Some(Pair {
                    left: Location::new(left.path, left.name, left.line),
                    right: Location::new(right.path, right.name, right.line),
                    similarity,
                    similarity_percent: 100.0 * similarity,
                })
            })
            .collect();
        Self {
            functions_compared: functions.len(),
            matching_pairs,
            top_pairs,
        }
    }

    pub(super) fn render(
        &self,
        out: &mut impl std::io::Write,
        budget: &mut super::OutputBudget,
    ) -> std::io::Result<()> {
        writeln!(
            out,
            "Clones: {} matching pair(s) across {} eligible function(s)",
            self.matching_pairs, self.functions_compared
        )?;
        for pair in self.top_pairs.iter().take(budget.take(self.matching_pairs)) {
            writeln!(
                out,
                "  {:.1}%  {}  <->  {}",
                pair.similarity_percent, pair.left, pair.right
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    #[test]
    fn compares_renamed_bodies_skips_tiny_helpers_and_checks_threshold() {
        Hegel::new(|tc| {
            let (cross, same, n1, n2, step) = tc.draw(hegel::tuples!(
                gs::booleans(),
                gs::booleans(),
                gs::integers::<u8>().max_value(9),
                gs::integers::<u8>().max_value(9),
                gs::integers::<u8>().min_value(1).max_value(4)
            ));
            let (v1, v2) = tc.draw(hegel::tuples!(
                gs::text().alphabet("abc").min_size(1).max_size(3),
                gs::text().alphabet("xyz").min_size(1).max_size(3)
            ));
            let item_gen = hegel::tuples!(
                gs::booleans(),
                gs::integers::<usize>().max_value(2),
                gs::vecs(gs::integers::<u64>().max_value(6)).min_size(1).max_size(5)
            );
            let specs = tc.draw(gs::vecs(item_gen).max_size(6));
            let mk = |f: &str, v: &str, n: u8| format!("fn {f}() {{\n let {v} = read({n});\n let s = check({v}, 1);\n let r = fmt({v}, s, 2);\n if s.is_ok() {{\n trace({v}, r);\n }} else {{\n abort({v}, r, 0);\n }}\n}}");
            let to_cand = |p: &'static str, t: &str| {
                let it = syn::parse_str::<syn::ItemFn>(t).unwrap();
                Candidate { path: Path::new(p), name: "f", line: it.sig.fn_token.span.start().line, fingerprint: Fingerprint::from_body(t, &it.block) }
            };
            let rhs = if same { "a.rs" } else { "b.rs" };
            let cfg = Clones { cross_file: cross, ..Clones::default() };
            let rep = CloneReport::compare(vec![to_cand("a.rs", &mk("f1", &v1, n1)), to_cand(rhs, &mk("f2", &v2, n2)), to_cand("c.rs", "fn t() { 1 }")], &cfg, 10);
            assert_eq!((rep.functions_compared, rep.matching_pairs), (2, usize::from(cross != same)));
            if let Some(pair) = rep.top_pairs.first() {
                assert!((pair.similarity_percent - 100.0).abs() < f64::EPSILON);
            }
            let thresh = f64::from(step.saturating_mul(25)) / 100.0;
            let paths = ["a.rs", "b.rs", "c.rs"];
            let (mut elig, mut cands) = (Vec::new(), Vec::with_capacity(specs.len()));
            for (ok, pi, mut fs) in specs {
                fs.sort_unstable();
                fs.dedup();
                if ok {
                    elig.push((paths[pi], fs.clone()));
                }
                cands.push(Candidate { path: Path::new(paths[pi]), name: "f", line: 1, fingerprint: Fingerprint { tokens: if ok { 50 } else { 1 }, lines: 5, features: fs } });
            }
            let mut want = 0_usize;
            for (i, (p1, f1)) in elig.iter().enumerate() {
                for (p2, f2) in elig.iter().skip(i.saturating_add(1)) {
                    let inter = f1.iter().filter(|f| f2.contains(f)).count();
                    let union = f1.len().saturating_add(f2.len()).saturating_sub(inter);
                    if cross != (p1 == p2) && union > 0 && ratio(inter, union) >= thresh {
                        want = want.saturating_add(1);
                    }
                }
            }
            let synth = CloneReport::compare(cands, &Clones { similarity_threshold: thresh, cross_file: cross, ..Clones::default() }, 10);
            assert_eq!((synth.functions_compared, synth.matching_pairs), (elig.len(), want));
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
