//! CONS-LINEAR-1: exact coefficient checking, conditional on a trusted lowering.
//!
//! This module accepts a mathematical transition system, not declarations. Its
//! success is not application evidence: the source-bound adapter must establish
//! complete writer coverage, the declared functional and faithful affine deltas.
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv, Totality, admit_core};
use norn_ir::function::Digest;
use norn_ir::runtime::RuntimeValue;
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Op, ReadPath, ReadSource, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, UnitRef};

/// The extracted, proved acceptance decision for one writer.
pub mod decision;
/// Untrusted exact equality-feasibility discovery; candidates require checking.
pub mod discovery;
/// Exact-rational auto-lowering from compiled ledger packs and quantity actions.
pub mod ledger;

pub use crate::exact_rational::Rational;
pub use ledger::{
    LedgerPackCertification, LoweredLedgerSystem, QuantityActionsCertification,
    certify_ledger_pack, certify_ledger_pack_ir, certify_ledger_pack_seal,
    certify_quantity_actions, lower_ledger_pack, lower_quantity_action,
};

/// One coordinate of the declared conserved functional.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinate {
    /// Stable source coordinate identity.
    pub id: String,
    /// Exact scope bindings, including book/currency/valuation basis when present.
    pub scope: BTreeMap<String, String>,
    /// Exact unit identity. No implicit conversion or cross-unit cancellation.
    pub unit: UnitRef,
    /// Weight required by the declared law, independently of discovery.
    pub weight: Rational,
    /// The stored row member this coordinate reads and writes, or `None` for
    /// a purely mathematical coordinate that is always its own cell. A system
    /// mixing the two cannot be checked for aliasing and is unknown.
    pub cell: Option<Cell>,
}

/// The storage identity of a coordinate such as `Account.balance[from]`.
///
/// Rows are identified the way the kernel identifies them: the root type of
/// the object's hierarchy plus the key (`CommitModel::canonical`). Labels,
/// scope bindings (book, currency) and units never separate storage, so two
/// coordinates of one root and member may name one cell at run time, and
/// CONS-LINEAR-1 checks every case a writer's preconditions do not exclude.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    /// The object type the writer names (`Wallet`).
    pub object_type: String,
    /// The root of `object_type`'s hierarchy (`Account`); a parent and a
    /// child type with one key are one row.
    pub root: String,
    /// The stored property (`balance`).
    pub member: String,
    /// The row key.
    pub key: CellKey,
}

/// How a cell's row key is computed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CellKey {
    /// A constant canonical key.
    Fixed(String),
    /// The effective action input field `input.<field>` (after the action's
    /// derivations, as its preconditions see it), used verbatim as the
    /// canonical key. A repeated field is one key. A key that normalizes,
    /// converts or looks up its input is [`CellKey::Computed`].
    Input(String),
    /// Any other key expression, labelled for diagnostics. It may equal any
    /// key, including another computed key with the same label.
    Computed(String),
}

/// Diagnostic code of [`Failure::Aliased`]: a writer balances only while its
/// coordinates name distinct cells.
pub const KEY_ALIAS_CODE: &str = "law.conservation.key_alias";
/// Diagnostic code prefixing the [`Failure::Unknown`] reason when a writer has
/// more key-aliasing cases than the checker enumerates.
pub const ALIAS_BOUND_CODE: &str = "law.conservation.alias_bound";
/// Diagnostic code prefixing the [`Failure::Unknown`] reason when a possible
/// collision cannot be checked faithfully: cells that may be one row carry
/// different weights, scopes or units, or only some coordinates are stored.
pub const ALIAS_UNLOWERABLE_CODE: &str = "law.conservation.alias_unlowerable";
/// Most key-aliasing cases checked per writer, the all-distinct case included.
pub const MAX_ALIAS_CASES: usize = 256;
/// Most assigned coordinates one root and member of a writer may touch.
pub const MAX_ALIASED_KEYS: usize = 6;
/// The expression root of action input fields in preconditions.
const INPUT_ROOT: &str = "input";
/// Fuel budget for admitting one precondition Core program when extracting
/// key-inequality evidence.
const GUARD_ADMIT_BUDGET: u64 = 10_000;
/// Maximum bindings permitted in one precondition program when extracting
/// key-inequality evidence.
const MAX_GUARD_BINDINGS: usize = 256;

/// Each row is one coordinate; columns are independent symbolic parameters,
/// followed by a constant column. Every possible parameter value is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    /// Faithfully extracted affine state change.
    Affine(Vec<Vec<Rational>>),
    /// Untranslated writer, including nonlinear or opaque semantics.
    Unknown(String),
}

/// A writer in the complete source-bound closure supplied by the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    /// Stable declaration identity.
    pub id: String,
    /// Proposed delta before target-law filtering.
    pub delta: Delta,
    /// The write footprint: ids of every coordinate this writer assigns,
    /// including assignments that leave the value unchanged
    /// (`Bal[k] := pre.Bal[k]`). Such a write can still overwrite another
    /// write to the same cell. Every coordinate with a nonzero delta row must
    /// be listed.
    pub assigns: Vec<String>,
    /// The executable definition this writer was lowered from. Only a bound
    /// action's own preconditions can exclude a key-equality case.
    pub source: WriterSource,
}

/// The executable writer a [`Writer`]'s delta was lowered from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriterSource {
    /// No executable definition is bound (mined observations, discovery
    /// candidates): every key-equality case stays possible.
    Unbound,
    /// The action definition the writer's delta was lowered from. Its id
    /// must be the writer's. Its guards count only when it is the exact
    /// revision [`InstalledActions`] pins for that id; otherwise the writer
    /// is checked as [`WriterSource::Unbound`].
    Action(BoundAction),
}

/// The guards of one action definition, with its content digest.
///
/// It has no public constructor other than [`BoundAction::of`], so no caller
/// can attach a precondition outside an [`ActionRoot`]. That root is still
/// the caller's: its guards exclude a key-equality case only when its digest
/// equals the [`InstalledActions`] pin for its id, so the root is the exact
/// revision the kernel checks over the effective input before any effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundAction {
    action_id: String,
    /// `None` when the root does not canonicalize; it then matches no pin.
    digest: Option<Digest>,
    preconditions: Vec<CoreProgram>,
}

impl BoundAction {
    /// Binds an action definition, pinned by its content digest.
    #[must_use]
    pub fn of(action: &ActionRoot) -> Self {
        Self {
            action_id: action.action_id.clone(),
            digest: action_digest(action),
            preconditions: action.preconditions.clone(),
        }
    }

    /// The bound action's id.
    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }
}

/// The exact content digest of an action definition: the SHA-256 of its
/// typed root's exact canonical JSON
/// ([`norn_canonical::canonical_json_exact_of`]). It does not normalize
/// Unicode: Core compares member names and string literals byte for byte, so
/// two roots share it only when every field the kernel reads, preconditions
/// included, has the same bytes.
fn action_digest(action: &ActionRoot) -> Option<Digest> {
    use sha2::{Digest as _, Sha256};
    let bytes = norn_canonical::canonical_json_exact_of(action).ok()?;
    Some(Digest::from_hex(&format!("{:x}", Sha256::digest(bytes))))
}

/// The installed action revisions, by id, pinned by content digest.
///
/// The only source of trust for a [`BoundAction`]'s guards. It is read from
/// an installed definition set's canonical artifact list
/// (`InstalledDefinitionSet::canonical_set`), decoded the way the runtime
/// loads the actions it executes, so a pin names the revision the kernel
/// evaluates, never one a caller supplies beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledActions {
    pins: BTreeMap<String, Digest>,
}

impl InstalledActions {
    /// No installed action: every bound writer is checked as unbound.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Pins the actions of an installed set's canonical artifact list.
    ///
    /// # Errors
    ///
    /// [`Failure::Malformed`] when the list or an action does not decode, or
    /// two actions share an id.
    pub fn from_canonical_set(canonical_set: &str) -> Result<Self, Failure> {
        let Ok(RuntimeValue::Array(sources)) = RuntimeValue::from_json_text(canonical_set) else {
            return Err(Failure::Malformed);
        };
        let mut actions = Vec::new();
        for source in &sources {
            let artifact: ArtifactEnvelope =
                norn_ir::runtime::decode(source).map_err(|_undecodable| Failure::Malformed)?;
            if artifact.kind() == ArtifactKind::Action {
                let payload = source.get("payload").ok_or(Failure::Malformed)?;
                actions.push(
                    norn_ir::runtime::decode::<ActionRoot>(payload)
                        .map_err(|_undecodable| Failure::Malformed)?,
                );
            }
        }
        Self::pin(&actions)
    }

    fn pin(actions: &[ActionRoot]) -> Result<Self, Failure> {
        let mut pins = BTreeMap::new();
        for action in actions {
            let digest = action_digest(action).ok_or(Failure::Malformed)?;
            if pins.insert(action.action_id.clone(), digest).is_some() {
                return Err(Failure::Malformed);
            }
        }
        Ok(Self { pins })
    }

    /// The preconditions of `source` when it is the installed revision of
    /// its action; `None` keeps every key-equality case.
    fn guards<'a>(&self, source: &'a WriterSource) -> Option<&'a [CoreProgram]> {
        let WriterSource::Action(action) = source else {
            return None;
        };
        let pinned = self.pins.get(&action.action_id)?;
        (action.digest.as_ref() == Some(pinned)).then_some(action.preconditions.as_slice())
    }
}

/// A refusal explains exactly which symbolic coefficient did not balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Invalid shape, duplicate identity, zero functional or altered weights.
    Malformed,
    /// Unsupported semantics or arithmetic/resource limit; no proof claim.
    Unknown(String),
    /// Nonzero coefficient in a single scope/unit partition. This is an
    /// algebraic witness, not a claim of guard-feasible runtime reachability.
    Unbalanced {
        /// Writer declaration identity.
        writer: String,
        /// Representative coordinate identifying the scope and unit partition.
        coordinate: String,
        /// Parameter column (last column is the affine constant).
        column: usize,
        /// Exact nonzero weighted coefficient.
        residual: Rational,
    },
    /// The writer balances while its coordinates are distinct cells, but not
    /// when some of them name one cell and their writes combine.
    Aliased {
        /// Always [`KEY_ALIAS_CODE`].
        code: &'static str,
        /// Writer declaration identity.
        writer: String,
        /// The aliasing case: each entry lists the coordinates that name one
        /// cell, with how that cell's writes combine.
        cells: Vec<AliasedCell>,
        /// Representative coordinate identifying the scope and unit partition.
        coordinate: String,
        /// Parameter column (last column is the affine constant).
        column: usize,
        /// Exact nonzero weighted coefficient in this case.
        residual: Rational,
    },
}

/// One runtime cell named by several coordinates in an aliasing case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasedCell {
    /// Coordinate ids that name one cell in this case.
    pub coordinates: Vec<String>,
    /// The coordinate whose write survives (each write was computed from the
    /// pre-state), or `None` when the writes accumulate in sequence.
    pub survivor: Option<String>,
}

fn validate(
    coordinates: &[Coordinate],
    writers: &[Writer],
    certificate: &[Rational],
) -> Result<(), Failure> {
    let malformed = || Failure::Malformed;
    if coordinates.is_empty()
        || coordinates.len() > 256
        || writers.len() > 256
        || certificate.len() != coordinates.len()
        || !coordinates.iter().any(|c| c.weight.numerator != 0)
    {
        return Err(malformed());
    }
    let mut ids = BTreeSet::new();
    for (coordinate, weight) in coordinates.iter().zip(certificate) {
        if coordinate.id.is_empty()
            || coordinate.unit.code.is_empty()
            || coordinate.scope.is_empty()
            || coordinate
                .scope
                .iter()
                .any(|(k, v)| k.is_empty() || v.is_empty())
            || !ids.insert(&coordinate.id)
            || coordinate.weight != *weight
        {
            return Err(malformed());
        }
    }
    let mut roots = BTreeMap::new();
    for cell in coordinates.iter().filter_map(|c| c.cell.as_ref()) {
        let key = match &cell.key {
            CellKey::Fixed(key) | CellKey::Input(key) | CellKey::Computed(key) => key,
        };
        if cell.object_type.is_empty()
            || cell.root.is_empty()
            || cell.member.is_empty()
            || key.is_empty()
            || *roots.entry(&cell.object_type).or_insert(&cell.root) != &cell.root
        {
            return Err(malformed());
        }
    }
    let mut writer_ids = BTreeSet::new();
    for writer in writers {
        let mut assigned = BTreeSet::new();
        if writer.id.is_empty()
            || !writer_ids.insert(&writer.id)
            || matches!(&writer.source, WriterSource::Action(action) if action.action_id != writer.id)
            || writer
                .assigns
                .iter()
                .any(|id| !ids.contains(id) || !assigned.insert(id))
        {
            return Err(malformed());
        }
    }
    Ok(())
}

/// Whether `op` lies in the closed straight-line pure fragment accepted as
/// conservation guard evidence (no conditionals, loops, tables, settings,
/// presence probes, parameters, policy transforms, or computed builtins).
const fn guard_op_allowed(op: &Op) -> bool {
    match op {
        Op::Const { .. }
        | Op::Read { .. }
        | Op::Bin { .. }
        | Op::Un {
            fun: UnOp::Not | UnOp::Neg,
            ..
        } => true,
        Op::Param { .. }
        | Op::Exists { .. }
        | Op::Un {
            fun: UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim,
            ..
        }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => false,
    }
}

/// Whether `ty` is an unambiguous canonical string-key type whose equality
/// matches stored row-key identity byte for byte.
const fn is_canonical_key_type(ty: &CoreType) -> bool {
    match ty {
        CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency => true,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

/// Whether `path` is a direct top-level `input.<field>` read without hops,
/// empty/dotted property names, surrounding whitespace, or control characters.
fn is_direct_input_read(path: &ReadPath) -> bool {
    let property = path.property.as_str();
    path.alias == INPUT_ROOT
        && path.hops.is_empty()
        && !property.is_empty()
        && property.trim() == property
        && !property.chars().any(char::is_control)
        && !property.contains('.')
}

/// Top-level `input.<field>` name from a canonical string-key `Op::Read`.
fn input_key_field<'a>(id: ValueId, bindings: &BTreeMap<ValueId, &'a Let>) -> Option<&'a str> {
    let binding = bindings.get(&id)?;
    let Op::Read { path } = &binding.op else {
        return None;
    };
    (is_canonical_key_type(&binding.ty) && is_direct_input_read(path))
        .then_some(path.property.as_str())
}

fn collect_unequal_conjuncts(
    root: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    out: &mut BTreeSet<(String, String)>,
) {
    let mut stack = vec![root];
    let mut visited = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(op) = bindings.get(&id).map(|binding| &binding.op) else {
            continue;
        };
        let pair = if let Op::Bin {
            fun: BinOp::And,
            lhs,
            rhs,
        } = op
        {
            stack.extend([*rhs, *lhs]);
            None
        } else if let Op::Bin {
            fun: BinOp::Ne,
            lhs,
            rhs,
        } = op
        {
            Some((*lhs, *rhs))
        } else if let Op::Un {
            fun: UnOp::Not,
            arg,
        } = op
            && let Some(Op::Bin {
                fun: BinOp::Eq,
                lhs,
                rhs,
            }) = bindings.get(arg).map(|node| &node.op)
        {
            Some((*lhs, *rhs))
        } else {
            None
        };
        if let Some((lhs, rhs)) = pair
            && let (Some(left), Some(right)) = (
                input_key_field(lhs, bindings),
                input_key_field(rhs, bindings),
            )
            && left != right
        {
            out.insert((left.min(right).to_owned(), left.max(right).to_owned()));
        }
    }
}

/// Input-field pairs, ordered, that an installed action's preconditions
/// prove unequal. Only top-level conjuncts `input.a != input.b` and
/// `not (input.a == input.b)` over admitted, total, straight-line,
/// canonical-key `CoreProgram` guards count; malformed, foreign, conditional,
/// or ambiguous guards, unbound writers, and non-installed revisions prove
/// nothing.
fn proved_unequal(guards: Option<&[CoreProgram]>) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let env = CoreEnv {
        aliases: BTreeMap::from([(INPUT_ROOT.to_owned(), ReadSource::Input)]),
        budget: GUARD_ADMIT_BUDGET,
    };
    for precondition in guards.unwrap_or_default() {
        let lets = &precondition.body.lets;
        if !precondition.params.is_empty()
            || !precondition.tables.is_empty()
            || lets.len() > MAX_GUARD_BINDINGS
            || !lets.iter().all(|binding| guard_op_allowed(&binding.op))
        {
            continue;
        }
        let Ok(core) = admit_core(precondition.clone(), &env) else {
            continue;
        };
        let footprints = core.footprints();
        let prefetch = &footprints.prefetch;
        if core.range() != &Abs::Bool
            || !matches!(core.totality(), Totality::Total)
            || !core.settings().is_empty()
            || *prefetch != footprints.output
            || !prefetch.whole_aliases.is_empty()
            || !prefetch.link_hops.is_empty()
            || !prefetch.by_source.iter().all(|(source, footprint)| {
                *source == ReadSource::Input
                    && footprint.exists.is_empty()
                    && footprint.reads.iter().all(is_direct_input_read)
            })
        {
            continue;
        }
        let bindings: BTreeMap<_, _> = lets.iter().map(|binding| (binding.id, binding)).collect();
        collect_unequal_conjuncts(precondition.body.result, &bindings, &mut out);
    }
    out
}

/// Every partition of `members` into equal-key blocks that keeps each
/// proved-unequal pair apart, in a fixed order. `None` past `limit`.
fn key_partitions(
    members: &[usize],
    apart: &dyn Fn(usize, usize) -> bool,
    limit: usize,
) -> Option<Vec<Vec<Vec<usize>>>> {
    fn grow(
        rest: &[usize],
        blocks: &mut Vec<Vec<usize>>,
        apart: &dyn Fn(usize, usize) -> bool,
        out: &mut Vec<Vec<Vec<usize>>>,
        limit: usize,
    ) -> bool {
        let Some((&next, rest)) = rest.split_first() else {
            out.push(blocks.clone());
            return out.len() <= limit;
        };
        for b in 0..blocks.len() {
            let fits = blocks
                .get(b)
                .is_some_and(|block| block.iter().all(|&m| !apart(m, next)));
            if fits {
                if let Some(block) = blocks.get_mut(b) {
                    block.push(next);
                }
                let ok = grow(rest, blocks, apart, out, limit);
                if let Some(block) = blocks.get_mut(b) {
                    block.pop();
                }
                if !ok {
                    return false;
                }
            }
        }
        blocks.push(vec![next]);
        let ok = grow(rest, blocks, apart, out, limit);
        blocks.pop();
        ok
    }
    let mut out = Vec::new();
    grow(members, &mut Vec::new(), apart, &mut out, limit).then_some(out)
}

/// One aliasing case: merged cells (coordinate indices) and how each combines.
type AliasCase = Vec<(Vec<usize>, Option<usize>)>;

/// Why no aliasing case set exists: the code and its detail.
type AliasLimit = (&'static str, String);

/// Whether two keys of one root and member are always one row.
fn same_key(a: &CellKey, b: &CellKey) -> bool {
    match (a, b) {
        (CellKey::Fixed(a), CellKey::Fixed(b)) | (CellKey::Input(a), CellKey::Input(b)) => a == b,
        _ => false,
    }
}

/// Whether two keys of one root and member are never one row: different
/// constants, or input fields the preconditions prove unequal. A computed
/// key, or an input key beside a constant, may be equal.
fn never_same_key(a: &CellKey, b: &CellKey, unequal: &BTreeSet<(String, String)>) -> bool {
    match (a, b) {
        (CellKey::Fixed(a), CellKey::Fixed(b)) => a != b,
        (CellKey::Input(a), CellKey::Input(b)) => {
            unequal.contains(&(a.min(b).clone(), a.max(b).clone()))
        }
        _ => false,
    }
}

/// The key-equality partitions of one storage group's assigned coordinates,
/// each as its merged cells. Coordinates that are always one row stay
/// together; proved-distinct keys stay apart.
fn group_partitions(
    coordinates: &[Coordinate],
    group: &[usize],
    unequal: &BTreeSet<(String, String)>,
) -> Result<Vec<Vec<Vec<usize>>>, AliasLimit> {
    let cell = |i: usize| coordinates.get(i).and_then(|c| c.cell.as_ref());
    let mut atoms: Vec<Vec<usize>> = Vec::new();
    for &index in group {
        let key = cell(index).map(|c| &c.key);
        let atom = atoms.iter_mut().find(|atom| {
            let first = atom.first().and_then(|&i| cell(i)).map(|c| &c.key);
            matches!((first, key), (Some(a), Some(b)) if same_key(a, b))
        });
        match atom {
            Some(atom) => atom.push(index),
            None => atoms.push(vec![index]),
        }
    }
    let apart = |a: usize, b: usize| {
        let key = |atom: usize| {
            atoms
                .get(atom)
                .and_then(|members| members.first())
                .and_then(|&i| cell(i))
                .map(|c| &c.key)
        };
        matches!((key(a), key(b)), (Some(a), Some(b)) if never_same_key(a, b, unequal))
    };
    let indices: Vec<usize> = (0..atoms.len()).collect();
    let partitions = key_partitions(&indices, &apart, MAX_ALIAS_CASES).ok_or_else(|| {
        (
            ALIAS_BOUND_CODE,
            format!("more than {MAX_ALIAS_CASES} key-equality cases"),
        )
    })?;
    Ok(partitions
        .iter()
        .map(|partition| {
            partition
                .iter()
                .filter_map(|block| {
                    let mut members: Vec<usize> = block
                        .iter()
                        .filter_map(|&atom| atoms.get(atom))
                        .flatten()
                        .copied()
                        .collect();
                    members.sort_unstable();
                    (members.len() > 1).then_some(members)
                })
                .collect()
        })
        .collect())
}

/// The aliasing cases of one writer beyond the all-distinct one: each case is
/// a list of merged cells (coordinate indices, at least two) with the choice of
/// how they combine (`Some(i)`: index `i` of the cell survives; `None`: the
/// writes accumulate). Only assigned coordinates write: a zero-delta
/// assignment may still be the write that survives.
///
/// A write also changes every coordinate of the functional, assigned or not,
/// that may name its row. Each merged case lands the row's delta on one of
/// its coordinates and counts the row once, which is faithful only while
/// every coordinate that may name an assigned row carries that row's weight,
/// scope and unit; otherwise the writer is unlowerable.
fn alias_cases(
    coordinates: &[Coordinate],
    footprint: &BTreeSet<usize>,
    unequal: &BTreeSet<(String, String)>,
) -> Result<Vec<AliasCase>, AliasLimit> {
    let bound = |why: String| (ALIAS_BOUND_CODE, why);
    let mut storage: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (index, coordinate) in coordinates.iter().enumerate() {
        if let Some(cell) = &coordinate.cell {
            storage
                .entry((&cell.root, &cell.member))
                .or_default()
                .push(index);
        }
    }
    for group in storage.values() {
        for &i in group.iter().filter(|i| footprint.contains(i)) {
            for &j in group.iter().filter(|&&j| j != i) {
                let (Some(a), Some(b)) = (coordinates.get(i), coordinates.get(j)) else {
                    continue;
                };
                let (Some(left), Some(right)) = (&a.cell, &b.cell) else {
                    continue;
                };
                if !never_same_key(&left.key, &right.key, unequal)
                    && (a.weight, &a.scope, &a.unit) != (b.weight, &b.scope, &b.unit)
                {
                    return Err((
                        ALIAS_UNLOWERABLE_CODE,
                        format!(
                            "{} is assigned and may be the row of {}, which differs in weight, scope or unit",
                            a.id, b.id
                        ),
                    ));
                }
            }
        }
    }
    let mut merges: Vec<Vec<Vec<usize>>> = vec![Vec::new()];
    let assigned = storage
        .into_values()
        .map(|group| -> Vec<usize> {
            group
                .into_iter()
                .filter(|i| footprint.contains(i))
                .collect()
        })
        .filter(|g| g.len() > 1);
    for group in assigned {
        if group.len() > MAX_ALIASED_KEYS {
            return Err(bound(format!(
                "{} assigned coordinates of one stored member (limit {MAX_ALIASED_KEYS})",
                group.len()
            )));
        }
        let partitions = group_partitions(coordinates, &group, unequal)?;
        let mut next = Vec::new();
        for merge in &merges {
            for partition in &partitions {
                let mut combined = merge.clone();
                combined.extend(partition.iter().cloned());
                next.push(combined);
                if next.len() > MAX_ALIAS_CASES {
                    return Err(bound(format!(
                        "more than {MAX_ALIAS_CASES} key-equality cases"
                    )));
                }
            }
        }
        merges = next;
    }
    let mut cases = Vec::new();
    for merge in merges.into_iter().filter(|m| !m.is_empty()) {
        let mut choice = vec![0_usize; merge.len()];
        loop {
            cases.push(
                merge
                    .iter()
                    .zip(&choice)
                    .map(|(cell, &c)| (cell.clone(), c.checked_sub(1)))
                    .collect(),
            );
            if cases.len() >= MAX_ALIAS_CASES {
                return Err(bound(format!(
                    "more than {MAX_ALIAS_CASES} key-aliasing cases"
                )));
            }
            let mut wrapped = true;
            for (slot, cell) in choice.iter_mut().zip(&merge) {
                if *slot < cell.len() {
                    *slot = slot.saturating_add(1);
                    wrapped = false;
                    break;
                }
                *slot = 0;
            }
            if wrapped {
                break;
            }
        }
    }
    Ok(cases)
}

/// The rows of one aliasing case: each merged cell's delta lands on its first
/// coordinate (the sum, or the survivor's row) and the others become zero.
fn aliased_rows(
    rows: &[Vec<Rational>],
    case: &[(Vec<usize>, Option<usize>)],
) -> Option<Vec<Vec<Rational>>> {
    let mut out = rows.to_vec();
    for (cell, survivor) in case {
        let width = rows.first()?.len();
        let mut merged = vec![Rational::new(0, 1)?; width];
        for (position, &index) in cell.iter().enumerate() {
            if survivor.is_none_or(|s| s == position) {
                for (total, q) in merged.iter_mut().zip(rows.get(index)?) {
                    *total = total.add(*q)?;
                }
            }
        }
        for &index in cell {
            *out.get_mut(index)? = vec![Rational::new(0, 1)?; width];
        }
        *out.get_mut(*cell.first()?)? = merged;
    }
    Some(out)
}

/// CONS-LINEAR-1: verify all coefficients of wᵀΔ independently per scope/unit.
/// A certificate may not replace the declared functional with another nullspace
/// vector. This checks all parameter valuations without quantity enumeration.
/// Empty writer sets prove only the mathematical no-step system.
/// # Errors
/// Malformed certificate/system, unsupported writer, resource/number limit, or
/// a nonzero symbolic coefficient. No failure grants application authority.
///
/// `installed` pins the action revisions the kernel executes; a bound
/// writer's guards exclude key-equality cases only when its action is the
/// pinned revision.
pub fn check(
    coordinates: &[Coordinate],
    writers: &[Writer],
    certificate: &[Rational],
    installed: &InstalledActions,
) -> Result<(), Failure> {
    validate(coordinates, writers, certificate)?;
    let stored = coordinates.iter().filter(|c| c.cell.is_some()).count();
    if stored != 0 && stored != coordinates.len() {
        return Err(Failure::Unknown(format!(
            "{ALIAS_UNLOWERABLE_CODE}: {} of {} coordinates name no stored cell",
            coordinates.len().saturating_sub(stored),
            coordinates.len()
        )));
    }
    let mut classes = BTreeMap::new();
    let partition: Vec<usize> = coordinates
        .iter()
        .enumerate()
        .map(|(index, c)| *classes.entry((&c.scope, &c.unit)).or_insert(index))
        .collect();
    let weights: Vec<Rational> = coordinates.iter().map(|c| c.weight).collect();
    let mut work = 0_usize;
    for writer in writers {
        let rows = match &writer.delta {
            Delta::Affine(rows) => rows,
            Delta::Unknown(reason) => {
                return Err(Failure::Unknown(format!("{}: {reason}", writer.id)));
            }
        };
        let columns = rows.first().map_or(0, Vec::len);
        if rows.len() != coordinates.len()
            || columns == 0
            || rows.iter().any(|r| r.len() != columns)
        {
            return Err(Failure::Malformed);
        }
        let footprint: BTreeSet<usize> = coordinates
            .iter()
            .enumerate()
            .filter(|(_, c)| writer.assigns.contains(&c.id))
            .map(|(index, _)| index)
            .collect();
        if rows
            .iter()
            .enumerate()
            .any(|(index, row)| row.iter().any(|q| q.numerator != 0) && !footprint.contains(&index))
        {
            return Err(Failure::Malformed);
        }
        work = work.saturating_add(rows.len().saturating_mul(columns));
        if work > 65_536 {
            return Err(Failure::Unknown("coefficient budget exceeded".into()));
        }
        let decide = |rows: &[Vec<Rational>]| -> Result<(), Failure> {
            match decision::check_writer(&partition, &weights, rows, columns) {
                Ok(()) => Ok(()),
                Err(decision::Refusal::Malformed) => Err(Failure::Malformed),
                Err(decision::Refusal::Overflow) => Err(Failure::Unknown(format!(
                    "{}: rational representation limit",
                    writer.id
                ))),
                Err(decision::Refusal::Unbalanced(totals)) => {
                    Err(first_unbalanced(&writer.id, coordinates, &classes, &totals))
                }
            }
        };
        let unequal = proved_unequal(installed.guards(&writer.source));
        let cases = alias_cases(coordinates, &footprint, &unequal)
            .map_err(|(code, why)| Failure::Unknown(format!("{code}: {}: {why}", writer.id)))?;
        decide(rows)?;
        for case in &cases {
            work = work.saturating_add(rows.len().saturating_mul(columns));
            if work > 65_536 {
                return Err(Failure::Unknown("coefficient budget exceeded".into()));
            }
            let merged = aliased_rows(rows, case).ok_or_else(|| {
                Failure::Unknown(format!("{}: rational representation limit", writer.id))
            })?;
            match decide(&merged) {
                Ok(()) => {}
                Err(Failure::Unbalanced {
                    coordinate,
                    column,
                    residual,
                    ..
                }) => {
                    return Err(Failure::Aliased {
                        code: KEY_ALIAS_CODE,
                        writer: writer.id.clone(),
                        cells: describe_case(coordinates, case),
                        coordinate,
                        column,
                        residual,
                    });
                }
                Err(other) => return Err(other),
            }
        }
    }
    Ok(())
}

fn describe_case(
    coordinates: &[Coordinate],
    case: &[(Vec<usize>, Option<usize>)],
) -> Vec<AliasedCell> {
    let id = |i: usize| coordinates.get(i).map_or_default(|c| c.id.clone());
    case.iter()
        .map(|(cell, survivor)| AliasedCell {
            coordinates: cell.iter().map(|&i| id(i)).collect(),
            survivor: survivor.and_then(|s| cell.get(s)).map(|&i| id(i)),
        })
        .collect()
}

impl decision::ExactArithmetic for Rational {
    fn exact_zero() -> Self {
        Self {
            numerator: 0,
            denominator: 1,
        }
    }
    fn exact_is_zero(self) -> bool {
        self.numerator == 0
    }
    fn exact_add(self, rhs: Self) -> Option<Self> {
        self.add(rhs)
    }
    fn exact_mul(self, rhs: Self) -> Option<Self> {
        self.mul(rhs)
    }
}

/// Report the first nonzero total in scope/unit order, naming the class's
/// first coordinate. Only reached after the decision core refused.
fn first_unbalanced(
    writer: &str,
    coordinates: &[Coordinate],
    classes: &BTreeMap<(&BTreeMap<String, String>, &UnitRef), usize>,
    totals: &[Vec<Rational>],
) -> Failure {
    classes
        .values()
        .find_map(|&class| {
            let (column, residual) = totals
                .get(class)?
                .iter()
                .enumerate()
                .find(|(_, residual)| residual.numerator != 0)?;
            Some(Failure::Unbalanced {
                writer: writer.to_owned(),
                coordinate: coordinates.get(class)?.id.clone(),
                column,
                residual: *residual,
            })
        })
        .unwrap_or(Failure::Malformed)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "small exact certificate fixtures"
)]
mod tests {
    use super::*;
    use norn_ir::v2::core::{Block, Literal, Param, ScaledOp};
    use norn_ir::v2::idx::{Idx, IdxVec, TableId};
    use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
    use norn_ir::v2::ty::{DecimalTy, IntRange};
    use norn_ir::{DecimalLiteral, LinkId, PropertyId, Rounding, UnitSystem};
    use proptest::prelude::*;

    const TEXT_TY: CoreType = CoreType::Text { max_bytes: 64 };
    const INT_TY: CoreType = CoreType::Int(IntRange {
        lo: -1_000,
        hi: 1_000,
    });
    const NE_FT: &str = "from:t to:t ne(0,1)";
    const CONVERT: &[&[i64]] = &[&[-1, 0, 0], &[0, 1, 0], &[1, -1, 0]];
    /// `label = guards`, ` | `-separated, that exclude `input.from == input.to`.
    const POSITIVE: &[&str] = &[
        "ne_from_to = from:t to:t ne(0,1)",
        "ne_to_from = to:t from:t ne(0,1)",
        "not_eq = from:t to:t eq(0,1) not(2)",
        "and_amount = amount:i #0:i gt(0,1) from:t to:t ne(3,4) and(2,5)",
        "separate_guards = amount:i #0:i gt(0,1) | NE",
        "currency_keys = from:c to:c ne(0,1)",
        "enum_keys = from:e to:e ne(0,1)",
    ];
    /// `label = guard` for every guard that must not exclude `from == to`.
    const NEGATIVE: &[&str] = &[
        "unrelated_amount_gt_zero = amount:i #0:i gt(0,1)",
        "other_field_fee = from:t fee:t ne(0,1)",
        "disjunction_or = amount:i #0:i gt(0,1) from:t to:t ne(3,4) or(2,5)",
        "negated_inequality = NE not(2)",
        "equality_only = from:t to:t eq(0,1)",
        "foreign_self = self/from:t self/to:t ne(0,1)",
        "foreign_slice = slice/from:t slice/to:t ne(0,1)",
        "foreign_aggregates = aggregates/from:t aggregates/to:t ne(0,1)",
        "foreign_actor_stamp = self/actor:rec fld(0):t to:t ne(1,2)",
        "foreign_clock_sibling = NE clock/nowIso:t eq(3,3) and(2,4)",
        "foreign_empty_alias = /from:t /to:t ne(0,1)",
        "foreign_mixed = from:t self/to:t ne(0,1)",
        "foreign_sibling_conjunct = NE slice/active and(2,3)",
        "foreign_dead_read = NE self/actor:t @2",
        "nested_hop_path = input/nested/from:t to:t ne(0,1)",
        "unsupported_len_op = NE memo:t len(3):n #0:n gt(4,5) and(2,6)",
        "unsupported_list_concat = NE left_list:l1 right_list:l1 cat(3,4):l2 eq(5,5) and(2,6)",
        "unsupported_scaled_binary = NE left_amt:d10 right_amt:d10 sadd(3,4):d20 eq(5,5) and(2,6)",
        "unsupported_exists_op = NE ex(input/from) and(2,3)",
        "irrelevant_dead_read = NE memo:t @2",
        "malformed_empty = ",
        "malformed_empty_property = NE input/:t eq(3,3) and(2,4)",
        "malformed_whitespace_property = NE ~from~:t eq(3,3) and(2,4)",
        "malformed_dotted_property = NE from.id:t eq(3,3) and(2,4)",
        "malformed_read_conflict = NE from:i eq(3,3) and(2,4)",
        "malformed_type_mismatch = from:t to:i ne(0,1)",
        "malformed_non_bool = from:t",
        "malformed_fallible_overflow = NE left_num:w right_num:w add(3,4):w #0:w gt(5,6) and(2,7)",
        "ambiguous_self_compare = from:t from:t ne(0,1)",
        "ambiguous_option_key = from:o to:o ne(0,1)",
        "ambiguous_json_ext = from:j to:j ne(0,1)",
        "ambiguous_int_key = from:i to:i ne(0,1)",
        "ambiguous_computed_operand = from:t '':t0 add(0,1):t to:t ne(2,3)",
        "ambiguous_dead_binding = NE #T",
    ];

    /// The fixture type named by `code`; an empty code is `Bool`.
    fn ty(code: &str) -> CoreType {
        let dec = |hi: &str| {
            let (lo, hi) = (DecimalLiteral("0.00".into()), DecimalLiteral(hi.into()));
            CoreType::Decimal(Box::new(DecimalTy {
                scale: 2,
                lo,
                hi,
                rounding: None,
            }))
        };
        let (elem, max) = (Box::new(TEXT_TY), i64::MAX);
        let values = BTreeSet::from(["acct_a", "acct_b"].map(String::from));
        let members = BTreeMap::from([("subjectId".into(), TEXT_TY)]);
        match code {
            "" => CoreType::Bool,
            "t" => TEXT_TY,
            "t0" => CoreType::Text { max_bytes: 0 },
            "i" => INT_TY,
            "n" => CoreType::Int(IntRange { lo: 0, hi: 64 }),
            "w" => CoreType::Int(IntRange { lo: 0, hi: max }),
            "c" => CoreType::Currency,
            "j" => CoreType::JsonExt,
            "o" => CoreType::Option { inner: elem },
            "e" => CoreType::Enum { values },
            "l1" => CoreType::List { elem, max_len: 1 },
            "l2" => CoreType::List { elem, max_len: 2 },
            "d10" => dec("10.00"),
            "d20" => dec("20.00"),
            "rec" => CoreType::Record { members },
            _ => unreachable!("fixture type {code}"),
        }
    }

    /// `[alias/][hop/]*property`, `~` standing for a space; the alias
    /// defaults to the action input.
    fn read_path(spec: &str) -> ReadPath {
        let mut parts: Vec<&str> = spec.split('/').collect();
        let property = PropertyId(parts.pop().unwrap().replace('~', " "));
        let alias = parts.first().copied().unwrap_or(INPUT_ROOT);
        let hops = parts.iter().skip(1).map(|h| LinkId((*h).into())).collect();
        ReadPath {
            alias: alias.into(),
            hops,
            property,
        }
    }

    /// One binding `body[:type]`: `#<int>` / `#T` / `#F` / `'text'` constants,
    /// `op(args)` over earlier binding ids, otherwise a read path.
    fn binding(token: &str) -> (CoreType, Op) {
        let (body, code) = token.rsplit_once(':').unwrap_or((token, ""));
        let op = if let Some(lit) = body.strip_prefix('#') {
            let value = lit.parse().map_or(Literal::Bool(lit == "T"), Literal::Int);
            Op::Const { value }
        } else if let Some(text) = body.strip_prefix('\'') {
            let value = Literal::Text(text.strip_suffix('\'').unwrap().into());
            Op::Const { value }
        } else if let Some(spec) = body.strip_prefix("ex(").and_then(|p| p.strip_suffix(')')) {
            let path = read_path(spec);
            Op::Exists { path }
        } else if let Some((name, args)) = body.strip_suffix(')').and_then(|b| b.split_once('(')) {
            let args: Vec<&str> = args.split(',').collect();
            let id = |i: usize| ValueId::from_raw(args[i].parse().unwrap());
            let (lhs, rhs) = (id(0), args.get(1).map_or(id(0), |_| id(1)));
            let (arg, record, field) = (lhs, lhs, "subjectId".into());
            let (scale, rounding, not, len) = (2, Rounding::HalfEven, UnOp::Not, UnOp::Len);
            let fun = match name {
                "not" => return (ty(code), Op::Un { fun: not, arg }),
                "len" => return (ty(code), Op::Un { fun: len, arg }),
                "fld" => return (ty(code), Op::Field { record, field }),
                "cat" => return (ty(code), Op::ListConcat { lhs, rhs }),
                "sadd" => ScaledOp::Add,
                bin => {
                    let fun = serde_json::from_value(serde_json::json!(bin)).unwrap();
                    return (ty(code), Op::Bin { fun, lhs, rhs });
                }
            };
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            }
        } else {
            let path = read_path(body);
            Op::Read { path }
        };
        (ty(code), op)
    }

    /// A typed guard from space-separated bindings with ids `0..`; `NE`
    /// expands to `input.from != input.to`, and a trailing `@id` picks a
    /// result other than the last binding.
    fn prog(spec: &str) -> CoreProgram {
        let (mut lets, mut result) = (Vec::new(), ValueId::from_raw(0));
        for token in spec.replace("NE", NE_FT).split_whitespace() {
            if let Some(id) = token.strip_prefix('@') {
                result = ValueId::from_raw(id.parse().unwrap());
                continue;
            }
            let (ty, op) = binding(token);
            result = ValueId::from_raw(u32::try_from(lets.len()).unwrap());
            lets.push(Let { id: result, ty, op });
        }
        let body = Block { lets, result };
        let (params, tables) = (IdxVec::new(), IdxVec::new());
        CoreProgram {
            params,
            tables,
            body,
        }
    }

    fn guard_ne(left: &str, right: &str) -> CoreProgram {
        prog(&format!("{left}:t {right}:t ne(0,1)"))
    }

    fn block_one(raw_id: u32, token: &str) -> Block {
        let (id, (ty, op)) = (ValueId::from_raw(raw_id), binding(token));
        let lets = vec![Let { id, ty, op }];
        Block { lets, result: id }
    }

    fn push_let(prog: &mut CoreProgram, op: Op) {
        let id = ValueId::from_raw(u32::try_from(prog.body.lets.len()).unwrap());
        let ty = CoreType::Bool;
        prog.body.lets.push(Let { id, ty, op });
        prog.body.result = id;
    }

    /// `spec` followed by `if input.flag { then } else { otherwise }`.
    fn with_if(spec: &str, then: (u32, &str), otherwise: (u32, &str)) -> CoreProgram {
        let (mut guard, cond) = (prog(spec), ValueId::from_raw(0));
        let then = block_one(then.0, then.1);
        let otherwise = block_one(otherwise.0, otherwise.1);
        let op = Op::If {
            cond,
            then,
            otherwise,
        };
        push_let(&mut guard, op);
        guard
    }

    /// ` | `-separated guards.
    fn guards(specs: &str) -> Vec<CoreProgram> {
        specs.split(" | ").map(prog).collect()
    }

    fn cases(table: &[&'static str]) -> Vec<(&'static str, Vec<CoreProgram>)> {
        let case = |(label, specs): (&'static str, &str)| (label, guards(specs));
        let split = |case: &&'static str| case.split_once(" = ").unwrap();
        table.iter().map(split).map(case).collect()
    }

    fn negative_control_guards() -> Vec<(&'static str, Vec<CoreProgram>)> {
        let mut out = cases(NEGATIVE);
        let top = with_if("flag from:t to:t", (4, "ne(1,2)"), (5, "#T"));
        let mut conj = with_if("flag from:t to:t ne(1,2)", (6, "#T"), (7, "#T"));
        push_let(&mut conj, binding("and(4,3)").1);
        let mut match_table = prog("flag from:t to:t");
        let (pats, guard, body) = (vec![Pat::Wild], None, block_one(4, "ne(1,2)"));
        let mut arms = IdxVec::new();
        arms.push(Arm { pats, guard, body }).unwrap();
        let (hit_policy, columns) = (HitPolicyV3::First, vec![CoreType::Bool]);
        let table = MatchTable {
            hit_policy,
            columns,
            arms,
        };
        match_table.tables.push(table).unwrap();
        let (table, scrutinees) = (TableId::from_raw(0), vec![ValueId::from_raw(0)]);
        push_let(&mut match_table, Op::Match { table, scrutinees });
        let mut redefined = guard_ne("from", "to");
        redefined.body.lets[1].id = ValueId::from_raw(0);
        let mut parameterized = guard_ne("from", "to");
        let (name, ty) = ("extra".into(), TEXT_TY);
        parameterized.params.push(Param { name, ty }).unwrap();
        out.extend([
            ("conditional_if_top", vec![top]),
            ("conditional_if_conjunct", vec![conj]),
            ("conditional_match_table", vec![match_table]),
            ("malformed_redefined_id", vec![redefined]),
            ("malformed_parameterized", vec![parameterized]),
        ]);
        out
    }

    fn kind(res: Result<(), Failure>) -> &'static str {
        match res {
            Ok(()) => "ok",
            Err(Failure::Malformed) => "malformed",
            Err(Failure::Unbalanced { .. }) => "unbalanced",
            Err(Failure::Aliased { .. }) => "aliased",
            Err(Failure::Unknown(w)) if w.starts_with(ALIAS_UNLOWERABLE_CODE) => "unlowerable",
            Err(Failure::Unknown(w)) if w.starts_with(ALIAS_BOUND_CODE) => "bound",
            Err(Failure::Unknown(_)) => "unknown",
        }
    }

    fn aliased(res: Result<(), Failure>) -> Vec<AliasedCell> {
        match res {
            Err(Failure::Aliased { code, cells, .. }) if code == KEY_ALIAS_CODE => cells,
            other => panic!("expected a key-alias refusal, got {other:?}"),
        }
    }

    fn q(n: i64) -> Rational {
        Rational::new(n, 1).unwrap()
    }

    /// [`super::check`] with the writers' own bound actions installed: the
    /// fixtures model the installed revisions. The pin itself is tested in
    /// `cons_bound_action_must_be_the_installed_revision`.
    fn check(c: &[Coordinate], w: &[Writer], certificate: &[Rational]) -> Result<(), Failure> {
        let pins = w
            .iter()
            .filter_map(|writer| match &writer.source {
                WriterSource::Action(a) => Some((a.action_id.clone(), a.digest.clone()?)),
                WriterSource::Unbound => None,
            })
            .collect();
        super::check(c, w, certificate, &InstalledActions { pins })
    }

    fn check_xfer(c: &[Coordinate], guards: &[CoreProgram]) -> &'static str {
        kind(check(c, &[transfer(c, guards)], &[q(1); 2]))
    }

    fn pin(root: &ActionRoot) -> InstalledActions {
        InstalledActions::pin(std::slice::from_ref(root)).unwrap()
    }

    /// A transfer bound to `root`, checked against `installed` alone.
    fn pinned(c: &[Coordinate], root: &ActionRoot, installed: &InstalledActions) -> &'static str {
        let mut writer = transfer(c, &[]);
        writer.source = WriterSource::Action(BoundAction::of(root));
        kind(super::check(c, &[writer], &[q(1); 2], installed))
    }

    fn coordinate(id: &str, code: &str, cell: Option<Cell>) -> Coordinate {
        let (system, code) = (UnitSystem::Ucum, code.into());
        let scope = BTreeMap::from([("book".into(), "primary".into())]);
        let (id, unit, weight) = (id.into(), UnitRef { system, code }, q(1));
        Coordinate {
            id,
            scope,
            unit,
            weight,
            cell,
        }
    }

    fn rows(rows: &[&[i64]]) -> Vec<Vec<Rational>> {
        let row = |row: &&[i64]| row.iter().map(|&n| q(n)).collect::<Vec<_>>();
        rows.iter().map(row).collect()
    }

    fn system() -> (Vec<Coordinate>, Vec<Writer>) {
        let ids = ["input", "output", "loss"];
        let c: Vec<_> = ids.map(|id| coordinate(id, "g", None)).into();
        let mut convert = writer("convert", CONVERT, &c, &[]);
        convert.source = WriterSource::Unbound;
        (c, vec![convert])
    }

    fn stored(id: &str, object_type: &str, key: CellKey) -> Coordinate {
        let (object_type, root, member) = (object_type.into(), "Account".into(), "balance".into());
        let cell = Cell {
            object_type,
            root,
            member,
            key,
        };
        coordinate(id, "USD", Some(cell))
    }

    fn keyed(bindings: &[&str]) -> Vec<Coordinate> {
        let balance = |b: &&str| stored(&format!("Bal[{b}]"), "Account", input(b));
        bindings.iter().map(balance).collect()
    }

    fn action(id: &str, guards: &[CoreProgram]) -> ActionRoot {
        let mut root: ActionRoot = serde_json::from_value(serde_json::json!({
            "actionId": id,
            "scopeRequired": [],
            "idempotent": false,
            "ledgered": false,
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"}
        }))
        .unwrap();
        root.preconditions = guards.to_vec();
        root
    }

    fn writer(id: &str, delta: &[&[i64]], c: &[Coordinate], guards: &[CoreProgram]) -> Writer {
        let source = WriterSource::Action(BoundAction::of(&action(id, guards)));
        let assigns = c.iter().map(|c| c.id.clone()).collect();
        let delta = Delta::Affine(rows(delta));
        Writer {
            id: id.into(),
            delta,
            assigns,
            source,
        }
    }

    fn transfer(c: &[Coordinate], guards: &[CoreProgram]) -> Writer {
        writer("transfer", &[&[-1, 0], &[1, 0]], c, guards)
    }

    fn input(key: &str) -> CellKey {
        CellKey::Input(key.into())
    }

    fn set_cell(c: &mut [Coordinate], i: usize, edit: impl FnOnce(&mut Cell)) {
        edit(c[i].cell.as_mut().unwrap());
    }

    #[test]
    fn cons_linear_and_guard_rules_table() {
        let (c, mut w) = system();
        assert_eq!(check(&c, &w, &[q(1); 3]), Ok(()));
        w[0].delta = Delta::Affine(rows(&[&[-1, 0, 0], &[0, 1, 0], &[0, 0, 0]]));
        let res = check(&c, &w, &[q(1); 3]);
        assert!(
            matches!(res, Err(Failure::Unbalanced { column: 0, residual, .. }) if residual == q(-1))
        );
        let (mut c, w) = system();
        c[2].unit.code = "mg".into();
        assert_eq!(kind(check(&c, &w, &[q(1); 3])), "unbalanced");
        c[2].unit.code = "g".into();
        c[2].scope.insert("book".into(), "other".into());
        assert_eq!(kind(check(&c, &w, &[q(1); 3])), "unbalanced");
        for cert in [vec![q(0); 3], vec![q(1); 2]] {
            assert_eq!(check(&c, &w, &cert), Err(Failure::Malformed));
        }
        let (c, mut w) = system();
        w[0].delta = Delta::Unknown("nonlinear multiplication".into());
        let res = check(&c, &w, &[q(1); 3]);
        assert!(matches!(res, Err(Failure::Unknown(r)) if r.contains("nonlinear")));
        assert!(Rational::new(1, 0).is_none() && Rational::new(2, -4) == Rational::new(-1, 2));
        let edges = (Rational::new(i64::MIN, i64::MIN), q(i64::MAX).add(q(1)));
        assert_eq!(edges, (Some(q(1)), None));
        assert_eq!(q(i64::MAX).mul(q(i64::MAX)), None);
        w[0].delta = Delta::Affine(vec![vec![q(0)]; 2]);
        assert_eq!(check(&c, &w, &[q(1); 3]), Err(Failure::Malformed));

        let c = keyed(&["from", "to"]);
        let res = check(&c, &[transfer(&c, &[])], &[q(1); 2]);
        assert!(
            matches!(&res, Err(Failure::Aliased { writer, column: 0, .. }) if writer == "transfer")
        );
        let cells = aliased(res);
        assert_eq!(cells.len(), 1);
        assert!(cells[0].coordinates == ["Bal[from]", "Bal[to]"] && cells[0].survivor.is_some());

        for (label, guards) in cases(POSITIVE) {
            assert_eq!(check_xfer(&c, &guards), "ok", "{label}");
        }
        for (label, guards) in negative_control_guards() {
            assert_eq!(check_xfer(&c, &guards), "aliased", "{label}");
        }
        let lower = |k: &str| CellKey::Computed(format!("lower(input.{k})"));
        let computed = ["from", "to"].map(|k| stored(&format!("Bal[{k}]"), "Account", lower(k)));
        let mut repeated = keyed(&["from", "to"]);
        set_cell(&mut repeated, 1, |cell| cell.key = input("from"));
        let ne_from_to = [guard_ne("from", "to")];
        for coords in [&computed[..], &repeated[..]] {
            assert_eq!(check_xfer(coords, &ne_from_to), "aliased");
        }
        let mut borrowed = transfer(&c, &[]);
        let guarded = action("guarded_transfer", &ne_from_to);
        borrowed.source = WriterSource::Action(BoundAction::of(&guarded));
        assert_eq!(check(&c, &[borrowed], &[q(1); 2]), Err(Failure::Malformed));
        let mut unbound = transfer(&c, &[]);
        unbound.source = WriterSource::Unbound;
        assert_eq!(kind(check(&c, &[unbound], &[q(1); 2])), "aliased");
        let bound = BoundAction::of(&action("transfer", &[]));
        assert_eq!(bound.action_id(), "transfer");
    }

    #[test]
    fn cons_bound_action_must_be_the_installed_revision() {
        let c = keyed(&["from", "to"]);
        let ne_from_to = guard_ne("from", "to");
        let unguarded = action("transfer", &[]);
        let mut forged = unguarded.clone();
        forged.preconditions.push(ne_from_to.clone());
        assert_eq!(pinned(&c, &forged, &pin(&unguarded)), "aliased");
        assert_eq!(pinned(&c, &forged, &InstalledActions::none()), "aliased");
        let guarded = action("transfer", &[ne_from_to.clone()]);
        assert_eq!(pinned(&c, &guarded, &pin(&guarded)), "ok");
        let set = include_str!("../../../norn-kernel/tests/fixtures/action-writer.json");
        let installed = InstalledActions::from_canonical_set(set).unwrap();
        let sources: Vec<serde_json::Value> = serde_json::from_str(set).unwrap();
        let payload =
            |s: &serde_json::Value| serde_json::from_value(s.get("payload")?.clone()).ok();
        let root: ActionRoot = sources.iter().find_map(payload).unwrap();
        let genuine = WriterSource::Action(BoundAction::of(&root));
        assert!(installed.guards(&genuine).is_some());
        let mut clone = root;
        clone.preconditions.push(ne_from_to);
        let cloned = WriterSource::Action(BoundAction::of(&clone));
        assert_eq!(installed.guards(&cloned), None);
        assert_eq!(installed.guards(&WriterSource::Unbound), None);
        let duplicate = InstalledActions::pin(&[action("t", &[]), action("t", &[])]);
        assert_eq!(duplicate, Err(Failure::Malformed));
        let garbage = InstalledActions::from_canonical_set("{}");
        assert_eq!(garbage, Err(Failure::Malformed));
    }

    #[test]
    fn cons_bound_action_digest_is_exact_not_nfc() {
        let (composed, decomposed) = ("\u{e9}", "e\u{301}");
        let digest = |root: &ActionRoot| BoundAction::of(root).digest;
        let c = keyed(&[decomposed, "to"]);
        let original = action("transfer", &[guard_ne(composed, "to")]);
        let edited = action("transfer", &[guard_ne(decomposed, "to")]);
        assert_ne!(digest(&original), digest(&edited));
        assert_eq!(pinned(&c, &edited, &pin(&original)), "aliased");
        assert_eq!(pinned(&c, &original, &pin(&original)), "aliased");
        assert_eq!(pinned(&c, &edited, &pin(&edited)), "ok");
        let c = keyed(&["from", "to"]);
        let literal = |right: &str| prog(&format!("'{composed}':t '{right}':t eq(0,1)"));
        let guard = |right: &str| action("transfer", &[guard_ne("from", "to"), literal(right)]);
        let (original, edited) = (guard(composed), guard(decomposed));
        assert_ne!(digest(&original), digest(&edited));
        assert_eq!(pinned(&c, &edited, &pin(&original)), "aliased");
    }

    #[test]
    fn cons_aliasing_canonical_storage_table() {
        let ne_from_to = [guard_ne("from", "to")];
        let fixed = |key: &str| CellKey::Fixed(key.into());
        let route = || CellKey::Computed("route(input.to)".into());
        let one_row = || {
            let wallet = stored("wallet_cash", "Wallet", fixed("cash"));
            vec![stored("cash", "Account", fixed("cash")), wallet]
        };
        let raise = |c: &[Coordinate]| writer("raise", &[&[1], &[0]], &c[..1], &[]);
        for (w0, at, key, w1, want) in [
            (0, 1, fixed("cash"), 1, "unlowerable"),
            (0, 1, route(), 1, "unlowerable"),
            (0, 0, route(), 1, "unlowerable"),
            (0, 1, input("to"), 1, "unlowerable"),
            (0, 1, fixed("bank"), 5, "ok"),
            (1, 1, fixed("cash"), 1, "unbalanced"),
        ] {
            let mut c = one_row();
            (c[0].weight, c[1].weight) = (q(w0), q(w1));
            set_cell(&mut c, at, |cell| cell.key = key);
            assert_eq!(kind(check(&c, &[raise(&c)], &[q(w0), q(w1)])), want);
        }
        let mut moved = one_row();
        set_cell(&mut moved, 1, |cell| cell.key = fixed("bank"));
        moved.push(stored("routed", "Wallet", route()));
        let mut shift = writer("shift", &[&[1], &[-1], &[0]], &moved[..2], &[]);
        shift.source = WriterSource::Unbound;
        assert_eq!(kind(check(&moved, &[shift.clone()], &[q(1); 3])), "ok");
        moved[2].weight = q(2);
        let res = check(&moved, &[shift], &[q(1), q(1), q(2)]);
        assert_eq!(kind(res), "unlowerable");

        let c3 = keyed(&["from", "to", "k"]);
        let touch = |g: &[CoreProgram]| writer("touch", &[&[-1, 0], &[1, 0], &[0, 0]], &c3, g);
        let cells = aliased(check(&c3, &[touch(&ne_from_to)], &[q(1); 3]));
        let survives = |cell: &AliasedCell| cell.survivor.as_deref() == Some("Bal[k]");
        assert!(cells.iter().any(survives));
        let all = prog("NE k:t ne(3,0) and(2,4) ne(3,1) and(5,6)");
        assert_eq!(check(&c3, &[touch(&[all])], &[q(1); 3]), Ok(()));
        for (dropped, want) in [("Bal[k]", Ok(())), ("Bal[to]", Err(Failure::Malformed))] {
            let mut w = touch(&ne_from_to);
            w.assigns.retain(|id| id != dropped);
            assert_eq!(check(&c3, &[w], &[q(1); 3]), want);
        }
        let wallet_to = stored("Wallet[to]", "Wallet", input("to"));
        let c_stor = vec![stored("Account[from]", "Account", input("from")), wallet_to];
        assert_eq!(check_xfer(&c_stor, &[]), "aliased");
        assert_eq!(check_xfer(&c_stor, &ne_from_to), "ok");
        for (object_type, root, member, want) in [
            ("Escrow", "Escrow", "balance", "ok"),
            ("Escrow", "Account", "held", "ok"),
            ("Account", "Party", "balance", "malformed"),
        ] {
            let mut c = c_stor.clone();
            set_cell(&mut c, 1, |cell| {
                (cell.object_type, cell.root) = (object_type.into(), root.into());
                cell.member = member.into();
            });
            assert_eq!(check_xfer(&c, &[]), want, "{object_type}.{root}.{member}");
        }
        let mut books = c_stor.clone();
        books[1].scope.insert("book".into(), "other".into());
        assert_eq!(check_xfer(&books, &[]), "unlowerable");
        assert_eq!(check_xfer(&books, &ne_from_to), "unbalanced");
        let mut mixed = c_stor;
        mixed[1].cell = None;
        assert_eq!(check_xfer(&mixed, &[]), "unlowerable");

        let two = one_row();
        let cells = aliased(check(&two, &[transfer(&two, &[])], &[q(1); 2]));
        assert_eq!(cells[0].coordinates, ["cash", "wallet_cash"]);
        for (key, guards, want) in [
            (fixed("cash"), ne_from_to.to_vec(), "aliased"),
            (fixed("bank"), Vec::new(), "ok"),
            (route(), Vec::new(), "aliased"),
            (input("to"), vec![prog("to:t 'cash':t ne(0,1)")], "aliased"),
        ] {
            let mut c = two.clone();
            set_cell(&mut c, 1, |cell| cell.key = key);
            assert_eq!(check_xfer(&c, &guards), want);
        }
    }

    #[test]
    fn cons_aliasing_partitions_and_bounds_table() {
        let partitions = |apart: &dyn Fn(usize, usize) -> bool| {
            key_partitions(&[0, 1, 2], apart, MAX_ALIAS_CASES).unwrap()
        };
        let expected = [
            vec![vec![0, 1, 2]],
            vec![vec![0, 1], vec![2]],
            vec![vec![0, 2], vec![1]],
            vec![vec![0], vec![1, 2]],
            vec![vec![0], vec![1], vec![2]],
        ];
        assert_eq!(partitions(&|_, _| false), expected);
        let apart = |x: usize, y: usize| matches!((x.min(y), x.max(y)), (0, 1) | (1, 2));
        let sparse = [expected[2].clone(), expected[4].clone()];
        assert_eq!(partitions(&apart), sparse);
        let cabc = keyed(&["a", "b", "c"]);
        let split = |guards: &[CoreProgram]| writer("split", CONVERT, &cabc, guards);
        let all = prog("a:t b:t ne(0,1) c:t ne(1,3) and(2,4) ne(0,3) and(5,6)");
        assert_eq!(check(&cabc, &[split(&[all])], &[q(1); 3]), Ok(()));
        for (spec, expected) in [
            ("a:t b:t ne(0,1) c:t ne(1,3) and(2,4)", ["Bal[a]", "Bal[c]"]),
            ("a:t b:t ne(0,1) | a:t c:t ne(0,1)", ["Bal[b]", "Bal[c]"]),
        ] {
            let cells = aliased(check(&cabc, &[split(&guards(spec))], &[q(1); 3]));
            assert_eq!(cells[0].coordinates, expected);
        }
        let cells = aliased(check(&cabc, &[split(&[])], &[q(1); 3]));
        assert_eq!(cells[0].coordinates, ["Bal[a]", "Bal[b]", "Bal[c]"]);

        let bindings = ["k0", "k1", "k2", "k3", "k4", "k5", "k6"];
        for (n, neg) in [(7_usize, -6_i64), (6, -5)] {
            let cn = keyed(&bindings[..n]);
            let first = [neg, 0];
            let mut delta: Vec<&[i64]> = vec![&[1, 0][..]; n];
            delta[0] = &first;
            let fan_out = writer("fan_out", &delta, &cn, &[]);
            assert_eq!(kind(check(&cn, &[fan_out], &vec![q(1); n])), "bound");
        }
        let mut uneven = keyed(&["from", "to"]);
        uneven[1].weight = q(2);
        let uneven_check = |w: Writer| kind(check(&uneven, &[w], &[q(1), q(2)]));
        assert_eq!(uneven_check(transfer(&uneven, &[])), "unlowerable");
        for extra in ["Bal[nowhere]", "Bal[to]"] {
            let mut w = transfer(&uneven, &[]);
            w.assigns.push(extra.into());
            assert_eq!(uneven_check(w), "malformed");
        }
    }

    proptest! {
        #[test]
        fn cons_linear_fractional_balance(n in -10000_i64..10000, d in 1_i64..10000, amount in -10000_i64..10000) {
            let r = Rational::new(n, d).unwrap();
            let neg = Rational::new(n.checked_neg().unwrap(), d).unwrap();
            prop_assert_eq!(r.add(neg), Some(q(0)));
            prop_assert_eq!(r.mul(q(amount)).unwrap().add(neg.mul(q(amount)).unwrap()), Some(q(0)));
            let (mut c, mut w) = system();
            let unit = Rational::new(1, d).unwrap();
            for coordinate in &mut c {
                coordinate.weight = unit;
            }
            prop_assert_eq!(check(&c, &w, &[unit; 3]), Ok(()));
            let Delta::Affine(delta) = &mut w[0].delta else { unreachable!() };
            delta[2][2] = q(amount);
            prop_assert_eq!(check(&c, &w, &[unit; 3]).is_ok(), amount == 0);
        }
    }
}
