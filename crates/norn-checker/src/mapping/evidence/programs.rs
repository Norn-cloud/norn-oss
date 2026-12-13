//! Typed Core program builders for reviewed identity and reference chunk profiles.

use norn_ir::PropertyId;
use norn_ir::mapping_evidence::{ReviewedKey, ReviewedReference};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;

use super::{IDENTITY_TEXT_MAX_BYTES, opt_text_ty, text_ty, validate_text_literal};

pub(super) fn identity_chunk_programs(
    keys: &[&ReviewedKey],
) -> Result<(CoreProgram, CoreProgram), String> {
    if keys.is_empty() {
        return Ok((
            crate::core_expr::core_bool_const(false),
            crate::core_expr::core_read_text("input", "name", IDENTITY_TEXT_MAX_BYTES),
        ));
    }
    Ok((identity_chunk_guard(keys)?, identity_chunk_subject(keys)?))
}

fn identity_chunk_guard(keys: &[&ReviewedKey]) -> Result<CoreProgram, String> {
    let mut guard_lets = vec![Let {
        id: ValueId::from_raw(0),
        ty: text_ty(),
        op: Op::Read {
            path: ReadPath {
                alias: "input".to_owned(),
                hops: Vec::new(),
                property: PropertyId("name".to_owned()),
            },
        },
    }];
    let mut next_id = 1_u32;
    let mut acc: Option<ValueId> = None;
    for key in keys {
        validate_text_literal(&key.external_key)?;
        let lit_id = ValueId::from_raw(next_id);
        next_id = next_id.saturating_add(1);
        guard_lets.push(Let {
            id: lit_id,
            ty: text_ty(),
            op: Op::Const {
                value: Literal::Text(key.external_key.clone()),
            },
        });
        let eq_id = ValueId::from_raw(next_id);
        next_id = next_id.saturating_add(1);
        guard_lets.push(Let {
            id: eq_id,
            ty: CoreType::Bool,
            op: Op::Bin {
                fun: BinOp::Eq,
                lhs: ValueId::from_raw(0),
                rhs: lit_id,
            },
        });
        acc = Some(if let Some(prev) = acc {
            let or_id = ValueId::from_raw(next_id);
            next_id = next_id.saturating_add(1);
            guard_lets.push(Let {
                id: or_id,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Or,
                    lhs: prev,
                    rhs: eq_id,
                },
            });
            or_id
        } else {
            eq_id
        });
    }
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: guard_lets,
            result: acc.unwrap_or_else(|| ValueId::from_raw(0)),
        },
    })
}

fn identity_chunk_subject(keys: &[&ReviewedKey]) -> Result<CoreProgram, String> {
    let mut subj_lets = vec![Let {
        id: ValueId::from_raw(0),
        ty: text_ty(),
        op: Op::Read {
            path: ReadPath {
                alias: "input".to_owned(),
                hops: Vec::new(),
                property: PropertyId("name".to_owned()),
            },
        },
    }];
    let mut subj_id = 1_u32;
    let mut last_block = {
        let last = keys.last().ok_or("empty identity chunk")?;
        validate_text_literal(&last.canonical_key)?;
        let id = ValueId::from_raw(subj_id);
        subj_id = subj_id.saturating_add(1);
        Block {
            lets: vec![Let {
                id,
                ty: text_ty(),
                op: Op::Const {
                    value: Literal::Text(last.canonical_key.clone()),
                },
            }],
            result: id,
        }
    };
    for key in keys.iter().take(keys.len().saturating_sub(1)).rev() {
        let ext_id = ValueId::from_raw(subj_id);
        subj_id = subj_id.saturating_add(1);
        subj_lets.push(Let {
            id: ext_id,
            ty: text_ty(),
            op: Op::Const {
                value: Literal::Text(key.external_key.clone()),
            },
        });
        let cond_id = ValueId::from_raw(subj_id);
        subj_id = subj_id.saturating_add(1);
        subj_lets.push(Let {
            id: cond_id,
            ty: CoreType::Bool,
            op: Op::Bin {
                fun: BinOp::Eq,
                lhs: ValueId::from_raw(0),
                rhs: ext_id,
            },
        });
        let then_id = ValueId::from_raw(subj_id);
        subj_id = subj_id.saturating_add(1);
        let then_block = Block {
            lets: vec![Let {
                id: then_id,
                ty: text_ty(),
                op: Op::Const {
                    value: Literal::Text(key.canonical_key.clone()),
                },
            }],
            result: then_id,
        };
        let if_id = ValueId::from_raw(subj_id);
        subj_id = subj_id.saturating_add(1);
        last_block = Block {
            lets: vec![Let {
                id: if_id,
                ty: text_ty(),
                op: Op::If {
                    cond: cond_id,
                    then: then_block,
                    otherwise: last_block,
                },
            }],
            result: if_id,
        };
    }
    subj_lets.extend(last_block.lets);
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: subj_lets,
            result: last_block.result,
        },
    })
}

pub(super) fn reference_chunk_program(
    references: &[&ReviewedReference],
    source: &SourceSchemaIr,
) -> Result<CoreProgram, String> {
    let mut lets = Vec::new();
    let mut next_id = 0_u32;
    let mut alloc = || {
        let id = ValueId::from_raw(next_id);
        next_id = next_id.saturating_add(1);
        id
    };
    let none_id = alloc();
    let mut acc_block = Block {
        lets: vec![Let {
            id: none_id,
            ty: opt_text_ty(),
            op: Op::Const {
                value: Literal::None,
            },
        }],
        result: none_id,
    };
    for reference in references.iter().rev() {
        validate_text_literal(&reference.canonical_key)?;
        let cond_id = emit_reference_eq(
            source,
            &reference.dataset,
            &reference.field,
            &reference.external_key,
            &mut lets,
            &mut alloc,
        )?;
        let full_cond = if let (Some(sel_field), Some(sel_val)) =
            (&reference.selector_field, &reference.selector_value)
        {
            let sel_cond = emit_reference_eq(
                source,
                &reference.dataset,
                sel_field,
                sel_val,
                &mut lets,
                &mut alloc,
            )?;
            let and_id = alloc();
            lets.push(Let {
                id: and_id,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::And,
                    lhs: cond_id,
                    rhs: sel_cond,
                },
            });
            and_id
        } else {
            cond_id
        };
        let then_id = alloc();
        let then_block = Block {
            lets: vec![Let {
                id: then_id,
                ty: opt_text_ty(),
                op: Op::Const {
                    value: Literal::Text(reference.canonical_key.clone()),
                },
            }],
            result: then_id,
        };
        let if_id = alloc();
        acc_block = Block {
            lets: vec![Let {
                id: if_id,
                ty: opt_text_ty(),
                op: Op::If {
                    cond: full_cond,
                    then: then_block,
                    otherwise: acc_block,
                },
            }],
            result: if_id,
        };
    }
    lets.extend(acc_block.lets);
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: acc_block.result,
        },
    })
}

fn emit_reference_eq(
    source: &SourceSchemaIr,
    dataset: &str,
    field: &str,
    expected: &str,
    lets: &mut Vec<Let>,
    alloc: &mut impl FnMut() -> ValueId,
) -> Result<ValueId, String> {
    validate_text_literal(expected)?;
    let required = source
        .field(dataset, field)
        .ok_or("reviewed reference source field missing")?
        .required
        == Some(true);
    let read_id = alloc();
    lets.push(Let {
        id: read_id,
        ty: if required { text_ty() } else { opt_text_ty() },
        op: Op::Read {
            path: ReadPath {
                alias: "input".to_owned(),
                hops: Vec::new(),
                property: PropertyId(field.to_owned()),
            },
        },
    });
    let lit_id = alloc();
    lets.push(Let {
        id: lit_id,
        ty: text_ty(),
        op: Op::Const {
            value: Literal::Text(expected.to_owned()),
        },
    });
    if required {
        let eq_id = alloc();
        lets.push(Let {
            id: eq_id,
            ty: CoreType::Bool,
            op: Op::Bin {
                fun: BinOp::Eq,
                lhs: read_id,
                rhs: lit_id,
            },
        });
        Ok(eq_id)
    } else {
        let is_some_id = alloc();
        lets.push(Let {
            id: is_some_id,
            ty: CoreType::Bool,
            op: Op::Un {
                fun: norn_ir::v2::core::UnOp::IsSome,
                arg: read_id,
            },
        });
        let unwrap_id = alloc();
        let eq_id = alloc();
        let false_id = alloc();
        let if_id = alloc();
        lets.push(Let {
            id: if_id,
            ty: CoreType::Bool,
            op: Op::If {
                cond: is_some_id,
                then: Block {
                    lets: vec![
                        Let {
                            id: unwrap_id,
                            ty: text_ty(),
                            op: Op::Unwrap { value: read_id },
                        },
                        Let {
                            id: eq_id,
                            ty: CoreType::Bool,
                            op: Op::Bin {
                                fun: BinOp::Eq,
                                lhs: unwrap_id,
                                rhs: lit_id,
                            },
                        },
                    ],
                    result: eq_id,
                },
                otherwise: Block {
                    lets: vec![Let {
                        id: false_id,
                        ty: CoreType::Bool,
                        op: Op::Const {
                            value: Literal::Bool(false),
                        },
                    }],
                    result: false_id,
                },
            },
        });
        Ok(if_id)
    }
}
