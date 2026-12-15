//! Per-request read-gate cache hoisting uniform row-independent decisions and
//! memoizing inherited `RunQuestionRead` source gates per `(type, capability)`.

use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::RunQuestionSource;

use crate::authz::{
    ReadCapability::{self, Population, Values},
    ReadRequest,
};
use crate::host::DevHost;
use crate::refusal::Refusal;

use super::{ObjectAccess, mapped};

pub(crate) fn not_found() -> Refusal {
    Refusal::new(
        http::StatusCode::NOT_FOUND,
        "object.not_found",
        "no such readable object",
        "the object does not exist or is not readable by this principal",
    )
}

pub(crate) fn question_sources_permitted<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    sources: &[RunQuestionSource],
    capability: ReadCapability,
) -> bool {
    if sources.is_empty() {
        return true;
    }
    RowGateCache::default().question_sources_permitted(host, access, actor, sources, capability)
}

pub(crate) trait GateRow {
    fn object_type(&self) -> &str;
    fn scope(&self) -> &str;
    fn check_permitted<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        capability: ReadCapability,
    ) -> bool;
    fn all_members_request(
        scope: &crate::scope::CellScope,
        access: &dyn ObjectAccess,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal>;
}

/// Per-request cache hoisting uniform row-independent read decisions and
/// memoizing inherited `RunQuestionRead` source gates per `(type, capability)`.
#[derive(Default)]
pub(crate) struct RowGateCache {
    uniform: Vec<(String, ReadCapability, Option<bool>)>,
    sources: Vec<(String, ReadCapability, bool)>,
}

impl RowGateCache {
    pub(crate) fn row_permitted<E: SqlEngine, R: GateRow>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &R,
        capability: ReadCapability,
    ) -> bool {
        if row.scope() != host.scope().key() {
            return false;
        }
        let object_type = row.object_type();
        let uniform = if let Some(&(_, _, cached)) = self
            .uniform
            .iter()
            .find(|(ty, cap, _)| ty == object_type && *cap == capability)
        {
            cached
        } else {
            let decision =
                R::all_members_request(host.scope(), access, actor, capability, object_type)
                    .ok()
                    .and_then(|request| {
                        host.uniform_row_read(&ReadRequest {
                            capability,
                            access: &request,
                        })
                    });
            self.uniform
                .push((object_type.to_owned(), capability, decision));
            decision
        };
        uniform.unwrap_or_else(|| row.check_permitted(host, access, actor, capability))
    }

    pub(crate) fn row_readable<E: SqlEngine, R: GateRow>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &R,
    ) -> bool {
        self.row_permitted(host, access, actor, row, Population)
            && self.row_permitted(host, access, actor, row, Values)
    }

    fn source_cap_permitted<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        source_type: &str,
        cap: ReadCapability,
    ) -> bool {
        if let Some(&(_, _, cached)) = self
            .sources
            .iter()
            .find(|(ty, c, _)| ty == source_type && *c == cap)
        {
            return cached;
        }
        let collection_ok =
            mapped(host.scope(), access, actor, cap, source_type, None).is_ok_and(|request| {
                host.read_unconditional(&ReadRequest {
                    capability: cap,
                    access: &request,
                })
            });
        let allowed = collection_ok
            && <super::GateTarget as GateRow>::all_members_request(
                host.scope(),
                access,
                actor,
                cap,
                source_type,
            )
            .is_ok_and(|request| {
                host.read_unconditional(&ReadRequest {
                    capability: cap,
                    access: &request,
                })
            });
        self.sources.push((source_type.to_owned(), cap, allowed));
        allowed
    }

    pub(crate) fn question_sources_permitted<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        sources: &[RunQuestionSource],
        capability: ReadCapability,
    ) -> bool {
        sources.iter().all(|req| {
            self.source_cap_permitted(host, access, actor, &req.source_type, capability)
                && (!req.requires_sources
                    || self.source_cap_permitted(
                        host,
                        access,
                        actor,
                        &req.source_type,
                        ReadCapability::Sources,
                    ))
        })
    }

    pub(crate) fn row_and_sources_readable<E: SqlEngine, R: GateRow>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &R,
        sources: &[RunQuestionSource],
    ) -> bool {
        self.row_readable(host, access, actor, row)
            && self.question_sources_permitted(host, access, actor, sources, Population)
            && self.question_sources_permitted(host, access, actor, sources, Values)
    }
}
