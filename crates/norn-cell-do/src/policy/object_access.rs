use norn_api::authz::ReadCapability;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;

use super::collection_access;

/// The cell's object read mapping (HOST-READ-2/3): the collection request, or
/// for one row the same request naming that row's id and type. Nothing in a
/// request chooses the principal, scope or capability.
pub struct CellObjectAccess;

impl norn_api::object_routes::ObjectAccess for CellObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&norn_cell::ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let mut request = collection_access(scope, actor, capability, object_type);
        if let Some(row) = row {
            let resource = request.resource_mut();
            row.object_type.clone_into(&mut resource.object_type);
            row.id.clone_into(&mut resource.id);
            resource.attributes = crate::reads::row_attributes(&row.values);
        }
        Ok(request)
    }
}
