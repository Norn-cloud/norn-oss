use std::collections::BTreeMap;

use norn_ir::v2::core::{Block, Let, ListQuery, Literal, Op};
use norn_ir::v2::ty::{CoreType, IntRange};
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, Lowered, constant, ill_typed, lit};
use crate::compiler::types::CompileError;
use crate::compiler::v2::lambda::{DESTRUCTURED, lambda};

fn scalar(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::Int(_)
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
            | CoreType::Bool
    )
}

fn compatible(row: &CoreType, key: &CoreType) -> bool {
    match (row, key) {
        (CoreType::Record { members }, CoreType::Record { members: fields }) => {
            !fields.is_empty()
                && fields.iter().all(|(name, ty)| {
                    scalar(ty)
                        && members
                            .get(name)
                            .is_some_and(|member| compatible(member, ty))
                })
        }
        (CoreType::Int(_), CoreType::Int(_)) | (CoreType::Text { .. }, CoreType::Text { .. }) => {
            true
        }
        _ => scalar(row) && row == key,
    }
}

impl Core<'_> {
    fn list_fields(
        &self,
        elem: &CoreType,
        node: P<Node>,
    ) -> Result<(Vec<String>, CoreType), CompileError> {
        let CoreType::Record { members } = elem else {
            return Err(ill_typed(node, "a record projection"));
        };
        let mut selected = BTreeMap::new();
        for field in self.scope.list(node)? {
            let name = self.scope.string(field)?;
            let ty = members
                .get(name)
                .filter(|ty| scalar(ty))
                .ok_or_else(|| ill_typed(field, "a projected scalar field"))?;
            if selected.insert(name.to_owned(), ty.clone()).is_some() {
                return Err(CompileError::new(
                    "NORN-V2-TYPE",
                    "repeated list field",
                    field,
                ));
            }
        }
        if selected.is_empty() {
            return Err(CompileError::new(
                "NORN-V2-TYPE",
                "select at least one list field",
                node,
            ));
        }
        Ok((
            selected.keys().cloned().collect(),
            CoreType::Record { members: selected },
        ))
    }

    pub(super) fn list_query(
        &mut self,
        name: &str,
        args: &[P<Node>],
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let [source, rest @ ..] = args else {
            return Err(ill_typed(at, "a list query"));
        };
        let (list, list_ty) = self.lower(*source, depth)?;
        let CoreType::List { elem, max_len } = list_ty else {
            return Err(ill_typed(*source, "a list query"));
        };
        let (query, ty) = match (name, rest) {
            ("at", [position]) => {
                let (index, ty) = self.lower(*position, depth)?;
                if !matches!(ty, CoreType::Int(_)) || matches!(*elem, CoreType::Option { .. }) {
                    return Err(ill_typed(at, "E.at"));
                }
                (ListQuery::At { index }, CoreType::Option { inner: elem })
            }
            ("hasKey" | "lookup", [operand, fields @ ..]) => {
                let (key, ty) = self.lower(*operand, depth)?;
                if !compatible(&elem, &ty) {
                    return Err(ill_typed(*operand, "a list key"));
                }
                match (name, fields) {
                    ("hasKey", []) => (ListQuery::HasKey { key }, CoreType::Bool),
                    ("lookup", [projection]) => {
                        let (select, output) = self.list_fields(&elem, *projection)?;
                        (
                            ListQuery::Lookup { key, select },
                            CoreType::Option {
                                inner: Box::new(output),
                            },
                        )
                    }
                    _ => return Err(ill_typed(at, "a list lookup")),
                }
            }
            ("distinctCount", [projection]) => {
                let (fields, _) = self.list_fields(&elem, *projection)?;
                (
                    ListQuery::DistinctCount { fields },
                    CoreType::Int(IntRange {
                        lo: 0,
                        hi: i64::from(max_len),
                    }),
                )
            }
            _ => return Err(ill_typed(at, "a list query")),
        };
        self.bind(ty, Op::ListQuery { list, query }, at)
    }

    pub(super) fn agree_by(
        &mut self,
        source: P<Node>,
        projection: P<Node>,
        step_node: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (list, ty) = self.lower(source, depth)?;
        let CoreType::List { elem, .. } = ty else {
            return Err(ill_typed(source, "E.agreeBy"));
        };
        let (fields, _) = self.list_fields(&elem, projection)?;
        let body = lambda(self.scope, step_node)?;
        let name = body.param;
        if name == DESTRUCTURED
            || !body.locals.is_empty()
            || Some(name) == self.env.ctx
            || self.env.members.contains_key(name)
            || self.env.aliases.contains_key(name)
            || self.env.locals.contains_key(name)
            || self.fold_param(name).is_some()
        {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "E.agreeBy takes one fresh row name and a when/value expression",
                body.node,
            ));
        }
        let item = self.fresh(at)?;
        self.folds.push((name, item, *elem));
        let outer = std::mem::take(&mut self.lets);
        let label = self.group_label(body.result, depth);
        let lets = std::mem::replace(&mut self.lets, outer);
        self.folds.pop();
        let (result, _) = label?;
        let step = Block { lets, result };
        self.bind(
            CoreType::Bool,
            Op::AgreeBy {
                list,
                fields,
                elem: item,
                step,
            },
            at,
        )
    }

    fn group_label(&mut self, node: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let label = self
            .scope
            .record(node, &["when", "value"], &["when", "value"])?;
        let (cond, condition) = self.lower(label.require("when")?, depth)?;
        lit::boolean(&condition, node)?;
        let (then, ty) = self.block(label.require("value")?, depth)?;
        if !scalar(&ty)
            && !matches!(&ty, CoreType::Record { members } if !members.is_empty() && members.values().all(scalar))
        {
            return Err(ill_typed(node, "a group label"));
        }
        let ty = CoreType::Option {
            inner: Box::new(ty),
        };
        let id = self.fresh(node)?;
        let otherwise = Block {
            lets: vec![Let {
                id,
                ty: ty.clone(),
                op: constant(Literal::None),
            }],
            result: id,
        };
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
            node,
        )
    }
}
