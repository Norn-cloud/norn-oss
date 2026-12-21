use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{Decimal, DecimalLiteral, PropertyId, SliceDeclaration, SliceKey};
use serde_json::Value;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::anf::SettingConst;
use super::dx::{
    Declared, Registry, local_id, marking_id, name_error, names, object_ref, rule_payload,
    value_type,
};
use super::expr::is_iso_date;
use super::model::{AccessDecl, DomainDecl, LedgerDecl, SettingDecl};
use super::syntax::{Scope, decimal_scale, is_dotted_id, is_member_id};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const SETTING_MEMBERS: [&str; 5] = ["key", "type", "value", "effectiveFrom", "effectiveTo"];
const LEDGER_MEMBERS: [&str; 5] = ["id", "on", "quantity", "unit", "negative"];
const ACCESS_MEMBERS: [&str; 7] = [
    "id",
    "roles",
    "grants",
    "reveal",
    "declassify",
    "abac",
    "separationOfDuties",
];
const ROW: &str = "row";

pub(super) fn setting_decl(
    scope: &Scope,
    registry: &mut Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let decl = setting(scope, registry, domain, spec)?;
    let constant = SettingConst {
        key: decl.key.clone(),
        ty: decl.ty.clone(),
        value: literal(&decl.ty, &decl.value),
    };
    registry
        .locals
        .settings
        .insert(binding.to_owned(), constant);
    Ok(declared(
        DefinitionKind::Setting,
        decl.key.clone(),
        Payload::Setting(decl),
    ))
}

pub(super) fn ledger_decl(
    scope: &Scope,
    registry: &mut Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let (decl, core) = ledger(scope, registry, domain, spec)?;
    registry
        .locals
        .ledgers
        .insert(binding.to_owned(), decl.clone());
    let mut out = declared(
        DefinitionKind::Ledger,
        decl.id.clone(),
        Payload::Ledger(Box::new(decl)),
    );
    out.cores.extend(core);
    Ok(out)
}

pub(super) fn access_decl(
    scope: &Scope,
    registry: &mut Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let decl = access(scope, registry, domain, spec)?;
    if let Some(conflict) = super::dx_abac::conflict(registry, &decl) {
        return Err(CompileError::new("NORN-V2-ACCESS", conflict, spec));
    }
    registry.locals.access.push(decl.clone());
    Ok(declared(
        DefinitionKind::Access,
        decl.policy_id.clone(),
        Payload::Access(decl),
    ))
}

const fn declared(kind: DefinitionKind, id: String, payload: Payload) -> Declared {
    Declared {
        kind,
        id,
        payload,
        cores: Vec::new(),
    }
}

fn setting(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<SettingDecl, CompileError> {
    let record = scope.record(
        spec,
        &SETTING_MEMBERS,
        &["key", "type", "value", "effectiveFrom"],
    )?;
    let key = local_id(scope, domain, record.require("key")?)?;
    let ty = value_type(scope, registry, record.require("type")?)?;
    let value = setting_value(scope, &ty, record.require("value")?)?;
    let effective_from = instant(scope, record.require("effectiveFrom")?)?;
    let effective_to = match record.get("effectiveTo") {
        Some(node) => {
            let to = instant(scope, node)?;
            if to <= effective_from {
                return Err(CompileError::new(
                    "NORN-V2-SETTING",
                    "effectiveTo must come after effectiveFrom",
                    node,
                ));
            }
            Some(to)
        }
        None => None,
    };
    Ok(SettingDecl {
        key,
        ty,
        value,
        effective_from,
        effective_to,
        version: domain.version.clone(),
    })
}

fn literal(ty: &CoreType, value: &Value) -> Option<Literal> {
    let text = value.as_str().map(str::to_owned);
    match ty {
        CoreType::Bool => value.as_bool().map(Literal::Bool),
        CoreType::Int(_) => text?.parse().ok().map(Literal::Int),
        CoreType::Decimal(spec) => {
            let mut text = text?;
            let missing = usize::from(spec.scale).checked_sub(decimal_scale(&text))?;
            if missing > 0 && decimal_scale(&text) == 0 {
                text.push('.');
            }
            text.extend(std::iter::repeat_n('0', missing));
            Some(Literal::Decimal(DecimalLiteral(text)))
        }
        CoreType::Enum { .. } => text.map(Literal::Enum),
        CoreType::Text { .. } => text.map(Literal::Text),
        CoreType::Date => text.map(Literal::Date),
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::Quantity(_)
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn setting_value(scope: &Scope, ty: &CoreType, node: P<Node>) -> Result<Value, CompileError> {
    let out_of_type = || {
        CompileError::new(
            "NORN-V2-SETTING",
            "the setting value is outside its declared type",
            node,
        )
    };
    match ty {
        CoreType::Bool => scope.boolean(node).map(Value::Bool),
        CoreType::Int(IntRange { lo, hi }) => {
            let value = scope.integer(node)?;
            (*lo..=*hi)
                .contains(&value)
                .then(|| Value::String(value.to_string()))
                .ok_or_else(out_of_type)
        }
        CoreType::Decimal(spec) => {
            let literal = scope.decimal(node)?;
            let parse = |text: &str| Decimal::parse(text).map_err(|_invalid| out_of_type());
            let value = parse(literal.as_str())?;
            let fits = decimal_scale(literal.as_str()) <= usize::from(spec.scale)
                && parse(spec.lo.as_str())? <= value
                && value <= parse(spec.hi.as_str())?;
            fits.then_some(Value::String(literal.0))
                .ok_or_else(out_of_type)
        }
        CoreType::Enum { values } => {
            let text = scope.string(node)?;
            values
                .contains(text)
                .then(|| Value::String(text.to_owned()))
                .ok_or_else(out_of_type)
        }
        CoreType::Text { max_bytes } => {
            let text = scope.string(node)?;
            (u32::try_from(text.len()).is_ok_and(|len| len <= *max_bytes))
                .then(|| Value::String(text.to_owned()))
                .ok_or_else(out_of_type)
        }
        CoreType::Date => {
            let text = scope.string(node)?;
            is_iso_date(text)
                .then(|| Value::String(text.to_owned()))
                .ok_or_else(out_of_type)
        }
        CoreType::Currency => {
            let text = scope.string(node)?;
            norn_ir::is_currency_code(text)
                .then(|| Value::String(text.to_owned()))
                .ok_or_else(out_of_type)
        }
        CoreType::Instant | CoreType::Duration => scope
            .string(node)
            .map(|text| Value::String(text.to_owned())),
        CoreType::Quantity(_)
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(CompileError::new(
            "NORN-V2-SETTING",
            "a setting holds a boolean, number, enum, text, date, instant, duration or currency",
            node,
        )),
    }
}

fn instant(scope: &Scope, node: P<Node>) -> Result<String, CompileError> {
    let text = scope.string(node)?;
    if is_iso_date(text) {
        return Ok(format!("{text}T00:00:00Z"));
    }
    let utc = text.split_once('T').is_some_and(|(date, time)| {
        let clock = time.strip_suffix('Z').unwrap_or_default();
        let parts: Vec<&str> = clock.split(':').collect();
        is_iso_date(date)
            && parts.len() == 3
            && parts
                .iter()
                .all(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()))
    });
    if utc {
        Ok(text.to_owned())
    } else {
        Err(CompileError::new(
            "NORN-V2-SETTING",
            format!("{text:?} is not a YYYY-MM-DD date or a YYYY-MM-DDTHH:MM:SSZ instant"),
            node,
        ))
    }
}

fn ledger(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<(LedgerDecl, Option<(String, CoreProgram)>), CompileError> {
    let record = scope.record(spec, &LEDGER_MEMBERS, &["id", "on", "quantity"])?;
    let id = local_id(scope, domain, record.require("id")?)?;
    let on_node = record.require("on")?;
    let object_type = object_ref(scope, registry, on_node)?;
    let Some(decl) = registry.local_object(&object_type.0) else {
        return Err(CompileError::new(
            "NORN-V2-LEDGER",
            format!(
                "ledger {id} tracks {}, which no Norn.object of this module declares",
                object_type.0
            ),
            on_node,
        ));
    };
    let quantity_node = record.require("quantity")?;
    let quantity = scope.string(quantity_node)?;
    let property = decl
        .properties
        .get(quantity)
        .filter(|prop| matches!(prop.ty, CoreType::Int(_) | CoreType::Decimal(_)))
        .ok_or_else(|| {
            CompileError::new(
                "NORN-V2-LEDGER",
                format!(
                    "{quantity:?} is not an int or decimal property of {}",
                    object_type.0
                ),
                quantity_node,
            )
        })?;
    if !matches!(
        property.contract.additivity,
        norn_ir::PropertyAdditivity::Undeclared {} | norn_ir::PropertyAdditivity::Additive {}
    ) {
        return Err(CompileError::new(
            "NORN-V2-LEDGER",
            "a ledger quantity requires additive aggregation",
            quantity_node,
        ));
    }
    let ty = property.ty.clone();
    let unit = match record.get("unit") {
        Some(node) => {
            let unit = scope.string(node)?;
            if !is_member_id(unit) {
                return Err(name_error(node, unit));
            }
            Some(unit.to_owned())
        }
        None => None,
    };
    let negative = match record.get("negative") {
        Some(node) => scope.boolean(node)?,
        None => false,
    };
    let mut decl = LedgerDecl {
        id: id.clone(),
        object_type: object_type.clone(),
        property: PropertyId(quantity.to_owned()),
        unit,
        negative,
        law: None,
    };
    if negative {
        return Ok((decl, None));
    }
    let rule_id = format!("{id}.non_negative");
    let core = non_negative(quantity, ty);
    let slice = vec![SliceDeclaration {
        name: ROW.to_owned(),
        object_type,
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    decl.law = Some(rule_payload(
        &rule_id,
        BTreeMap::new(),
        CoreType::Bool,
        slice,
        &core,
    ));
    Ok((decl, Some((rule_id, core))))
}

fn non_negative(quantity: &str, ty: CoreType) -> CoreProgram {
    let (zero_ty, zero) = if let CoreType::Int(_) = &ty {
        (CoreType::Int(IntRange { lo: 0, hi: 0 }), Literal::Int(0))
    } else {
        let literal = DecimalLiteral("0".to_owned());
        let zero_ty = CoreType::Decimal(Box::new(DecimalTy {
            scale: 0,
            lo: literal.clone(),
            hi: literal.clone(),
            rounding: None,
        }));
        (zero_ty, Literal::Decimal(literal))
    };
    let path = ReadPath {
        alias: ROW.to_owned(),
        hops: Vec::new(),
        property: PropertyId(quantity.to_owned()),
    };
    let ops = [
        (ty, Op::Read { path }),
        (zero_ty, Op::Const { value: zero }),
        (
            CoreType::Bool,
            Op::Bin {
                fun: BinOp::Ge,
                lhs: ValueId::from_raw(0),
                rhs: ValueId::from_raw(1),
            },
        ),
    ];
    let mut lets = Vec::new();
    for (raw, (ty, op)) in (0_u32..).zip(ops) {
        lets.push(Let {
            id: ValueId::from_raw(raw),
            ty,
            op,
        });
    }
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: ValueId::from_raw(2),
        },
    }
}

fn access(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<AccessDecl, CompileError> {
    let record = scope.record(spec, &ACCESS_MEMBERS, &["id"])?;
    let policy_id = local_id(scope, domain, record.require("id")?)?;
    let roles = match record.get("roles") {
        Some(node) => names(scope, node)?,
        None => Vec::new(),
    };
    let mut grants = BTreeMap::new();
    if let Some(node) = record.get("grants") {
        for (role, value, prop) in scope.entries(node)? {
            if !is_member_id(role) {
                return Err(name_error(prop, role));
            }
            let mut actions = Vec::new();
            for item in scope.list(value)? {
                let action = action_ref(scope, registry, item)?;
                if let Some(admitting) = registry.locals.action_access.get(&action)
                    && *admitting != policy_id
                {
                    return Err(CompileError::new(
                        "NORN-V2-ACCESS",
                        format!(
                            "{action} is admitted through {admitting}; a grant in {policy_id} has no effect"
                        ),
                        item,
                    ));
                }
                actions.push(action);
            }
            grants.insert(role.to_owned(), actions);
        }
    }
    let reveal = role_markings(scope, record.get("reveal"))?;
    let declassify = role_markings(scope, record.get("declassify"))?;
    let abac = match record.get("abac") {
        Some(node) => Some(super::dx_abac::abac(scope, registry, node)?),
        None => None,
    };
    let separation_of_duties = match record.get("separationOfDuties") {
        Some(node) => super::dx_sod::separation_of_duties(scope, registry, node)?,
        None => Vec::new(),
    };
    if roles.is_empty()
        && grants.is_empty()
        && reveal.is_empty()
        && declassify.is_empty()
        && abac.is_none()
        && separation_of_duties.is_empty()
    {
        return Err(CompileError::new(
            "NORN-V2-ACCESS",
            "an access policy grants roles, grants, reveal or declassify; an empty policy permits nothing",
            spec,
        ));
    }
    Ok(AccessDecl {
        policy_id,
        roles,
        grants,
        reveal,
        declassify,
        abac,
        separation_of_duties,
        version: domain.version.clone(),
    })
}

fn role_markings(
    scope: &Scope,
    node: Option<P<Node>>,
) -> Result<BTreeMap<String, Vec<norn_ir::MarkingId>>, CompileError> {
    let mut out = BTreeMap::new();
    let Some(node) = node else {
        return Ok(out);
    };
    for (role, value, prop) in scope.entries(node)? {
        if !is_member_id(role) {
            return Err(name_error(prop, role));
        }
        let mut markings = Vec::new();
        for item in scope.list(value)? {
            markings.push(marking_id(scope, item)?);
        }
        out.insert(role.to_owned(), markings);
    }
    Ok(out)
}

pub(super) fn is_failed_action(scope: &Scope, registry: &Registry, input: P<Node>) -> bool {
    let node = Scope::unwrap(input);
    node.kind() == Kind::Identifier
        && scope
            .symbol(node.text())
            .is_some_and(|key| registry.locals.failed_actions.contains(key))
}

pub(super) fn action_ref(
    scope: &Scope,
    registry: &Registry,
    input: P<Node>,
) -> Result<String, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::Identifier
        && let Some(id) = scope
            .symbol(node.text())
            .and_then(|key| registry.locals.actions.get(key))
    {
        return Ok(id.clone());
    }
    match scope.string(node) {
        Ok(id) if is_dotted_id(id, 2) => Ok(id.to_owned()),
        _ => Err(CompileError::new(
            "NORN-V2-ACCESS",
            "name a Norn.action binding declared above or a qualified action id",
            node,
        )),
    }
}
