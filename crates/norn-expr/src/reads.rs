//! Structural extraction of root dependencies from a typed [`CoreProgram`].
//!
//! Used by lineage compilers, action-derivation splitters, and checkers to
//! inspect read footprints directly from typed Core IR without text parsing.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath};
use norn_ir::v2::ty::CoreType;

/// Root fields a program may read, and whether it uses the whole root.
///
/// A whole-root read means consumers must union every available root field.
/// `fields` contains only first-level fields, even when a read traverses
/// deeper link hops.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpressionReads {
    /// First-level root fields read by the program.
    pub fields: BTreeSet<String>,
    /// The program reads or passes through the root as a whole.
    pub whole_root: bool,
}

/// Extracts first-level fields read from `root` in a typed [`CoreProgram`].
///
/// Both `Op::Read` and `Op::Exists` paths rooted at `root` contribute their
/// first segment (`hops[0]` when traversing links, otherwise `property`). A
/// parameter named `root` conservatively sets `whole_root`.
#[must_use]
pub fn program_reads(program: &CoreProgram, root: &str) -> ExpressionReads {
    let mut reads = ExpressionReads::default();
    if program.params.iter().any(|param| param.name == root) {
        reads.whole_root = true;
    }
    for path in program.read_paths() {
        if path.alias == root {
            let first = path
                .hops
                .first()
                .map_or_else(|| path.property.0, |hop| hop.0.clone());
            reads.fields.insert(first);
        }
    }
    reads
}

/// Extracts complete member paths rooted at `root` from a typed [`CoreProgram`].
///
/// An empty path represents a whole-root parameter dependency.
#[must_use]
pub fn program_read_paths(program: &CoreProgram, root: &str) -> BTreeSet<Vec<String>> {
    let mut paths = BTreeSet::new();
    if program.params.iter().any(|param| param.name == root) {
        paths.insert(Vec::new());
    }
    for path in program.read_paths() {
        if path.alias == root {
            paths.insert(path_segments(&path));
        }
    }
    paths
}

/// LAW-LINK-MANY-1: the projected element member paths each collection read
/// below `root` accesses, keyed by the collection's path below `root`.
///
/// A to-many read whose Core type is `List<Record { members }>` records each
/// projected member name; any other `List` element type fails closed by
/// recording the empty path so callers refuse what cannot be resolved.
#[must_use]
pub fn program_element_paths(
    program: &CoreProgram,
    root: &str,
) -> BTreeMap<Vec<String>, BTreeSet<Vec<String>>> {
    fn visit(block: &Block, root: &str, out: &mut BTreeMap<Vec<String>, BTreeSet<Vec<String>>>) {
        for binding in &block.lets {
            match &binding.op {
                Op::Read { path } if path.alias == root => {
                    if let CoreType::List { elem, .. } = &binding.ty {
                        let entry = out.entry(path_segments(path)).or_default();
                        match elem.as_ref() {
                            CoreType::Record { members } => {
                                for member in members.keys() {
                                    entry.insert(vec![member.clone()]);
                                }
                            }
                            CoreType::Bool
                            | CoreType::Int(_)
                            | CoreType::Decimal(_)
                            | CoreType::Quantity(_)
                            | CoreType::Currency
                            | CoreType::Text { .. }
                            | CoreType::Enum { .. }
                            | CoreType::Instant
                            | CoreType::Date
                            | CoreType::Duration
                            | CoreType::Option { .. }
                            | CoreType::List { .. }
                            | CoreType::JsonExt => {
                                entry.insert(Vec::new());
                            }
                        }
                    }
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, root, out);
                    visit(otherwise, root, out);
                }
                Op::Fold { step, .. } => visit(step, root, out),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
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
                | Op::Tally { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }

    let mut out = BTreeMap::new();
    visit(&program.body, root, &mut out);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit(guard, root, &mut out);
            }
            visit(&arm.body, root, &mut out);
        }
    }
    out
}

fn path_segments(path: &ReadPath) -> Vec<String> {
    let mut segments: Vec<String> = path.hops.iter().map(|hop| hop.0.clone()).collect();
    segments.push(path.property.0.clone());
    segments
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use norn_ir::v2::core::{Block, CoreProgram, Let, Op, Param, ReadPath};
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::{CoreType, IntRange};
    use norn_ir::{LinkId, PropertyId};

    use super::{ExpressionReads, program_element_paths, program_read_paths, program_reads};

    #[test]
    fn extracts_direct_hop_element_and_whole_root_reads() {
        let int_ty = CoreType::Int(IntRange { lo: 0, hi: 100 });
        let lines_ty = CoreType::List {
            elem: Box::new(CoreType::Record {
                members: BTreeMap::from([("amount".to_owned(), int_ty.clone())]),
            }),
            max_len: 32,
        };
        let mut params = IdxVec::new();
        assert!(
            params
                .push(Param {
                    name: "input".to_owned(),
                    ty: int_ty.clone(),
                })
                .is_ok()
        );
        let program = CoreProgram {
            params,
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty,
                        op: Op::Read {
                            path: ReadPath {
                                alias: "self".to_owned(),
                                hops: vec![LinkId("customer".to_owned())],
                                property: PropertyId("tier".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: lines_ty,
                        op: Op::Read {
                            path: ReadPath {
                                alias: "self".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("lines".to_owned()),
                            },
                        },
                    },
                ],
                result: ValueId::from_raw(0),
            },
        };

        for (alias, expected) in [
            (
                "self",
                ExpressionReads {
                    fields: BTreeSet::from(["customer".to_owned(), "lines".to_owned()]),
                    whole_root: false,
                },
            ),
            (
                "input",
                ExpressionReads {
                    fields: BTreeSet::new(),
                    whole_root: true,
                },
            ),
        ] {
            assert_eq!(program_reads(&program, alias), expected);
        }
        assert_eq!(
            program_read_paths(&program, "self"),
            BTreeSet::from([
                vec!["customer".to_owned(), "tier".to_owned()],
                vec!["lines".to_owned()],
            ])
        );
        assert_eq!(
            program_element_paths(&program, "self"),
            BTreeMap::from([(
                vec!["lines".to_owned()],
                BTreeSet::from([vec!["amount".to_owned()]]),
            )])
        );
    }
}
