use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ActionContractV2, ActionVersionV2, BindingMode, ResourceBinding};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxOverflow, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, ObjectTypeName, PropertyId, SliceDeclaration, SliceKey};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, Registry, object_ref, rule_payload, snake};
use super::dx_policy::action_ref;
use super::model::{
    ActionDecl, DomainDecl, GuardDecl, ObjectDecl, PropertyDecl, ReceiptDecl, RefusalDecl,
    WriteDecl,
};
use super::syntax::{Namespace, Record, Scope};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const MAX_BYTES: u32 = 32_768;
const RECORD: &str = "record";
const TEXT: &str = "text";
const UNCHANGED: &str = "prose_unchanged";
const PURPOSE: &str = "prose_edit";

pub(super) fn prose_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-PROSE", message, node)
}

pub(super) fn prose_type(scope: &Scope, spec: P<Node>) -> Result<CoreType, CompileError> {
    let record = scope.record(spec, &["maxBytes"], &["maxBytes"])?;
    let node = record.require("maxBytes")?;
    let stated = scope.integer(node)?;
    u32::try_from(stated)
        .ok()
        .filter(|max| (1..=MAX_BYTES).contains(max))
        .map(|max_bytes| CoreType::Text { max_bytes })
        .ok_or_else(|| {
            prose_error(
                node,
                format!("T.prose holds 1 to {MAX_BYTES} bytes, not {stated}"),
            )
        })
}

pub(super) fn refuse(
    decl: Option<&ObjectDecl>,
    field: &str,
    role: &str,
    at: P<Node>,
) -> Result<(), CompileError> {
    let prose = decl
        .and_then(|decl| decl.properties.get(field))
        .is_some_and(|property| property.prose);
    if prose {
        return Err(prose_error(
            at,
            format!("{field:?} is T.prose, which people edit as running text; {role} needs T.text"),
        ));
    }
    Ok(())
}

pub(super) fn check(decl: &ObjectDecl, record: &Record, spec: P<Node>) -> Result<(), CompileError> {
    if let Some(field) = decl
        .presentation
        .as_ref()
        .and_then(|presentation| presentation.title_property.as_deref())
    {
        let at = record.get("titleProperty").unwrap_or(spec);
        refuse(Some(decl), field, "the display name", at)?;
    }
    for (field, property) in decl.properties.iter().filter(|(_, own)| own.prose) {
        if labels(decl, property).len() > 1 {
            return Err(prose_error(
                spec,
                format!(
                    "{field:?} of {} is T.prose under several markings; its edit action can release only one, so protect it with a single marking",
                    decl.name.0
                ),
            ));
        }
    }
    Ok(())
}

fn labels<'a>(decl: &'a ObjectDecl, property: &'a PropertyDecl) -> BTreeSet<&'a MarkingId> {
    decl.markings.iter().chain(&property.markings).collect()
}

fn edit_id(object: &ObjectTypeName, field: &str) -> String {
    let (namespace, local) = object.0.rsplit_once('.').unwrap_or_default();
    format!("{namespace}.{}.{field}.edit", snake(local))
}

pub(super) fn action_refs(
    scope: &Scope,
    registry: &Registry,
    item: P<Node>,
    actions: &mut Vec<String>,
) -> Result<(), CompileError> {
    let Some((Namespace::Norn, "edits", call)) = scope.builder_call(item) else {
        actions.push(action_ref(scope, registry, item)?);
        return Ok(());
    };
    let (object, field) = match call.as_call_expression().arguments().nodes() {
        [object] => (*object, None),
        [object, field] => (*object, Some(scope.string(*field)?)),
        _ => {
            return Err(prose_error(
                call,
                "Norn.edits(object, field?) takes a Norn.object binding and an optional field name",
            ));
        }
    };
    let name = object_ref(scope, registry, object)?;
    let ids: Vec<String> = registry
        .local_object(&name.0)
        .filter(|decl| !decl.immutable)
        .into_iter()
        .flat_map(|decl| &decl.properties)
        .filter(|(id, property)| {
            property.prose && !property.create_only && field.is_none_or(|only| only == id.as_str())
        })
        .map(|(id, _)| edit_id(&name, id))
        .collect();
    if ids.is_empty() {
        let wanted = field.map_or_else(
            || "no T.prose property".to_owned(),
            |only| format!("no T.prose property {only:?}"),
        );
        return Err(prose_error(
            call,
            format!("{} declares {wanted} in this module", name.0),
        ));
    }
    for id in ids {
        if !actions.contains(&id) {
            actions.push(id);
        }
    }
    Ok(())
}

pub(super) fn edits(
    registry: &Registry,
    object: &ObjectDecl,
    at: P<Node>,
) -> Result<Vec<(String, Declared)>, CompileError> {
    let namespace = object.name.0.rsplit_once('.').map(|(owner, _)| owner);
    let Some(domain) = registry
        .locals
        .domains
        .values()
        .find(|domain| Some(domain.namespace.as_str()) == namespace)
    else {
        return Ok(Vec::new());
    };
    if object.immutable {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (field, property) in object
        .properties
        .iter()
        .filter(|(_, own)| own.prose && !own.create_only)
    {
        if let Some(max_bytes) = text_bytes(&property.ty) {
            let marking = labels(object, property).into_iter().next();
            let stored = (field.as_str(), &property.ty, max_bytes);
            let declared = edit(domain, object, stored, marking)
                .map_err(|error| prose_error(at, error.to_string()))?;
            out.push((field.clone(), declared));
        }
    }
    if !out.is_empty() {
        let code = format!("{}.{UNCHANGED}", domain.namespace);
        let refusal = RefusalDecl {
            code: code.clone(),
            category: "precondition".to_owned(),
            message: Some("The text is unchanged.".to_owned()),
            payload: BTreeMap::new(),
        };
        out.push((
            UNCHANGED.to_owned(),
            Declared {
                kind: DefinitionKind::Refusal,
                id: code,
                payload: Payload::Refusal(refusal),
                cores: Vec::new(),
            },
        ));
    }
    Ok(out)
}

fn text_bytes(ty: &CoreType) -> Option<u32> {
    let inner = if let CoreType::Option { inner } = ty {
        inner.as_ref()
    } else {
        ty
    };
    if let CoreType::Text { max_bytes } = inner {
        Some(*max_bytes)
    } else {
        None
    }
}

fn edit(
    domain: &DomainDecl,
    object: &ObjectDecl,
    (field, stored, max_bytes): (&str, &CoreType, u32),
    marking: Option<&MarkingId>,
) -> Result<Declared, IdxOverflow> {
    let id = edit_id(&object.name, field);
    let refusal = format!("{}.{UNCHANGED}", domain.namespace);
    let inputs = BTreeMap::from([(TEXT.to_owned(), CoreType::Text { max_bytes })]);
    let slice = vec![SliceDeclaration {
        name: RECORD.to_owned(),
        object_type: object.name.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    let guard_id = format!("{id}.refuse.{UNCHANGED}");
    let guard = program(&inputs, unchanged(field, stored, max_bytes, marking))?;
    let write_id = format!("{id}.write.{RECORD}.{field}");
    let write = program(&inputs, given(max_bytes))?;
    let payload = |rule_id: &str, output: CoreType, core: &CoreProgram| {
        rule_payload(rule_id, inputs.clone(), output, slice.clone(), core)
    };
    let action = ActionDecl {
        contract: ActionContractV2 {
            action_id: id.clone(),
            action_version: ActionVersionV2::V2,
            bindings: vec![ResourceBinding {
                name: RECORD.to_owned(),
                object_type: object.name.clone(),
                mode: BindingMode::Pin,
                object_id_field: None,
            }],
            preflight_only: false,
            global: false,
        },
        writes: vec![WriteDecl {
            binding: RECORD.to_owned(),
            object_type: object.name.clone(),
            property: PropertyId(field.to_owned()),
            rule: payload(&write_id, stored.clone(), &write),
        }],
        preconditions: vec![GuardDecl {
            refusal: refusal.clone(),
            rule: payload(&guard_id, CoreType::Bool, &guard),
            payload: BTreeMap::new(),
        }],
        refusals: vec![refusal],
        access: domain.access.clone(),
        scope: domain.scope.clone(),
        timezone: domain.timezone.clone(),
        system_params: BTreeMap::new(),
        link_writes: Vec::new(),
        transfers: Vec::new(),
        commands: Vec::new(),
        timers: Vec::new(),
        accept_receipt: None,
        owned_rows: Vec::new(),
        distinct_from: Vec::new(),
        confidential_outcome: Vec::new(),
        review: None,
        decision_basis: None,
        count_binding: None,
        authority: None,
        reverses: None,
        prose: Some(PropertyId(field.to_owned())),
        input_schema: inputs,
        slice,
    };
    Ok(Declared {
        kind: DefinitionKind::Action,
        id,
        payload: Payload::ActionDecl(Box::new(action)),
        cores: vec![(write_id, write), (guard_id, guard)],
    })
}

fn program(inputs: &BTreeMap<String, CoreType>, body: Block) -> Result<CoreProgram, IdxOverflow> {
    let mut params = IdxVec::new();
    for (name, ty) in inputs {
        params.push(Param {
            name: name.clone(),
            ty: ty.clone(),
        })?;
    }
    Ok(CoreProgram {
        params,
        tables: IdxVec::new(),
        body,
    })
}

fn bind(raw: u32, ty: CoreType, op: Op) -> Let {
    Let {
        id: ValueId::from_raw(raw),
        ty,
        op,
    }
}

fn given(max_bytes: u32) -> Block {
    let param = Op::Param {
        param: ParamId::from_raw(0),
    };
    Block {
        lets: vec![bind(0, CoreType::Text { max_bytes }, param)],
        result: ValueId::from_raw(0),
    }
}

fn empty(raw: u32) -> Block {
    let value = Op::Const {
        value: Literal::Text(String::new()),
    };
    Block {
        lets: vec![bind(raw, CoreType::Text { max_bytes: 0 }, value)],
        result: ValueId::from_raw(raw),
    }
}

fn unchanged(field: &str, stored: &CoreType, max_bytes: u32, marking: Option<&MarkingId>) -> Block {
    let text = CoreType::Text { max_bytes };
    let read = Op::Read {
        path: ReadPath {
            alias: RECORD.to_owned(),
            hops: Vec::new(),
            property: PropertyId(field.to_owned()),
        },
    };
    let mut lets = vec![bind(0, stored.clone(), read)];
    let (current, input, same, released) = if let CoreType::Option { .. } = stored {
        let present = Op::Un {
            fun: UnOp::IsSome,
            arg: ValueId::from_raw(0),
        };
        let unwrap = Op::Unwrap {
            value: ValueId::from_raw(0),
        };
        let current = Op::If {
            cond: ValueId::from_raw(1),
            then: Block {
                lets: vec![bind(2, text.clone(), unwrap)],
                result: ValueId::from_raw(2),
            },
            otherwise: empty(3),
        };
        lets.push(bind(1, CoreType::Bool, present));
        lets.push(bind(4, text.clone(), current));
        (4, 5, 6, 7)
    } else {
        (0, 1, 2, 3)
    };
    let param = Op::Param {
        param: ParamId::from_raw(0),
    };
    let equal = Op::Bin {
        fun: BinOp::Eq,
        lhs: ValueId::from_raw(current),
        rhs: ValueId::from_raw(input),
    };
    lets.push(bind(input, text, param));
    lets.push(bind(same, CoreType::Bool, equal));
    let result = marking.map_or(same, |marking| {
        let release = Op::Declassify {
            value: ValueId::from_raw(same),
            rule: format!("{}/{PURPOSE}", marking.0),
        };
        lets.push(bind(released, CoreType::Bool, release));
        released
    });
    Block {
        lets,
        result: ValueId::from_raw(result),
    }
}

pub(super) fn blanks(
    registry: &Registry,
    contract: &ActionContractV2,
    params: &BTreeMap<String, CoreType>,
    slice: &[SliceDeclaration],
    written: &[WriteDecl],
    receipt: Option<&ReceiptDecl>,
    at: P<Node>,
) -> Result<Vec<(WriteDecl, CoreProgram)>, CompileError> {
    let mut out = Vec::new();
    for binding in &contract.bindings {
        if binding.mode != BindingMode::Produce {
            continue;
        }
        let decl = registry.local_or_base_object(&binding.object_type.0);
        let receipt = receipt.filter(|receipt| receipt.binding == binding.name);
        for (field, property) in decl.into_iter().flat_map(|decl| &decl.properties) {
            let received = receipt.is_some_and(|receipt| {
                receipt.digest_property.0 == *field || receipt.result_bindings.contains_key(field)
            });
            let filled = received
                || written
                    .iter()
                    .any(|write| write.binding == binding.name && write.property.0 == *field);
            if !property.prose || filled || !matches!(property.ty, CoreType::Text { .. }) {
                continue;
            }
            let core =
                program(params, empty(0)).map_err(|error| prose_error(at, error.to_string()))?;
            let rule_id = format!("{}.write.{}.{field}", contract.action_id, binding.name);
            let rule = rule_payload(
                &rule_id,
                params.clone(),
                property.ty.clone(),
                slice.to_vec(),
                &core,
            );
            out.push((
                WriteDecl {
                    binding: binding.name.clone(),
                    object_type: binding.object_type.clone(),
                    property: PropertyId(field.clone()),
                    rule,
                },
                core,
            ));
        }
    }
    Ok(out)
}
