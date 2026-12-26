use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::CellRuntime;
use crate::object_query::ObjectQueryParams;
use crate::object_routes::{get_object_query, get_queried_object};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::privacy::{DisclosedObjectQueryPage, DisclosedShownRecord};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;
#[cfg(not(target_arch = "wasm32"))]
use crate::seen::marks;

#[cfg(target_arch = "wasm32")]
fn marks<E: SqlEngine>(
    _host: &crate::host::Reads<'_, E>,
    _reader: &str,
    _records: &[&crate::objects::NornQueriedRecord],
) -> Result<Vec<Option<String>>, Refusal> {
    Err(Refusal::invalid("seen is not available on this host"))
}

pub(super) fn asked(params: &BTreeMap<String, String>) -> Result<bool, Refusal> {
    match params.get("seen").map(String::as_str) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(Refusal::invalid("seen is true or false")),
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn shown_object(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
    ) -> Result<DisclosedShownRecord, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let reads = self.host.reads();
        with_actor(actor, || {
            let record = get_queried_object(
                &reads,
                scope,
                actor_id,
                object_type,
                id,
                &PolicyObjectAccess,
            )?;
            let seen = marks(&reads, actor_id.unwrap_or_default(), &[record.as_inner()])?;
            Ok(record.shown(seen.into_iter().next().flatten()))
        })
    }

    pub(super) fn shown_page(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        query: &ObjectQueryParams,
    ) -> Result<DisclosedObjectQueryPage, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let actor_id = actor.map(|a| a.user_id.as_str());
        let reads = self.host.reads();
        with_actor(actor, || {
            let page = get_object_query(
                &reads,
                scope,
                actor_id,
                object_type,
                query,
                &PolicyObjectAccess,
            )?;
            let records = page.records.iter().collect::<Vec<_>>();
            let seen = marks(&reads, actor_id.unwrap_or_default(), &records)?;
            Ok(page.shown(seen))
        })
    }
}
