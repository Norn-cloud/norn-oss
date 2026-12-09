//! The gates of a transform read: the caller and the cell's scope, then
//! Population on every input type; and whether a reader is cleared for every
//! row a transform's scans can read, whatever the rows' values; only such a
//! reader is served, or refreshes, a stored (materialized) result.

use norn_cell::ObjectRecord;
use norn_cell::engine::SqlEngine;
use norn_checker::transform::TransformPlan;

use crate::authz::{
    ReadCapability::{Population, Values},
    ReadRequest, read_denied,
};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, mapped};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(super) fn transform_gate<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<(std::sync::RwLockReadGuard<'h, ()>, String), Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let epoch = host.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refused| read_denied())?;
    Ok((epoch, actor.to_owned()))
}

/// VIEW-READ-1: Population on every object type the plan reads.
pub(super) fn input_gates<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    plan: &TransformPlan,
) -> Result<(), Refusal> {
    for input in plan.inputs.values() {
        let request = mapped(
            host.scope(),
            access,
            actor,
            Population,
            &input.object_type,
            None,
        )?;
        if !host.read_permitted(&ReadRequest {
            capability: Population,
            access: &request,
        }) {
            return Err(read_denied());
        }
    }
    Ok(())
}

/// Whether `actor` holds Population and Values on every row of every
/// concrete type `plan`'s scans can read (each input type and every type
/// that extends it, rows or none), whatever the rows' values: the
/// collection and an every-row probe both permitted unconditionally.
pub(super) fn inputs_cleared<E: SqlEngine>(
    host: &DevHost<E>,
    model: &norn_cell::Model,
    (access, actor): (&dyn ObjectAccess, &str),
    plan: &TransformPlan,
) -> bool {
    plan.inputs.values().all(|input| {
        model
            .object_types()
            .map(|object_type| object_type.name.as_str())
            .filter(|name| model.is_a(name, &input.object_type))
            .chain(std::iter::once(input.object_type.as_str()))
            .all(|object_type| type_cleared(host, access, actor, object_type))
    })
}

/// Unconditional Population and Values on `object_type`'s collection and
/// on every one of its rows.
fn type_cleared<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    object_type: &str,
) -> bool {
    let every = ObjectRecord {
        object_type: object_type.to_owned(),
        id: norn_cell::compute::ALL_MEMBERS.to_owned(),
        scope: host.scope().key(),
        version: 0,
        values: std::collections::BTreeMap::new(),
    };
    [Population, Values].into_iter().all(|capability| {
        [None, Some(&every)].into_iter().all(|row| {
            mapped(host.scope(), access, actor, capability, object_type, row).is_ok_and(|request| {
                host.read_unconditional(&ReadRequest {
                    capability,
                    access: &request,
                })
            })
        })
    })
}
