use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::search::{
    Candidate, CandidateSource, Candidates, Disclosed, LiveHit, LiveQuery, SearchScope,
    confirm_candidate,
};
use norn_cell::{HostReader, HostStore, MAIN_WORLD, Model, ObjectRecord};
use serde::{Deserialize, Serialize};

use crate::authz::{ReadCapability, ReadRequest, read_denied};
use crate::host::DevHost;
use crate::kernel_set::retained_artifacts;
use crate::object_routes::{
    ObjectAccess, RowVisibilityCache, grid_visibility_cached, held_marked_disclosed, locked,
    locked_store, mapped, rows_with_sources,
};
use crate::privacy::disclosure::{DisclosedListed, project_listed_row};
use crate::refusal::Refusal;
use crate::routes::admit_definition_read;
use crate::scope::ScopeQuery;
use crate::search_lexicon::{CatalogHit, Interpreted, Named, ResolvedQuery, SearchLexicon};
use crate::view_routes::ViewIndex;

pub const SEARCH_PATH: &str = "/v2/search/query";

const MAX_TEXT_BYTES: usize = 1_024;
const MAX_WORDS: usize = 16;
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const BATCH: usize = 32;
const ATTEMPTS: usize = 3;
const DEADLINE: Duration = Duration::from_secs(5);

type Snapshot = Option<(u64, Option<(u64, u64)>)>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchRequest {
    text: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct AnswerSnippet {
    field: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct AnswerHit {
    #[serde(rename = "type")]
    object_type: String,
    id: String,
    version: u64,
    score: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<AnswerSnippet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchAnswer {
    hits: Vec<AnswerHit>,
    has_more: bool,
    complete: bool,
    interpretation: Vec<Interpreted>,
    catalog: BTreeSet<CatalogHit>,
}

impl From<LiveHit> for AnswerHit {
    fn from(hit: LiveHit) -> Self {
        Self {
            object_type: hit.object_type().to_owned(),
            id: hit.id().to_owned(),
            version: hit.version(),
            score: hit.score(),
            snippet: hit.snippet().map(|snippet| AnswerSnippet {
                field: snippet.field().to_owned(),
                text: snippet.text().to_owned(),
            }),
        }
    }
}

#[derive(Clone, Copy)]
struct Caller<'a> {
    actor: &'a str,
    access: &'a dyn ObjectAccess,
}

struct Definitions {
    lexicon: Arc<SearchLexicon>,
    views: Option<Arc<ViewIndex>>,
}

struct Plan {
    model: Model,
    scope: SearchScope,
    resolved: ResolvedQuery,
    proposed: Candidates,
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::NOT_IMPLEMENTED,
        "search.unavailable",
        "this cell keeps no search index",
        "search answers from the main world of a live cell, not from a fork",
    )
}

fn overran() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "search.deadline",
        "the search took too long",
        "no partial result is returned; add a word or repeat the search",
    );
    refusal.retryable = true;
    refusal
}

#[cfg(not(target_arch = "wasm32"))]
fn started() -> Option<Instant> {
    Some(Instant::now())
}

#[cfg(target_arch = "wasm32")]
const fn started() -> Option<Instant> {
    None
}

fn decoded(body: &str) -> Result<(String, usize), Refusal> {
    let asked: SearchRequest =
        serde_json::from_str(body).map_err(|error| Refusal::invalid(error.to_string()))?;
    let limit = asked.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(Refusal::invalid(format!("limit must be 1..={MAX_LIMIT}")));
    }
    if asked.text.len() > MAX_TEXT_BYTES
        || norn_cell::search::search_words(&asked.text).len() > MAX_WORDS
    {
        return Err(Refusal::invalid(format!(
            "text must be at most {MAX_TEXT_BYTES} bytes and {MAX_WORDS} words"
        )));
    }
    Ok((asked.text, limit))
}

pub fn search<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<SearchAnswer, Refusal> {
    let _epoch = admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        actor,
    )?;
    let caller = Caller {
        actor: actor.ok_or_else(read_denied)?,
        access,
    };
    let (text, limit) = decoded(body)?;
    let started = started();
    let mut answered = answer(host, caller, &text, limit, started);
    for _ in 1..ATTEMPTS {
        if !answered
            .as_ref()
            .is_err_and(|refusal| refusal.code == "object.snapshot_moved")
        {
            break;
        }
        answered = answer(host, caller, &text, limit, started);
    }
    answered
}

fn search_scope<E: SqlEngine>(
    host: &DevHost<E>,
    caller: Caller<'_>,
    reader: &HostReader<'_, E>,
) -> Result<SearchScope, Refusal> {
    let mut scope = SearchScope::default();
    let model = reader.model();
    for object in model.object_types() {
        let name = object.name.as_str();
        let capability = ReadCapability::Population;
        let readable = !name.starts_with("norn.")
            && mapped(
                host.scope(),
                caller.access,
                caller.actor,
                capability,
                name,
                None,
            )
            .is_ok_and(|request| {
                host.read_permitted(&ReadRequest {
                    capability,
                    access: &request,
                })
            });
        if !readable {
            continue;
        }
        let cleared = model
            .effective_property_markings(name)
            .map_err(Refusal::host)?
            .into_iter()
            .filter(|(_, markings)| {
                markings
                    .iter()
                    .all(|marking| host.reveals(caller.actor, marking))
            })
            .map(|(property, _)| property);
        let identity = reader.identity_properties(name).map_err(Refusal::host)?;
        scope.allow(name, cleared, &identity);
    }
    Ok(scope)
}

fn definitions<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
) -> Result<Definitions, Refusal> {
    let Some((version, receipt)) = reader
        .active_definitions_identity()
        .map_err(Refusal::host)?
    else {
        return Ok(Definitions {
            lexicon: Arc::default(),
            views: None,
        });
    };
    if let Some(pack) = host.compiled_pack_for_receipt(&receipt) {
        return Ok(Definitions {
            lexicon: pack.lexicon(),
            views: Some(pack.views()),
        });
    }
    let installed = reader
        .installed_definitions(Some(version))
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
    let views = ViewIndex::from_canonical_set(&receipt, &installed.canonical_set)?;
    let artifacts = retained_artifacts(&installed.canonical_set).map_err(Refusal::host)?;
    let lexicon = SearchLexicon::build(
        reader.model(),
        &installed.canonical_set,
        &artifacts,
        &views,
    );
    Ok(Definitions {
        lexicon: Arc::new(lexicon),
        views: Some(Arc::new(views)),
    })
}

fn reads_named(model: &Model, scope: &SearchScope, named: &Named) -> bool {
    model.object_types().any(|object| {
        let name = object.name.as_str();
        match named {
            Named::Type { object_type } => scope.reads(name) && model.is_a(name, object_type),
            Named::Value {
                object_type,
                property,
                ..
            } => scope.matches(name, property) && model.is_a(name, object_type),
        }
    })
}

fn action_offered<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    lexicon: &SearchLexicon,
    action_id: &str,
    scope: &SearchScope,
) -> bool {
    let Some(action) = lexicon.action(action_id) else {
        return false;
    };
    let call_scope = BTreeMap::from([
        ("orgId".to_owned(), host.scope().org_id.clone()),
        (
            "environmentId".to_owned(),
            host.scope().environment_id.clone(),
        ),
    ]);
    let target = norn_kernel::FactKey::new(
        action.object_type.clone(),
        norn_cell::compute::ALL_MEMBERS,
    );
    scope.reads(&action.object_type)
        && !host
            .authorizer
            .refuses_caller(&norn_kernel::ActionAuthzRequest {
                action: &action.root,
                scope: &call_scope,
                actor,
                input: &BTreeMap::new(),
                target: &target,
                target_values: None,
            })
}

fn planned<E: SqlEngine>(
    host: &DevHost<E>,
    caller: Caller<'_>,
    text: &str,
    (store, reader): (&HostStore<E>, &HostReader<'_, E>),
) -> Result<Plan, Refusal> {
    let scope = search_scope(host, caller, reader)?;
    let Definitions { lexicon, views } = definitions(host, reader)?;
    let model = reader.model();
    let authorizer = host.authorizer.as_ref();
    let lists = |hit: &CatalogHit| match hit {
        CatalogHit::Object { object_type } => reads_named(
            model,
            &scope,
            &Named::Type {
                object_type: object_type.clone(),
            },
        ),
        CatalogHit::Action { action_id } => {
            action_offered(host, caller.actor, &lexicon, action_id, &scope)
        }
        CatalogHit::View { view_id } => views.as_ref().is_some_and(|views| {
            let reads = |source: &str| scope.reads(source);
            views.offers_view(view_id, &reads, host.scope(), authorizer, caller.actor)
        }),
        CatalogHit::Goal { goal_id } => views.as_ref().is_some_and(|views| {
            let reads = |source: &str| scope.reads(source);
            views.offers_goal(goal_id, &reads, host.scope(), authorizer, caller.actor)
        }),
    };
    let resolved = lexicon.resolve(text, &|named| reads_named(model, &scope, named), &lists);
    let proposed = store
        .propose(&resolved.wanted, &scope)
        .map_err(Refusal::host)?
        .ok_or_else(unavailable)?;
    Ok(Plan {
        model: model.clone(),
        scope,
        resolved,
        proposed,
    })
}

fn records<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &[Candidate],
) -> Result<Vec<ObjectRecord>, norn_cell::CellError> {
    let mut roots = BTreeMap::<&str, Vec<&str>>::new();
    for candidate in batch {
        roots
            .entry(candidate.root())
            .or_default()
            .push(candidate.id());
    }
    let mut found = Vec::with_capacity(batch.len());
    for (root, ids) in roots {
        found.extend(reader.governed_objects(MAIN_WORLD, root, &ids)?);
    }
    Ok(found)
}

fn confirmed<E: SqlEngine>(
    host: &DevHost<E>,
    caller: Caller<'_>,
    seen: &mut RowVisibilityCache<'_, E>,
    (wanted, scope, model): (&LiveQuery, &SearchScope, &Model),
    batch: &[Candidate],
    snapshot: &mut Snapshot,
) -> Result<Vec<LiveHit>, Refusal> {
    let rows = locked(host, caller.access, snapshot, |reader| {
        rows_with_sources(reader, records(reader, batch))
    })?;
    let visible = grid_visibility_cached(seen, rows);
    let stored = visible
        .iter()
        .map(|(_, row)| ((row.object_type.clone(), row.id.clone()), row.clone()))
        .collect::<BTreeMap<_, _>>();
    let checked =
        held_marked_disclosed(host, caller.access, caller.actor, None, visible, snapshot)?;
    let mut hits = Vec::new();
    for (ordinal, observed) in (0_u32..).zip(checked.rows) {
        let Some(DisclosedListed::Projected { row, projected }) =
            project_listed_row(host, caller.actor, &checked.catalog, observed)
        else {
            continue;
        };
        let restricted = projected
            .withheld
            .into_iter()
            .chain(projected.masked.into_keys())
            .collect::<BTreeSet<_>>();
        let disclosed = Disclosed {
            version: row.version,
            values: &row.values,
            restricted: &restricted,
        };
        hits.extend(
            stored
                .get(&(row.object_type.clone(), row.id.clone()))
                .and_then(|stored| {
                    confirm_candidate((wanted, scope), model, ordinal, stored, &disclosed)
                }),
        );
    }
    Ok(hits)
}

fn answer<E: SqlEngine>(
    host: &DevHost<E>,
    caller: Caller<'_>,
    text: &str,
    limit: usize,
    started: Option<Instant>,
) -> Result<SearchAnswer, Refusal> {
    let mut snapshot = None;
    let plan = locked_store(host, caller.access, &mut snapshot, |store, reader| {
        planned(host, caller, text, (store, reader))
    })?;
    let mut seen = RowVisibilityCache::new(host, caller.access, caller.actor);
    let mut hits = Vec::<LiveHit>::new();
    for batch in plan.proposed.ranked().chunks(BATCH) {
        if started.is_some_and(|started| started.elapsed() > DEADLINE) {
            return Err(overran());
        }
        if let (Some(last), Some(next)) = (hits.get(limit), batch.first())
            && next.outranked_by(last)
        {
            break;
        }
        let asked = (&plan.resolved.wanted, &plan.scope, &plan.model);
        for hit in confirmed(host, caller, &mut seen, asked, batch, &mut snapshot)? {
            let at = hits.partition_point(|held| held.ranks_before(&hit));
            hits.insert(at, hit);
        }
        hits.truncate(limit.saturating_add(1));
    }
    let has_more = hits.len() > limit;
    hits.truncate(limit);
    Ok(SearchAnswer {
        hits: hits.into_iter().map(AnswerHit::from).collect(),
        has_more,
        complete: plan.proposed.complete(),
        interpretation: plan.resolved.interpretation,
        catalog: plan.resolved.catalog,
    })
}
