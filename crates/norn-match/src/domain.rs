//! Column domains split into atoms: disjoint value classes that every pattern
//! of the column either covers whole or misses whole.
//!
//! A numeric column splits its domain into elementary intervals at every
//! pattern bound, an enum column has one atom per declared variant, and a text
//! column has one atom per literal plus one for every other string that fits.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::idx::{ArmId, Idx};
use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};

use crate::decimal::{Round, format_units, midpoint, to_units, to_units_exact};
use crate::{MatchError, Value};

/// A set of atoms: sorted, disjoint, non-adjacent inclusive index ranges.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AtomSet(Vec<(u32, u32)>);

impl AtomSet {
    fn range(lo: u32, hi: u32) -> Self {
        if lo <= hi {
            Self(vec![(lo, hi)])
        } else {
            Self::default()
        }
    }

    /// Every atom of a domain with `len` atoms.
    pub(crate) fn full(len: u32) -> Self {
        len.checked_sub(1)
            .map_or_else(Self::default, |last| Self::range(0, last))
    }

    /// The set of `atoms`, given in ascending order.
    pub(crate) fn from_atoms(atoms: impl IntoIterator<Item = u32>) -> Self {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for atom in atoms {
            match ranges.last_mut() {
                Some(last) if last.1.checked_add(1) == Some(atom) => last.1 = atom,
                Some(_) | None => ranges.push((atom, atom)),
            }
        }
        Self(ranges)
    }

    pub(crate) fn first(&self) -> Option<u32> {
        self.0.first().map(|range| range.0)
    }

    pub(crate) fn holds(&self, atom: u32) -> bool {
        let at = self.0.partition_point(|range| range.1 < atom);
        self.0.get(at).is_some_and(|range| range.0 <= atom)
    }

    pub(crate) fn atoms(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().flat_map(|range| range.0..=range.1)
    }

    pub(crate) fn range_count(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn intersects(&self, other: &Self) -> bool {
        let (mut i, mut j) = (0_usize, 0_usize);
        while let (Some(&mine), Some(&theirs)) = (self.0.get(i), other.0.get(j)) {
            if mine.0 <= theirs.1 && theirs.0 <= mine.1 {
                return true;
            }
            if mine.1 < theirs.0 {
                i = i.saturating_add(1);
            } else {
                j = j.saturating_add(1);
            }
        }
        false
    }

    pub(crate) fn is_subset(&self, other: &Self) -> bool {
        let (mut i, mut j) = (0_usize, 0_usize);
        while let Some(&mine) = self.0.get(i) {
            let Some(&theirs) = other.0.get(j) else {
                return false;
            };
            if theirs.1 < mine.0 {
                j = j.saturating_add(1);
            } else if theirs.0 <= mine.0 && mine.1 <= theirs.1 {
                i = i.saturating_add(1);
            } else {
                return false;
            }
        }
        true
    }

    pub(crate) fn union(&self, other: &Self) -> Self {
        let mut atoms: Vec<u32> = self.atoms().chain(other.atoms()).collect();
        atoms.sort_unstable();
        atoms.dedup();
        Self::from_atoms(atoms)
    }

    fn shifted(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter_map(|range| Some((range.0.checked_add(1)?, range.1.checked_add(1)?)))
                .collect(),
        )
    }
}

/// One column's atoms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dom {
    /// `false` then `true`.
    Bool,
    /// Elementary `i64` intervals covering `lo..=hi`, stored as strictly
    /// increasing inclusive upper bounds `ends` (`ends[0]` starts at `lo`,
    /// `ends[i]` starts at `ends[i - 1] + 1`).
    Int { lo: i64, hi: i64, ends: Vec<i64> },
    /// Elementary decimal/quantity unit intervals in ascending order.
    Num { scale: u8, atoms: Vec<(i128, i128)> },
    /// Declared variants in ascending order.
    Enum(Vec<String>),
    /// Pattern literals that fit in ascending order, then `fresh`, a string
    /// no literal names, when one fits.
    Text {
        lits: Vec<String>,
        fresh: Option<String>,
        max_bytes: u32,
    },
    /// Absent, then the inner atoms.
    Opt(Box<Dom>),
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn index(found: Result<usize, usize>) -> Option<u32> {
    found.ok().and_then(|at| u32::try_from(at).ok())
}

impl Dom {
    /// The number of atoms.
    pub(crate) fn len(&self) -> u32 {
        match self {
            Self::Bool => 2,
            Self::Int { ends, .. } => count(ends.len()),
            Self::Num { atoms, .. } => count(atoms.len()),
            Self::Enum(values) => count(values.len()),
            Self::Text { lits, fresh, .. } => {
                count(lits.len()).saturating_add(u32::from(fresh.is_some()))
            }
            Self::Opt(inner) => inner.len().saturating_add(1),
        }
    }

    /// The atoms `pat` matches. A pattern the column type does not admit
    /// matches nothing ([`build`] rejects those first).
    pub(crate) fn set(&self, pat: &Pat) -> AtomSet {
        match (self, pat) {
            (_, Pat::Wild) => AtomSet::full(self.len()),
            (Self::Bool, Pat::Bool { value }) => AtomSet::from_atoms([u32::from(*value)]),
            (Self::Int { lo, hi, ends }, Pat::IntRange(range)) => {
                if ends.is_empty() || range.lo > range.hi || range.hi < *lo || range.lo > *hi {
                    return AtomSet::default();
                }
                let mut first = ends.partition_point(|end| *end < range.lo);
                if first < ends.len() {
                    let start = first
                        .checked_sub(1)
                        .and_then(|prev| ends.get(prev))
                        .and_then(|prev_end| prev_end.checked_add(1))
                        .unwrap_or(*lo);
                    if start < range.lo {
                        first = first.saturating_add(1);
                    }
                }
                let end = ends.partition_point(|end| *end <= range.hi);
                match end.checked_sub(1) {
                    Some(last) if first <= last => AtomSet::range(count(first), count(last)),
                    Some(_) | None => AtomSet::default(),
                }
            }
            (Self::Num { scale, atoms }, Pat::DecInterval { .. }) => {
                let Some((lo, hi)) = dec_pat_bounds(*scale, pat) else {
                    return AtomSet::default();
                };
                let first = atoms.partition_point(|atom| atom.0 < lo);
                let end = atoms.partition_point(|atom| atom.1 <= hi);
                match end.checked_sub(1) {
                    Some(last) if first <= last => AtomSet::range(count(first), count(last)),
                    Some(_) | None => AtomSet::default(),
                }
            }
            (Self::Enum(values), Pat::EnumIn { values: wanted })
            | (Self::Text { lits: values, .. }, Pat::TextIn { values: wanted }) => {
                let mut atoms: Vec<u32> = wanted
                    .iter()
                    .filter_map(|value| index(values.binary_search(value)))
                    .collect();
                atoms.sort_unstable();
                AtomSet::from_atoms(atoms)
            }
            (Self::Opt(_), Pat::None) => AtomSet::from_atoms([0]),
            (Self::Opt(inner), Pat::Some { inner: pat }) => inner.set(pat).shifted(),
            (
                Self::Bool
                | Self::Int { .. }
                | Self::Num { .. }
                | Self::Enum(_)
                | Self::Text { .. }
                | Self::Opt(_),
                Pat::Bool { .. }
                | Pat::IntRange(_)
                | Pat::DecInterval { .. }
                | Pat::EnumIn { .. }
                | Pat::TextIn { .. }
                | Pat::None
                | Pat::Some { .. },
            ) => AtomSet::default(),
        }
    }

    /// The atom holding `value`, or `None` when the value is outside the
    /// column's domain or of another type.
    pub(crate) fn atom_of(&self, value: &Value) -> Option<u32> {
        match (self, value) {
            (Self::Bool, Value::Bool(flag)) => Some(u32::from(*flag)),
            (Self::Int { lo, hi, ends }, Value::Int(int)) => {
                if *int < *lo || *int > *hi || ends.is_empty() {
                    return None;
                }
                let at = ends.partition_point(|end| *end < *int);
                (at < ends.len()).then(|| count(at))
            }
            (Self::Num { scale, atoms }, Value::Decimal(literal)) => {
                let units = to_units_exact(literal.as_str(), *scale)?;
                let at = atoms.partition_point(|atom| atom.1 < units);
                let atom = atoms.get(at)?;
                (atom.0 <= units).then(|| count(at))
            }
            (Self::Enum(values), Value::Enum(name)) => index(values.binary_search(name)),
            (
                Self::Text {
                    lits,
                    fresh,
                    max_bytes,
                },
                Value::Text(text),
            ) => {
                if !usize::try_from(*max_bytes).is_ok_and(|max| text.len() <= max) {
                    return None;
                }
                index(lits.binary_search(text))
                    .or_else(|| fresh.as_ref().map(|_| count(lits.len())))
            }
            (Self::Opt(_), Value::Absent) => Some(0),
            (Self::Opt(inner), Value::Present(value)) => inner.atom_of(value)?.checked_add(1),
            (
                Self::Bool
                | Self::Int { .. }
                | Self::Num { .. }
                | Self::Enum(_)
                | Self::Text { .. }
                | Self::Opt(_),
                Value::Bool(_)
                | Value::Int(_)
                | Value::Decimal(_)
                | Value::Enum(_)
                | Value::Text(_)
                | Value::Absent
                | Value::Present(_),
            ) => None,
        }
    }

    /// A concrete, replayable pattern naming one value of `atom`.
    pub(crate) fn witness(&self, atom: u32) -> Pat {
        let at = usize::try_from(atom).unwrap_or(usize::MAX);
        match self {
            Self::Bool => Pat::Bool { value: atom == 1 },
            Self::Int { lo, ends, .. } => ends.get(at).map_or(Pat::Wild, |end| {
                let start = at
                    .checked_sub(1)
                    .and_then(|prev| ends.get(prev))
                    .and_then(|prev_end| prev_end.checked_add(1))
                    .unwrap_or(*lo);
                let point =
                    i64::try_from(midpoint(i128::from(start), i128::from(*end))).unwrap_or(start);
                Pat::IntRange(IntRange {
                    lo: point,
                    hi: point,
                })
            }),
            Self::Num { scale, atoms } => atoms.get(at).map_or(Pat::Wild, |range| {
                let point = midpoint(range.0, range.1);
                Pat::DecInterval {
                    scale: *scale,
                    lo: format_units(point, *scale),
                    hi: format_units(point, *scale),
                }
            }),
            Self::Enum(values) => values.get(at).map_or(Pat::Wild, |value| Pat::EnumIn {
                values: BTreeSet::from([value.clone()]),
            }),
            Self::Text { lits, fresh, .. } => {
                lits.get(at)
                    .or(fresh.as_ref())
                    .map_or(Pat::Wild, |text| Pat::TextIn {
                        values: BTreeSet::from([text.clone()]),
                    })
            }
            Self::Opt(inner) => atom
                .checked_sub(1)
                .map_or(Pat::None, |inner_atom| Pat::Some {
                    inner: Box::new(inner.witness(inner_atom)),
                }),
        }
    }
}

/// A decimal pattern's inclusive bounds in column units.
fn dec_pat_bounds(scale: u8, pat: &Pat) -> Option<(i128, i128)> {
    match pat {
        Pat::DecInterval { lo, hi, .. } => Some((
            to_units(lo.as_str(), scale, Round::Ceil)?,
            to_units(hi.as_str(), scale, Round::Floor)?,
        )),
        Pat::Bool { .. }
        | Pat::IntRange(_)
        | Pat::EnumIn { .. }
        | Pat::TextIn { .. }
        | Pat::None
        | Pat::Some { .. }
        | Pat::Wild => None,
    }
}

/// Elementary `i64` intervals of `[lo, hi]` split at every bound of `patterns`.
fn split_int(lo: i64, hi: i64, patterns: &[(ArmId, &Pat)]) -> Dom {
    if lo > hi {
        return Dom::Int {
            lo,
            hi,
            ends: Vec::new(),
        };
    }
    let mut starts = BTreeSet::from([lo]);
    for (_, pat) in patterns {
        let Pat::IntRange(range) = pat else {
            continue;
        };
        let (from, to) = (range.lo.max(lo), range.hi.min(hi));
        if from <= to {
            starts.insert(from);
            if let Some(next) = to.checked_add(1).filter(|_| to < hi) {
                starts.insert(next);
            }
        }
    }
    let mut ends = Vec::with_capacity(starts.len());
    for next_start in starts.iter().skip(1) {
        if let Some(end) = next_start.checked_sub(1) {
            ends.push(end);
        }
    }
    ends.push(hi);
    Dom::Int { lo, hi, ends }
}

/// Elementary decimal intervals of `[lo, hi]` split at every bound of `patterns`.
fn split_dec(scale: u8, (lo, hi): (i128, i128), patterns: &[(ArmId, &Pat)]) -> Dom {
    let mut starts = BTreeSet::from([lo]);
    for (_, pat) in patterns {
        let Some((from, to)) = dec_pat_bounds(scale, pat) else {
            continue;
        };
        let (from, to) = (from.max(lo), to.min(hi));
        if from <= to {
            starts.insert(from);
            if let Some(next) = to.checked_add(1).filter(|_| to < hi) {
                starts.insert(next);
            }
        }
    }
    let atoms = if lo > hi {
        Vec::new()
    } else {
        let mut ends = starts.iter().skip(1).map(|start| start.checked_sub(1));
        starts
            .iter()
            .map(|start| (*start, ends.next().flatten().unwrap_or(hi)))
            .collect()
    };
    Dom::Num { scale, atoms }
}

/// The `index`-th string in shortlex order over the 128 ASCII bytes, rotated
/// so that `a` comes first.
fn shortlex(index: usize) -> String {
    let mut rest = index;
    let mut bytes = Vec::new();
    while let Some(next) = rest.checked_sub(1) {
        let digit = next.checked_rem(128).unwrap_or(0);
        let rotated = digit.checked_add(97).and_then(|byte| byte.checked_rem(128));
        bytes.push(
            rotated
                .and_then(|byte| u8::try_from(byte).ok())
                .unwrap_or(b'a'),
        );
        rest = next.checked_div(128).unwrap_or(0);
    }
    bytes.reverse();
    String::from_utf8(bytes).unwrap_or_default()
}

/// A string of at most `max_bytes` bytes that no literal names. `Ok(None)`
/// when the literals name every such string.
fn fresh_text(
    lits: &[String],
    max_bytes: u32,
    column: usize,
) -> Result<Option<String>, MatchError> {
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    for at in 0..=lits.len() {
        let candidate = shortlex(at);
        if candidate.len() > max {
            break;
        }
        if lits.binary_search(&candidate).is_err() {
            return Ok(Some(candidate));
        }
    }
    if max_bytes <= 1 {
        Ok(None)
    } else {
        Err(MatchError::TextDomain { column })
    }
}

fn decimal_bounds(ty: &DecimalTy, column: usize) -> Result<(u8, (i128, i128)), MatchError> {
    let lo = to_units(ty.lo.as_str(), ty.scale, Round::Ceil);
    let hi = to_units(ty.hi.as_str(), ty.scale, Round::Floor);
    lo.zip(hi)
        .map(|bounds| (ty.scale, bounds))
        .ok_or(MatchError::BadDecimal { column })
}

/// The atoms of `column` of type `ty` under `patterns`, after checking that
/// the type admits every pattern.
fn build(ty: &CoreType, patterns: &[(ArmId, &Pat)], column: usize) -> Result<Dom, MatchError> {
    let decimal = |scale: u8, range| {
        for (arm, pat) in patterns {
            if !matches!(pat, Pat::Wild) && dec_pat_bounds(scale, pat).is_none() {
                return Err(mismatch_or_decimal(*arm, column, pat));
            }
        }
        Ok(split_dec(scale, range, patterns))
    };
    match ty {
        CoreType::Bool => {
            admit(patterns, column, |pat| matches!(pat, Pat::Bool { .. }))?;
            Ok(Dom::Bool)
        }
        CoreType::Int(range) => {
            admit(patterns, column, |pat| matches!(pat, Pat::IntRange(_)))?;
            Ok(split_int(range.lo, range.hi, patterns))
        }
        CoreType::Decimal(dec) => {
            let (scale, range) = decimal_bounds(dec, column)?;
            decimal(scale, range)
        }
        CoreType::Quantity(quantity) => {
            let (scale, range) = decimal_bounds(&quantity.amount, column)?;
            decimal(scale, range)
        }
        CoreType::Enum { values } => {
            admit(patterns, column, |pat| matches!(pat, Pat::EnumIn { .. }))?;
            for (arm, pat) in patterns {
                let unknown = match pat {
                    Pat::EnumIn { values: wanted } => wanted.difference(values).next(),
                    Pat::Bool { .. }
                    | Pat::IntRange(_)
                    | Pat::DecInterval { .. }
                    | Pat::TextIn { .. }
                    | Pat::None
                    | Pat::Some { .. }
                    | Pat::Wild => None,
                };
                if let Some(variant) = unknown {
                    return Err(MatchError::UnknownVariant {
                        arm: *arm,
                        column,
                        variant: variant.clone(),
                    });
                }
            }
            Ok(Dom::Enum(values.iter().cloned().collect()))
        }
        CoreType::Text { max_bytes } => text(*max_bytes, patterns, column),
        CoreType::Option { inner } => {
            admit(patterns, column, |pat| {
                matches!(pat, Pat::None | Pat::Some { .. })
            })?;
            let nested: Vec<(ArmId, &Pat)> = patterns
                .iter()
                .filter_map(|(arm, pat)| match pat {
                    Pat::Some { inner } => Some((*arm, &**inner)),
                    Pat::Bool { .. }
                    | Pat::IntRange(_)
                    | Pat::DecInterval { .. }
                    | Pat::EnumIn { .. }
                    | Pat::TextIn { .. }
                    | Pat::None
                    | Pat::Wild => None,
                })
                .collect();
            Ok(Dom::Opt(Box::new(build(inner, &nested, column)?)))
        }
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(MatchError::UnsupportedColumn { column }),
    }
}

fn text(max_bytes: u32, patterns: &[(ArmId, &Pat)], column: usize) -> Result<Dom, MatchError> {
    admit(patterns, column, |pat| matches!(pat, Pat::TextIn { .. }))?;
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let mut lits: Vec<String> = patterns
        .iter()
        .filter_map(|(_, pat)| match pat {
            Pat::TextIn { values } => Some(values.iter()),
            Pat::Bool { .. }
            | Pat::IntRange(_)
            | Pat::DecInterval { .. }
            | Pat::EnumIn { .. }
            | Pat::None
            | Pat::Some { .. }
            | Pat::Wild => None,
        })
        .flatten()
        .filter(|lit| lit.len() <= max)
        .cloned()
        .collect();
    lits.sort_unstable();
    lits.dedup();
    let fresh = fresh_text(&lits, max_bytes, column)?;
    Ok(Dom::Text {
        lits,
        fresh,
        max_bytes,
    })
}

fn mismatch_or_decimal(arm: ArmId, column: usize, pat: &Pat) -> MatchError {
    match pat {
        Pat::DecInterval { .. } => MatchError::BadDecimal { column },
        Pat::Bool { .. }
        | Pat::IntRange(_)
        | Pat::EnumIn { .. }
        | Pat::TextIn { .. }
        | Pat::None
        | Pat::Some { .. }
        | Pat::Wild => MatchError::PatternType { arm, column },
    }
}

fn admit(
    patterns: &[(ArmId, &Pat)],
    column: usize,
    fits: impl Fn(&Pat) -> bool,
) -> Result<(), MatchError> {
    patterns
        .iter()
        .find(|(_, pat)| !matches!(pat, Pat::Wild) && !fits(pat))
        .map_or(Ok(()), |(arm, _)| {
            Err(MatchError::PatternType { arm: *arm, column })
        })
}

/// A table as atoms: each column's domain and each arm's atom set per column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Matrix {
    pub(crate) doms: Vec<Dom>,
    pub(crate) rows: Vec<Vec<AtomSet>>,
    pub(crate) guarded: Vec<bool>,
}

/// The arm at position `at`.
pub(crate) fn arm_id(at: usize) -> ArmId {
    ArmId::from_raw(u32::try_from(at).unwrap_or(u32::MAX))
}

impl Matrix {
    pub(crate) fn new(table: &MatchTable) -> Result<Self, MatchError> {
        let width = table.columns.len();
        let mut by_column: BTreeMap<usize, Vec<(ArmId, &Pat)>> = BTreeMap::new();
        for (at, arm) in table.arms.iter().enumerate() {
            if arm.pats.len() != width {
                return Err(MatchError::Arity { arm: arm_id(at) });
            }
            for (column, pat) in arm.pats.iter().enumerate() {
                by_column.entry(column).or_default().push((arm_id(at), pat));
            }
        }
        let doms = table
            .columns
            .iter()
            .enumerate()
            .map(|(column, ty)| {
                let patterns = by_column.get(&column).map_or(&[][..], Vec::as_slice);
                build(ty, patterns, column)
            })
            .collect::<Result<Vec<Dom>, MatchError>>()?;
        let rows = table
            .arms
            .iter()
            .map(|arm| {
                doms.iter()
                    .zip(&arm.pats)
                    .map(|(dom, pat)| dom.set(pat))
                    .collect()
            })
            .collect();
        let guarded = table.arms.iter().map(|arm| arm.guard.is_some()).collect();
        Ok(Self {
            doms,
            rows,
            guarded,
        })
    }

    /// Every atom of every column.
    pub(crate) fn full(&self) -> Vec<AtomSet> {
        self.doms
            .iter()
            .map(|dom| AtomSet::full(dom.len()))
            .collect()
    }

    /// One atom per column as concrete patterns.
    pub(crate) fn witness(&self, atoms: &[u32]) -> Vec<Pat> {
        self.doms
            .iter()
            .zip(atoms)
            .map(|(dom, atom)| dom.witness(*atom))
            .collect()
    }
}
