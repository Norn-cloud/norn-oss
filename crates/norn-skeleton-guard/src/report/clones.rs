//! Normalized Rust function shingles and exact Jaccard matching.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::Path;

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
    features: Vec<u64>,
}

impl Fingerprint {
    pub(super) fn from_body(source: &str, block: &syn::Block) -> Self {
        let span = block.brace_token.span;
        let body = source
            .get(span.open().byte_range().start..span.close().byte_range().end)
            .unwrap_or_default();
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

fn prefix(features: &[u64], threshold: f64) -> impl Iterator<Item = &u64> {
    let minimum = threshold * as_float(features.len());
    features
        .iter()
        .enumerate()
        .take_while(move |(offset, _)| {
            as_float(features.len().saturating_sub(*offset)) >= minimum.floor()
        })
        .map(|(_, feature)| feature)
}

fn jaccard(mut a: &[u64], mut b: &[u64]) -> f64 {
    let total = a.len().saturating_add(b.len());
    let mut intersection = 0_usize;
    while let (Some((left, tail_a)), Some((right, tail_b))) = (a.split_first(), b.split_first()) {
        match left.cmp(right) {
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
                && !candidate.fingerprint.features.is_empty()
        });
        let mut frequency = HashMap::<u64, u64>::new();
        for candidate in &functions {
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
        let ranks: HashMap<_, _> = (0_u64..)
            .zip(vocabulary)
            .map(|(rank, (_, feature))| (feature, rank))
            .collect();
        for candidate in &mut functions {
            let features = &mut candidate.fingerprint.features;
            for feature in &mut *features {
                if let Some(rank) = ranks.get(feature) {
                    *feature = *rank;
                }
            }
            features.sort_unstable();
        }
        let mut index = HashMap::<u64, Vec<usize>>::new();
        let mut candidates = HashSet::new();
        let mut matching_pairs = 0_usize;
        let mut top = BinaryHeap::new();
        let threshold = config.similarity_threshold;
        for (right, candidate) in functions.iter().enumerate() {
            let features = &candidate.fingerprint.features;
            candidates.clear();
            if threshold > 0.0 {
                for &feature in prefix(features, threshold) {
                    let posting = index.entry(feature).or_default();
                    candidates.extend(posting.iter().copied());
                    posting.push(right);
                }
            } else {
                candidates.extend(0..right);
            }
            for &left in &candidates {
                let Some(other) = functions.get(left) else {
                    continue;
                };
                if config.cross_file == (candidate.path == other.path) {
                    continue;
                }
                let other_features = &other.fingerprint.features;
                if ratio(
                    features.len().min(other_features.len()),
                    features.len().max(other_features.len()),
                ) < threshold
                {
                    continue;
                }
                let score = jaccard(features, other_features);
                if score >= threshold {
                    matching_pairs = matching_pairs.saturating_add(1);
                    let key = (score.to_bits(), Reverse(left), Reverse(right));
                    if top.len() < top_limit {
                        top.push(Reverse(key));
                    } else if let Some(mut worst) = top.peek_mut()
                        && key > worst.0
                    {
                        *worst = Reverse(key);
                    }
                }
            }
        }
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
    use super::*;

    #[test]
    fn compares_renamed_bodies_and_respects_file_scope() -> Result<(), Box<dyn std::error::Error>> {
        let first = "fn source() { let naïve = read(3); if naïve.is_ok() { trace(naïve); } else { abort(); } }";
        let renamed = "\nfn renamed() { let result = get(4); if result.is_ok() { log(result); } else { fail(); } }";
        let candidate = |path: &'static str, text: &str| -> syn::Result<Candidate<'static>> {
            let item = syn::parse_str::<syn::ItemFn>(text)?;
            Ok(Candidate {
                path: Path::new(path),
                name: "function",
                line: item.sig.fn_token.span.start().line,
                fingerprint: Fingerprint::from_body(text, &item.block),
            })
        };
        for (cross_file, right, expected) in
            [(true, "b.rs", 1), (false, "b.rs", 0), (false, "a.rs", 1)]
        {
            let config = Clones {
                cross_file,
                ..Clones::default()
            };
            let functions = vec![
                candidate("a.rs", first)?,
                candidate(right, renamed)?,
                candidate("c.rs", "fn short() { done(); }")?,
            ];
            let report = CloneReport::compare(functions, &config, 10);
            assert_eq!(report.functions_compared, 2);
            assert_eq!(report.matching_pairs, expected);
            if let Some(pair) = report.top_pairs.first() {
                assert_eq!(
                    (&*pair.left.file, &*pair.right.file, pair.right.line),
                    ("a.rs", right, 2)
                );
                assert!((pair.similarity_percent - 100.0).abs() < f64::EPSILON);
            }
        }
        Ok(())
    }

    #[test]
    fn keeps_pairs_at_the_jaccard_threshold() {
        let functions = [
            ("a", vec![1, 2, 3, 4]),
            ("b", vec![1, 2, 3]),
            ("c", vec![3, 5, 6, 7]),
        ];
        let candidates = functions
            .into_iter()
            .map(|(path, features)| Candidate {
                path: Path::new(path),
                name: "function",
                line: 1,
                fingerprint: Fingerprint {
                    tokens: 25,
                    features,
                },
            })
            .collect();
        let config = Clones {
            similarity_threshold: 0.75,
            ..Clones::default()
        };
        assert_eq!(
            CloneReport::compare(candidates, &config, 10).matching_pairs,
            1
        );
    }
}
