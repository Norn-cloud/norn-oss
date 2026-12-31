use norn_ir::{IrVersion01, MembershipKeepers, MembershipRoot, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id, object_ref};
use super::model::{DomainDecl, MembershipDecl};
use super::syntax::Scope;
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const MEMBERS: [&str; 10] = [
    "id",
    "on",
    "subject",
    "status",
    "active",
    "from",
    "until",
    "timezone",
    "keepers",
    "withoutRecord",
];
const REQUIRED: [&str; 7] = [
    "id", "on", "subject", "status", "active", "timezone", "keepers",
];
const KEEPERS: [&str; 2] = ["property", "anyOf"];

fn property(scope: &Scope, node: P<Node>) -> Result<PropertyId, CompileError> {
    Ok(PropertyId(scope.string(node)?.to_owned()))
}

pub(super) fn membership(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let record = scope.record(spec, &MEMBERS, &REQUIRED)?;
    let id = local_id(scope, domain, record.require("id")?)?;
    let keepers = scope.record(record.require("keepers")?, &KEEPERS, &KEEPERS)?;
    let optional = |name: &str| {
        record
            .get(name)
            .map(|node| property(scope, node))
            .transpose()
    };
    let root = MembershipRoot {
        membership_version: IrVersion01::V0_1,
        object_type: object_ref(scope, registry, record.require("on")?)?,
        subject: property(scope, record.require("subject")?)?,
        status: property(scope, record.require("status")?)?,
        active: scope.strings(record.require("active")?)?,
        from: optional("from")?,
        until: optional("until")?,
        timezone: scope.string(record.require("timezone")?)?.to_owned(),
        keepers: MembershipKeepers {
            property: property(scope, keepers.require("property")?)?,
            any_of: scope.strings(keepers.require("anyOf")?)?,
        },
        without_record: record
            .get("withoutRecord")
            .map(|node| scope.strings(node))
            .transpose()?
            .unwrap_or_default(),
    };
    let decl = MembershipDecl {
        id: id.clone(),
        version: domain.version.clone(),
        root,
    };
    Ok(Declared {
        kind: DefinitionKind::Membership,
        id,
        payload: Payload::Membership(Box::new(decl)),
        cores: Vec::new(),
    })
}
