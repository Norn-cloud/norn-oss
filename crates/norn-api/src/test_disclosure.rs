use std::collections::BTreeMap;

use norn_cell::{CellStore, ObjectRecord};
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::authz::{ActorKind, ResourceInput, ScopeKey};

use crate::authz::{ReadCapability, read_denied};
use crate::question_routes::{QuestionRuntime, QuestionSnapshot};
use crate::refusal::Refusal;
use crate::scope::CellScope;

/// The cell's disclosure runtime: a handle key and collection-grant mapping only.
pub(crate) struct Disclosure;
impl<E: norn_cell::engine::SqlEngine> QuestionRuntime<E> for Disclosure {
    fn plan(&self, _question: &str) -> Result<QuestionPlan, Refusal> {
        Err(read_denied())
    }
    fn snapshot(
        &self,
        _store: &CellStore<E>,
        _plan: &QuestionPlan,
        _actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Err(read_denied())
    }
    fn access(
        &self,
        _scope: &CellScope,
        _actor: &str,
        _question: &str,
        _capability: ReadCapability,
        _row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }
    fn min_disclosed_bucket(&self) -> usize {
        3
    }
    fn handle_key(&self) -> &[u8] {
        &[7; 32]
    }
    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        _capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let key = ScopeKey {
            org: scope.org_id.clone(),
            environment: Some(scope.environment_id.clone()),
            tenant: None,
            workspace: None,
            business_unit: None,
        };
        Ok(norn_kernel::authz::AccessRequest::new(
            &norn_kernel::authz::VerifiedPrincipal::new(
                actor,
                ActorKind::User,
                None,
                vec![],
                BTreeMap::new(),
            ),
            Some(key.clone()),
            "norn.read.values",
            "norn.read",
            ResourceInput {
                object_type: object_type.into(),
                id: object_type.into(),
                scope: key,
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            norn_kernel::authz::Binding::Unbound(norn_kernel::authz::UnboundProfile::HostedRead),
        ))
    }
}
