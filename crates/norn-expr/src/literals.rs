//! Object/record constructions in a typed [`CoreProgram`].

use std::collections::BTreeMap;

use norn_ir::v2::core::{Block, CoreProgram, Literal, Op};
use norn_ir::v2::idx::ValueId;

/// The value of one constructed record field, as far as the Core program fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldValue {
    /// A constant string or enum literal.
    String(String),
    /// Anything else: computed, numeric, boolean, or nested value.
    Other,
}

/// One constructed record literal in a [`CoreProgram`]: every key in Core IR is
/// statically unique and literal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ObjectLiteral {
    /// Fields of the constructed record.
    pub fields: BTreeMap<String, FieldValue>,
}

/// Every `Op::Record` construction anywhere in `program`, including those nested
/// in conditionals, folds, and match-table arms, in block order.
#[must_use]
pub fn object_literals(program: &CoreProgram) -> Vec<ObjectLiteral> {
    fn visit(
        block: &Block,
        strings: &mut BTreeMap<ValueId, String>,
        found: &mut Vec<ObjectLiteral>,
    ) {
        for binding in &block.lets {
            match &binding.op {
                Op::Const {
                    value: Literal::Text(text) | Literal::Enum(text),
                } => {
                    strings.insert(binding.id, text.clone());
                }
                Op::Record { fields } => {
                    found.push(record_literal(fields, strings));
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    let mut then_strings = strings.clone();
                    visit(then, &mut then_strings, found);
                    let mut else_strings = strings.clone();
                    visit(otherwise, &mut else_strings, found);
                }
                Op::Fold { step, .. } => {
                    let mut step_strings = strings.clone();
                    visit(step, &mut step_strings, found);
                }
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

    let mut found = Vec::new();
    let mut strings = BTreeMap::new();
    visit(&program.body, &mut strings, &mut found);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                let mut guard_strings = BTreeMap::new();
                visit(guard, &mut guard_strings, &mut found);
            }
            let mut body_strings = BTreeMap::new();
            visit(&arm.body, &mut body_strings, &mut found);
        }
    }
    found
}

/// The command records a command-producing [`CoreProgram`] yields, when its
/// structure fixes them: a list construction (`Op::List`) of record
/// constructions (`Op::Record`) whose `kind` field is a literal string, or a
/// conditional (`Op::If`) whose every branch has that shape.
///
/// Anything that could construct a record list another way (a parameter, read,
/// fold, match table, or dynamic `kind`) returns `None`.
#[must_use]
pub fn command_records(program: &CoreProgram) -> Option<Vec<ObjectLiteral>> {
    let mut env = ShapeEnv::default();
    let mut records = Vec::new();
    collect_command_block(&program.body, &mut env, &mut records).then_some(records)
}

#[derive(Clone, Default)]
struct ShapeEnv {
    strings: BTreeMap<ValueId, String>,
    records: BTreeMap<ValueId, ObjectLiteral>,
    lists: BTreeMap<ValueId, Vec<ObjectLiteral>>,
}

fn collect_command_block(block: &Block, env: &mut ShapeEnv, out: &mut Vec<ObjectLiteral>) -> bool {
    for binding in &block.lets {
        match &binding.op {
            Op::Const {
                value: Literal::Text(text) | Literal::Enum(text),
            } => {
                env.strings.insert(binding.id, text.clone());
            }
            Op::Record { fields } => {
                let record = record_literal(fields, &env.strings);
                if matches!(record.fields.get("kind"), Some(FieldValue::String(_))) {
                    env.records.insert(binding.id, record);
                }
            }
            Op::List { items } => {
                let mut list = Vec::with_capacity(items.len());
                let mut fixed = true;
                for item in items {
                    if let Some(record) = env.records.get(item) {
                        list.push(record.clone());
                    } else {
                        fixed = false;
                        break;
                    }
                }
                if fixed {
                    env.lists.insert(binding.id, list);
                }
            }
            Op::ListConcat { lhs, rhs } => {
                if let (Some(left), Some(right)) = (env.lists.get(lhs), env.lists.get(rhs)) {
                    let mut combined = Vec::with_capacity(left.len().saturating_add(right.len()));
                    combined.extend(left.iter().cloned());
                    combined.extend(right.iter().cloned());
                    env.lists.insert(binding.id, combined);
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                let mut then_env = env.clone();
                let mut then_records = Vec::new();
                let mut else_env = env.clone();
                let mut else_records = Vec::new();
                if collect_command_block(then, &mut then_env, &mut then_records)
                    && collect_command_block(otherwise, &mut else_env, &mut else_records)
                {
                    then_records.extend(else_records);
                    env.lists.insert(binding.id, then_records);
                }
            }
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
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::ScaledBinary { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
    let Some(records) = env.lists.get(&block.result) else {
        return false;
    };
    out.extend(records.iter().cloned());
    true
}

fn record_literal(
    fields: &BTreeMap<String, ValueId>,
    strings: &BTreeMap<ValueId, String>,
) -> ObjectLiteral {
    let fields = fields
        .iter()
        .map(|(name, value)| {
            let field = strings
                .get(value)
                .map_or(FieldValue::Other, |text| FieldValue::String(text.clone()));
            (name.clone(), field)
        })
        .collect();
    ObjectLiteral { fields }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::PropertyId;
    use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadPath};
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::CoreType;

    use super::{FieldValue, command_records, object_literals};

    #[test]
    fn extracts_record_literals_and_fixed_command_shapes() {
        let text_ty = CoreType::Text { max_bytes: 32 };
        let rec_ty = CoreType::Record {
            members: BTreeMap::from([
                ("kind".to_owned(), text_ty.clone()),
                ("function".to_owned(), text_ty.clone()),
            ]),
        };
        let list_ty = CoreType::List {
            elem: Box::new(rec_ty.clone()),
            max_len: 4,
        };
        let program = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: text_ty.clone(),
                        op: Op::Const {
                            value: Literal::Text("perform".to_owned()),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: text_ty,
                        op: Op::Read {
                            path: ReadPath {
                                alias: "input".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("name".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: rec_ty,
                        op: Op::Record {
                            fields: BTreeMap::from([
                                ("kind".to_owned(), ValueId::from_raw(0)),
                                ("function".to_owned(), ValueId::from_raw(1)),
                            ]),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(3),
                        ty: list_ty,
                        op: Op::List {
                            items: vec![ValueId::from_raw(2)],
                        },
                    },
                ],
                result: ValueId::from_raw(3),
            },
        };

        let found = object_literals(&program);
        assert_eq!(found.len(), 1);
        for (field, expected) in [
            ("kind", FieldValue::String("perform".to_owned())),
            ("function", FieldValue::Other),
        ] {
            assert_eq!(
                found.first().and_then(|rec| rec.fields.get(field)),
                Some(&expected)
            );
        }
        assert_eq!(command_records(&program), Some(found));
    }
}
