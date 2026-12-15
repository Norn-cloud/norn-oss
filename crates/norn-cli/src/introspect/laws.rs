use super::exact::at_least;
use super::profiler::{Kind, TableProfile};
use serde::Serialize;
use std::collections::BTreeSet;

const MIN_EVIDENCE: u32 = 3;
const MAX_TERMS: usize = 16;
const MAX_ADDITIVE: usize = 32;
const MAX_IDS: usize = 16;
const RESULT_TOKENS: [&str; 7] = [
    "total",
    "net",
    "balance",
    "due",
    "remaining",
    "outstanding",
    "profit",
];
const ORDER_PAIRS: [(&str, &str); 10] = [
    ("start", "end"),
    ("starts", "ends"),
    ("begin", "end"),
    ("from", "to"),
    ("issued", "due"),
    ("issue", "due"),
    ("created", "updated"),
    ("created", "modified"),
    ("opened", "closed"),
    ("valid", "until"),
];

type Term = (usize, Vec<Option<i128>>);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LawCandidate {
    pub dataset: String,
    pub id: String,
    pub kind: &'static str,
    pub expression: String,
    pub satisfied_rows: u32,
    pub violated_rows: u32,
    pub sample_violation_ids: Vec<String>,
    pub confidence: &'static str,
    pub enforced: bool,
    #[serde(skip)]
    pub invariant: String,
    #[serde(skip)]
    pub violation_ids: Vec<String>,
    #[serde(skip)]
    pub table: usize,
    #[serde(skip)]
    pub bound_columns: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QuarantineCandidate {
    pub dataset: String,
    pub reason: &'static str,
    pub rule: String,
    pub rows: u32,
    pub row_ids: Vec<String>,
}

#[derive(Default)]
struct Tally {
    satisfied: u32,
    violated: u32,
    ids: Vec<String>,
}

impl Tally {
    fn over(table: &TableProfile, test: impl Fn(usize) -> Option<bool>) -> Self {
        let mut tally = Self::default();
        for row in 0..table.row_count {
            match test(row) {
                Some(true) => tally.satisfied = tally.satisfied.saturating_add(1),
                Some(false) => {
                    tally.violated = tally.violated.saturating_add(1);
                    if tally.ids.len() < MAX_IDS {
                        tally.ids.push(table.row_id(row));
                    }
                }
                None => {}
            }
        }
        tally
    }

    fn holds(&self) -> bool {
        let complete = self.satisfied.saturating_add(self.violated);
        complete >= MIN_EVIDENCE && at_least(self.satisfied, complete, 95)
    }
}

struct Miner<'a> {
    table: &'a TableProfile,
    index: usize,
    excluded: &'a BTreeSet<usize>,
    laws: Vec<LawCandidate>,
}

impl Miner<'_> {
    fn property(&self, column: usize) -> &str {
        self.table
            .columns
            .get(column)
            .map_or("", |column| column.property.as_str())
    }

    fn push(
        &mut self,
        kind: &'static str,
        columns: &[usize],
        expression: String,
        invariant: String,
        tally: Tally,
    ) {
        let enforced = tally.violated == 0
            && columns
                .iter()
                .all(|c| self.table.columns.get(*c).is_some_and(|c| !c.nullable()));
        let suffix = match kind {
            "non_negative" => format!(
                "{}_non_negative",
                self.property(columns.first().copied().unwrap_or(0))
            ),
            "additive" => format!(
                "{}_balances",
                self.property(columns.first().copied().unwrap_or(0))
            ),
            _ => format!(
                "{}_not_after_{}",
                self.property(columns.first().copied().unwrap_or(0)),
                self.property(columns.get(1).copied().unwrap_or(0))
            ),
        };
        let bound_columns = columns
            .iter()
            .filter_map(|index| self.table.columns.get(*index).map(|col| col.name.clone()))
            .collect();
        self.laws.push(LawCandidate {
            dataset: self.table.dataset.clone(),
            id: format!("{}_{suffix}", self.table.snake_entity()),
            kind,
            expression,
            satisfied_rows: tally.satisfied,
            violated_rows: tally.violated,
            sample_violation_ids: tally.ids.iter().take(5).cloned().collect(),
            confidence: if tally.violated == 0 {
                "high"
            } else {
                "medium"
            },
            enforced,
            invariant,
            violation_ids: tally.ids,
            table: self.index,
            bound_columns,
        });
    }

    fn usable(&self, kind: impl Fn(Kind) -> bool) -> Vec<usize> {
        self.table
            .columns
            .iter()
            .enumerate()
            .filter(|(index, column)| {
                !BTreeSet::contains(self.excluded, index) && kind(column.kind)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn non_negative(&mut self) {
        let table = self.table;
        for index in self.usable(Kind::numeric) {
            let Some(column) = table.columns.get(index) else {
                continue;
            };
            let tally = Tally::over(table, |row| column.decimal(row).map(|d| d.units >= 0));
            let positive =
                (0..table.row_count).any(|row| column.decimal(row).is_some_and(|d| d.units > 0));
            if positive && tally.holds() {
                let zero = if column.kind == Kind::Int {
                    "E.int(0)"
                } else {
                    "E.dec(\"0\")"
                };
                let p = &column.property;
                self.push(
                    "non_negative",
                    &[index],
                    format!("{p} >= 0"),
                    format!("row.{p} >= {zero}"),
                    tally,
                );
            }
        }
    }

    fn temporal(&mut self) {
        let table = self.table;
        let columns = self.usable(|kind| matches!(kind, Kind::Date | Kind::Instant));
        for &first in &columns {
            for &second in &columns {
                let (Some(a), Some(b)) = (table.columns.get(first), table.columns.get(second))
                else {
                    continue;
                };
                if a.kind != b.kind || !ordered_pair(&a.tokens(), &b.tokens()) {
                    continue;
                }
                let tally = Tally::over(table, |row| {
                    Some(a.temporal_key(row)? <= b.temporal_key(row)?)
                });
                if tally.holds() {
                    let (p, q) = (&a.property, &b.property);
                    self.push(
                        "temporal_order",
                        &[first, second],
                        format!("{p} <= {q}"),
                        format!("row.{p} <= row.{q}"),
                        tally,
                    );
                }
            }
        }
    }

    fn additive(&mut self) {
        for kind in [Kind::Int, Kind::Decimal] {
            let terms = self.terms(kind);
            let mut found: BTreeSet<Vec<usize>> = BTreeSet::new();
            for [x, y, z] in triples(terms.len()) {
                if found.len() >= MAX_ADDITIVE {
                    break;
                }
                let orientations = [(x, y, z), (y, x, z), (z, x, y)];
                if let Some((slots, tally)) = best(orientations, |(c, a, b)| {
                    self.equation(&terms, &[c], &[a, b])
                }) {
                    found.insert(vec![x, y, z]);
                    self.sum(&terms, slots, tally);
                }
            }
            for [i, j, k, l] in quads(terms.len()) {
                if found.len() >= MAX_ADDITIVE {
                    break;
                }
                if covered(&found, &[i, j, k, l]) {
                    continue;
                }
                let partitions = [([i, j], [k, l]), ([i, k], [j, l]), ([i, l], [j, k])];
                if let Some(((left, right), tally)) = best(partitions, |(left, right)| {
                    self.equation(&terms, &left, &right)
                }) {
                    found.insert(vec![i, j, k, l]);
                    self.difference(&terms, left, right, tally);
                }
            }
        }
    }

    fn terms(&self, kind: Kind) -> Vec<Term> {
        let columns = self.usable(|k| k == kind);
        let scale = columns
            .iter()
            .filter_map(|c| self.table.columns.get(*c)?.scale)
            .max()
            .unwrap_or(0);
        let mut terms: Vec<Term> = Vec::new();
        let mut seen = BTreeSet::new();
        for index in columns {
            let Some(column) = self.table.columns.get(index) else {
                continue;
            };
            let values: Vec<Option<i128>> = (0..self.table.row_count)
                .map(|row| column.decimal(row).and_then(|d| d.at(scale)))
                .collect();
            let degenerate =
                values.iter().flatten().all(|value| *value == 0) || !seen.insert(values.clone());
            if !degenerate && terms.len() < MAX_TERMS {
                terms.push((index, values));
            }
        }
        terms
    }

    fn equation(&self, terms: &[Term], left: &[usize], right: &[usize]) -> Tally {
        let side = |slots: &[usize], row: usize| {
            slots.iter().try_fold(Some(0_i128), |acc, slot| {
                let value = terms.get(*slot)?.1.get(row).copied().flatten()?;
                Some(acc.and_then(|acc| acc.checked_add(value)))
            })
        };
        Tally::over(self.table, |row| {
            let (left, right) = (side(left, row)?, side(right, row)?);
            Some(left.is_some() && left == right)
        })
    }

    fn record(&mut self, result: usize, terms: &[(&'static str, usize)], tally: Tally) {
        let side = |prefix: &str| {
            terms
                .iter()
                .enumerate()
                .map(|(index, (sign, column))| {
                    let name = self.property(*column);
                    if index == 0 {
                        format!("{prefix}{name}")
                    } else {
                        format!("{sign} {prefix}{name}")
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let target = self.property(result);
        let text = format!("{target} == {}", side(""));
        let ts = format!("row.{target} === {}", side("row."));
        let columns: Vec<usize> = std::iter::once(result)
            .chain(terms.iter().map(|(_, column)| *column))
            .collect();
        self.push("additive", &columns, text, ts, tally);
    }

    fn sum(&mut self, terms: &[Term], slots: (usize, usize, usize), tally: Tally) {
        let column = |slot: usize| terms.get(slot).map_or(0, |term| term.0);
        let (total, first, second) = (column(slots.0), column(slots.1), column(slots.2));
        if !self.result_like(total) && self.result_like(first) {
            self.record(first, &[("+", total), ("-", second)], tally);
        } else if !self.result_like(total) && self.result_like(second) {
            self.record(second, &[("+", total), ("-", first)], tally);
        } else {
            self.record(total, &[("+", first), ("+", second)], tally);
        }
    }

    fn difference(&mut self, terms: &[Term], left: [usize; 2], right: [usize; 2], tally: Tally) {
        let column = |slot: usize| terms.get(slot).map_or(0, |term| term.0);
        let [left_a, left_b] = left.map(column);
        let [right_a, right_b] = right.map(column);
        let result = [left_a, left_b, right_a, right_b]
            .into_iter()
            .find(|candidate| self.result_like(*candidate))
            .unwrap_or_else(|| left_b.max(right_b));
        let (partner, [first, second]) = if result == left_a {
            (left_b, [right_a, right_b])
        } else if result == left_b {
            (left_a, [right_a, right_b])
        } else if result == right_a {
            (right_b, [left_a, left_b])
        } else {
            (right_a, [left_a, left_b])
        };
        self.record(
            result,
            &[("+", first), ("+", second), ("-", partner)],
            tally,
        );
    }

    fn result_like(&self, column: usize) -> bool {
        self.table
            .columns
            .get(column)
            .is_some_and(|column| column.has_token(|token| RESULT_TOKENS.contains(&token)))
    }
}

fn covered(found: &BTreeSet<Vec<usize>>, all: &[usize]) -> bool {
    BTreeSet::contains(found, all)
        || (0..all.len()).any(|skip| {
            let subset: Vec<usize> = all
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != skip)
                .map(|(_, slot)| *slot)
                .collect();
            BTreeSet::contains(found, &subset)
        })
}

fn ordered_pair(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && {
        let diff: Vec<(&String, &String)> = a.iter().zip(b).filter(|(x, y)| x != y).collect();
        matches!(diff.as_slice(), [(x, y)] if ORDER_PAIRS.contains(&(x.as_str(), y.as_str())))
    }
}

fn best<S: Copy, const N: usize>(shapes: [S; N], tally: impl Fn(S) -> Tally) -> Option<(S, Tally)> {
    shapes
        .into_iter()
        .map(|shape| (shape, tally(shape)))
        .filter(|(_, tally)| tally.holds())
        .min_by_key(|(_, tally)| (std::cmp::Reverse(tally.satisfied), tally.violated))
}

fn triples(n: usize) -> impl Iterator<Item = [usize; 3]> {
    (0..n).flat_map(move |i| {
        (i.saturating_add(1)..n).flat_map(move |j| (j.saturating_add(1)..n).map(move |k| [i, j, k]))
    })
}

fn quads(n: usize) -> impl Iterator<Item = [usize; 4]> {
    triples(n).flat_map(move |[i, j, k]| (k.saturating_add(1)..n).map(move |l| [i, j, k, l]))
}

pub(super) fn mine(
    table: &TableProfile,
    index: usize,
    excluded: &BTreeSet<usize>,
) -> Vec<LawCandidate> {
    let mut miner = Miner {
        table,
        index,
        excluded,
        laws: Vec::new(),
    };
    miner.non_negative();
    miner.additive();
    miner.temporal();
    miner.laws
}

pub(super) fn quarantine(laws: &[LawCandidate]) -> Vec<QuarantineCandidate> {
    laws.iter()
        .filter(|law| law.violated_rows > 0)
        .map(|law| QuarantineCandidate {
            dataset: law.dataset.clone(),
            reason: "law_violation",
            rule: law.id.clone(),
            rows: law.violated_rows,
            row_ids: law.violation_ids.clone(),
        })
        .collect()
}

pub(super) fn orphans(links: &[super::relations::LinkDraft]) -> Vec<QuarantineCandidate> {
    links
        .iter()
        .filter(|link| link.orphan_rows > 0)
        .map(|link| QuarantineCandidate {
            dataset: link.dataset.clone(),
            reason: "orphan_reference",
            rule: format!(
                "{}.{} -> {}.{}",
                link.dataset, link.column, link.target, link.target_column
            ),
            rows: link.orphan_rows,
            row_ids: link.orphan_row_ids.clone(),
        })
        .collect()
}

pub(super) fn type_outliers(tables: &[TableProfile]) -> Vec<QuarantineCandidate> {
    let mut out = Vec::new();
    for table in tables {
        for column in &table.columns {
            if column.type_outlier_rows > 0 {
                let row_ids = column
                    .outlier_row_indices
                    .iter()
                    .map(|&row| table.row_id(row))
                    .collect();
                out.push(QuarantineCandidate {
                    dataset: table.dataset.clone(),
                    reason: "type_outlier",
                    rule: format!(
                        "{}.{} expects {}",
                        table.dataset,
                        column.name,
                        column.kind.as_str()
                    ),
                    rows: column.type_outlier_rows,
                    row_ids,
                });
            }
        }
    }
    out
}
