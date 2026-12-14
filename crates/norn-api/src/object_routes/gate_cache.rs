//! Per-request read-gate cache hoisting uniform row-independent decisions and
//! memoizing inherited `RunQuestionRead` source gates per `(type, capability)`.

use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use norn_cell::{ObjectRecord, flow_run::RunQuestionSource};

use crate::authz::{
    ReadCapability::{self, Population, Values},
    ReadRequest,
};
use crate::host::DevHost;

use super::{ObjectAccess, mapped, permitted};

/// Per-request cache hoisting uniform row-independent read decisions and
/// memoizing inherited `RunQuestionRead` source gates per `(type, capability)`.
#[derive(Default)]
pub(crate) struct RowGateCache {
    uniform: Vec<(String, ReadCapability, Option<bool>)>,
    sources: Vec<(String, ReadCapability, bool)>,
}

impl RowGateCache {
    pub(crate) fn row_permitted<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &ObjectRecord,
        capability: ReadCapability,
    ) -> bool {
        if row.scope != host.scope().key() {
            return false;
        }
        let uniform = if let Some(&(_, _, cached)) = self
            .uniform
            .iter()
            .find(|(ty, cap, _)| ty == &row.object_type && *cap == capability)
        {
            cached
        } else {
            let probe = ObjectRecord {
                object_type: row.object_type.clone(),
                id: norn_cell::compute::ALL_MEMBERS.to_owned(),
                scope: host.scope().key(),
                version: 0,
                values: BTreeMap::new(),
            };
            let decision = mapped(
                host.scope(),
                access,
                actor,
                capability,
                &row.object_type,
                Some(&probe),
            )
            .ok()
            .and_then(|request| {
                host.uniform_row_read(&ReadRequest {
                    capability,
                    access: &request,
                })
            });
            self.uniform
                .push((row.object_type.clone(), capability, decision));
            decision
        };
        uniform.unwrap_or_else(|| permitted(host, access, actor, row, capability))
    }

    pub(crate) fn row_readable<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &ObjectRecord,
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
        let allowed = collection_ok && {
            let every = ObjectRecord {
                object_type: source_type.to_owned(),
                id: norn_cell::compute::ALL_MEMBERS.to_owned(),
                scope: host.scope().key(),
                version: 0,
                values: BTreeMap::new(),
            };
            mapped(host.scope(), access, actor, cap, source_type, Some(&every)).is_ok_and(
                |request| {
                    host.read_unconditional(&ReadRequest {
                        capability: cap,
                        access: &request,
                    })
                },
            )
        };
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

    pub(crate) fn row_and_sources_readable<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &ObjectRecord,
        sources: &[RunQuestionSource],
    ) -> bool {
        self.row_readable(host, access, actor, row)
            && self.question_sources_permitted(host, access, actor, sources, Population)
            && self.question_sources_permitted(host, access, actor, sources, Values)
    }
}
