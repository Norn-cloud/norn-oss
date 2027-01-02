use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_cell::{HostReader, HostStore, engine::SqlEngine, fork_reads::EVERY_SOURCE};
use norn_ir::RuntimeObject;
use norn_kernel::KernelRecordKind;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    fork_access::{ForkAnswer, ForkOperation, ForkQuestion},
    fork_gate::{Lineage, Plan, Reading, judge, not_permitted, with_view},
    host::DevHost,
    object_query::{self, ObjectQueryParams},
    object_routes::effective_properties,
    policy::LocalActor,
    refusal::Refusal,
    runtime::{CellRuntime, HttpRequest, HttpResponse, parse_query, percent_decode_path},
};

#[cfg(not(target_arch = "wasm32"))]
use crate::actions::v2::native::called;

#[cfg(target_arch = "wasm32")]
fn called<E: SqlEngine>(
    _host: &DevHost<E>,
    _action_id: &str,
) -> Result<Option<crate::actions::Called>, Refusal> {
    Ok(None)
}

const FOLLOWED: [&str; 7] = [
    "action",
    "rule",
    "derived",
    "widget",
    "setting",
    "relation",
    "defined_concept",
];
const LAWS: [&str; 4] = ["law", "membership", "relation", "rule"];

#[derive(Debug)]
struct Artifact {
    kind: String,
    names: BTreeSet<String>,
    words: BTreeSet<String>,
}

#[derive(Debug)]
pub(crate) struct Mentions {
    identity: (u64, String),
    artifacts: Vec<Artifact>,
}

fn words_of(value: &Value, words: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            for word in text.split(|letter: char| {
                !(letter.is_alphanumeric() || matches!(letter, '_' | '.' | '-' | ':'))
            }) {
                let mut left = Some(word).filter(|word| !word.is_empty());
                while let Some(named) = left {
                    words.insert(named.to_owned());
                    left = named
                        .rsplit_once('.')
                        .map(|(before, _last)| before)
                        .filter(|before| !before.is_empty());
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| words_of(item, words)),
        Value::Object(fields) => {
            for (key, item) in fields {
                words_of(&Value::String(key.clone()), words);
                words_of(item, words);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn artifact(envelope: &Value) -> Artifact {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let payload = envelope.get("payload");
    let mut names: BTreeSet<String> = ["artifactId", "name"]
        .into_iter()
        .filter_map(|key| text(envelope.get(key)))
        .collect();
    for (key, value) in payload.and_then(Value::as_object).into_iter().flatten() {
        if key == "id" || key == "objectType" || key.ends_with("Id") || key.ends_with("Key") {
            names.extend(text(Some(value)));
        }
    }
    let mut words = BTreeSet::new();
    if let Some(payload) = payload {
        words_of(payload, &mut words);
    }
    Artifact {
        kind: text(envelope.get("kind")).unwrap_or_default(),
        names,
        words,
    }
}

impl Mentions {
    fn read<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Self, Refusal> {
        let set = reader
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .ok_or_else(not_permitted)?;
        Self::listed((set.version, set.receipt_sha256), &set.canonical_set)
    }

    fn listed(identity: (u64, String), canonical_set: &str) -> Result<Self, Refusal> {
        let envelopes: Vec<Value> = serde_json::from_str(canonical_set).map_err(Refusal::host)?;
        Ok(Self {
            identity,
            artifacts: envelopes.iter().map(artifact).collect(),
        })
    }

    pub(crate) fn of(
        canonical_set: &str,
    ) -> Result<(Self, Vec<norn_ir::ArtifactEnvelope>), Refusal> {
        let artifacts =
            crate::kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
        Ok((Self::listed((0, String::new()), canonical_set)?, artifacts))
    }

    pub(crate) fn types_of(&self, id: &str, types: &BTreeSet<String>) -> Option<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        let mut followed = BTreeSet::new();
        let mut waiting: Vec<usize> = self
            .artifacts
            .iter()
            .enumerate()
            .filter(|(_, artifact)| artifact.names.contains(id))
            .map(|(at, _)| at)
            .collect();
        if waiting.is_empty() {
            return None;
        }
        while let Some(at) = waiting.pop() {
            let Some(artifact) = self.artifacts.get(at).filter(|_| followed.insert(at)) else {
                continue;
            };
            found.extend(artifact.words.intersection(types).cloned());
            waiting.extend(
                self.artifacts
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| FOLLOWED.contains(&other.kind.as_str()))
                    .filter(|(_, other)| !other.names.is_disjoint(&artifact.words))
                    .map(|(at, _)| at),
            );
        }
        let bound = found.clone();
        for artifact in &self.artifacts {
            let entity = artifact.kind == "entity" && !artifact.names.is_disjoint(&bound);
            let law = LAWS.contains(&artifact.kind.as_str()) && !artifact.words.is_disjoint(&bound);
            if entity || law {
                found.extend(artifact.words.intersection(types).cloned());
            }
        }
        Some(found)
    }
}

enum Asks {
    Nothing,
    Every,
    Definitions,
    Listed(String, Option<ObjectQueryParams>),
    One(String, String),
    Whole(BTreeSet<String>),
    Artifact(String),
    Linked(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionBody {
    #[serde(default)]
    ids: BTreeMap<String, String>,
    #[serde(default)]
    input: RuntimeObject,
}

fn decoded(raw: &str) -> Result<String, Refusal> {
    percent_decode_path(raw).map_err(Refusal::invalid)
}

fn asks(request: &HttpRequest) -> Result<(ForkOperation, Asks), Refusal> {
    let segments: Vec<&str> = request.path.trim_start_matches('/').split('/').collect();
    let read = |asks| Ok((ForkOperation::Read, asks));
    match (request.method.as_str(), segments.as_slice()) {
        ("GET", ["v1", "defs" | "definitions" | "labels" | "openapi.json"]) => read(Asks::Nothing),
        ("GET", ["v1", "activity"]) | ("POST", ["v1", "views", "reveal"]) => read(Asks::Every),
        ("GET", ["v1", "objects", object_type]) => {
            let params = parse_query(&request.query);
            let query = ObjectQueryParams {
                filter: params.get("filter").cloned(),
                sort: params.get("sort").cloned(),
                limit: params.get("limit").cloned(),
                after: None,
                total_pending: None,
            };
            read(Asks::Listed(decoded(object_type)?, Some(query)))
        }
        ("GET", ["v1", "objects", object_type, _, "lineage"]) => {
            read(Asks::Linked(decoded(object_type)?))
        }
        ("GET", ["v1", "objects", object_type, id]) => {
            read(Asks::One(decoded(object_type)?, decoded(id)?))
        }
        ("POST", ["v1", "objects", object_type, _, "reveal"]) => {
            read(Asks::Whole(BTreeSet::from([decoded(object_type)?])))
        }
        ("POST", ["v1", "objects", object_type, id]) if id.ends_with(":reveal") => {
            read(Asks::Whole(BTreeSet::from([decoded(object_type)?])))
        }
        ("GET", ["v1", "views", view]) | ("POST", ["v1", "views", view, "lookup" | "decision"]) => {
            read(Asks::Artifact(decoded(view)?))
        }
        ("POST", ["v1", "goals", goal, "evaluate"]) => read(Asks::Artifact(decoded(goal)?)),
        (
            "POST",
            [
                "v1",
                "cell",
                "definitions:plan" | "definitions:apply" | "definitions:rebase" | "clock:advance",
            ]
            | ["_norn", "rebase-source"],
        ) => Ok((ForkOperation::Define, Asks::Definitions)),
        ("POST", ["v2", "actions", action, ..]) if segments.len() <= 4 => {
            let action_id = decoded(action)?;
            let body: ActionBody = serde_json::from_str(&request.body)
                .map_err(|_error| Refusal::invalid("the action body is not valid"))?;
            let asks = Asks::Artifact(action_id.clone());
            Ok((
                ForkOperation::Act {
                    action_id,
                    target: (String::new(), String::new()),
                    ids: body.ids,
                    input: body.input,
                },
                asks,
            ))
        }
        _ => Err(not_permitted()),
    }
}

fn lineage<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Lineage, norn_cell::CellError> {
    let model = reader.model();
    let names: BTreeSet<&str> = model
        .object_types()
        .map(|kind| kind.name.as_str())
        .collect();
    let mut kinds: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for name in &names {
        for kind in &names {
            if kind != name && model.is_a(kind, name) {
                kinds
                    .entry((*name).to_owned())
                    .or_default()
                    .insert((*kind).to_owned());
            }
        }
    }
    let base = reader
        .fork_base()
        .ok_or(norn_cell::CellError::WorldSimulationForbidden)?;
    let edges = reader.fork_edges()?;
    let mut changed: BTreeSet<String> = edges.iter().map(|(target, _)| target.clone()).collect();
    for name in &names {
        let since = reader.type_head(name, base)?;
        if since.is_none_or(|head| head.written > base || head.defined > base) {
            changed.insert((*name).to_owned());
        }
    }
    Ok(Lineage {
        kinds,
        edges,
        changed,
    })
}

fn still_open<E: SqlEngine>(store: &HostStore<E>, writes: bool) -> Result<(), Refusal> {
    let closed = |code: &str, message: &str, explanation: &str| {
        Refusal::new(http::StatusCode::CONFLICT, code, message, explanation)
    };
    let state = store.fork_state().map_err(Refusal::host)?;
    if state.is_some_and(|state| !state.is_open()) {
        return Err(closed(
            "fork.closed",
            "this copy is closed",
            "its definitions were promoted, or it was discarded; make a new copy from the main workspace",
        ));
    }
    if writes && store.frozen().map_err(Refusal::host)?.is_some() {
        return Err(closed(
            "fork.promoting",
            "this copy takes no changes while the main workspace decides its promotion",
            "apply or abort the promotion in the main workspace first",
        ));
    }
    Ok(())
}

fn after_admission(refusal: Refusal, digest: &str, answer: &ForkAnswer) -> Refusal {
    let admitted = answer.question == digest && answer.permitted;
    if admitted && (answer.reads_definitions || refusal.code.starts_with("fork.")) {
        refusal
    } else {
        not_permitted()
    }
}

fn roots<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    names: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    names
        .into_iter()
        .map(|name| reader.storage_root_of(&name).map_or(name, str::to_owned))
        .collect()
}

fn own_records(plan: &Plan) -> BTreeSet<&'static str> {
    let beside_a_read_record = |kind: &KernelRecordKind| match plan.question.operation {
        ForkOperation::Read => false,
        ForkOperation::Define => true,
        ForkOperation::Act { .. } => match kind {
            KernelRecordKind::ActionCall
            | KernelRecordKind::OwnedRows
            | KernelRecordKind::FunctionCommand
            | KernelRecordKind::ObservedTombstone
            | KernelRecordKind::NamingSeriesCounter => true,
            KernelRecordKind::ObservedSource | KernelRecordKind::PendingLinks => false,
        },
    };
    KernelRecordKind::ALL
        .iter()
        .filter(|kind| beside_a_read_record(kind))
        .map(|kind| kind.as_str())
        .filter(|kind| !plan.reading.asked.contains(*kind))
        .collect()
}

fn tested<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
    kinds: &BTreeSet<String>,
    query: Option<&ObjectQueryParams>,
) -> Result<Option<BTreeSet<String>>, Refusal> {
    let mut tested = BTreeSet::new();
    if let Some(query) = query {
        let properties = effective_properties(&host.reads_with_writes(), object_type)?
            .ok_or_else(not_permitted)?;
        let query = object_query::parse(query, &properties)?;
        tested.extend(query.compared().into_iter().map(str::to_owned));
    }
    for kind in kinds {
        let Some(judged) = host.authorizer.judged_fields(None, kind) else {
            return Ok(None);
        };
        tested.extend(judged);
    }
    Ok(Some(tested))
}

impl<E: SqlEngine> CellRuntime<E> {
    fn mentions(&self, reader: &HostReader<'_, E>) -> Result<Arc<Mentions>, Refusal> {
        let active = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let mut held = self.fork_mentions.lock().map_err(Refusal::host)?;
        if let Some(known) = held.as_ref()
            && Some(&known.identity) == active.as_ref()
        {
            return Ok(Arc::clone(known));
        }
        let read = Arc::new(Mentions::read(reader)?);
        *held = Some(Arc::clone(&read));
        Ok(read)
    }

    fn fork_plan(&self, request: &HttpRequest, nonce: &str) -> Result<Plan, Refusal> {
        let (mut operation, asks) = asks(request)?;
        still_open(
            self.host().cell()?.owner(),
            operation != ForkOperation::Read && request.path != crate::fork_rebase::SOURCE_PATH,
        )?;
        let mut needs_every = operation == ForkOperation::Define;
        if let ForkOperation::Act {
            action_id,
            target,
            ids,
            input,
        } = &mut operation
        {
            let called = called(self.host(), action_id)?.ok_or_else(not_permitted)?;
            if called
                .personal
                .iter()
                .any(|property| input.get(property).is_some_and(|text| !text.is_null()))
            {
                return Err(crate::personal::not_here());
            }
            let id = ids.get(&called.binding).cloned().unwrap_or_default();
            *target = (called.object_type, id);
            needs_every = called.posts_quantity;
        }
        let (plan_lineage, types, world, horizon, asked, named) = {
            let cell = self.host().cell()?;
            let reader = cell.owner().read();
            let pin = cell.owner().fork_pin().ok_or_else(not_permitted)?;
            let model = reader.model();
            let types: BTreeSet<String> = model
                .object_types()
                .map(|kind| kind.name.as_str().to_owned())
                .collect();
            let (asked, named) = match &asks {
                Asks::Nothing => (BTreeSet::new(), None),
                Asks::Every => (types.clone(), None),
                Asks::Definitions => (
                    types
                        .iter()
                        .filter(|name| !crate::fork_access::is_own_record(name))
                        .cloned()
                        .collect(),
                    None,
                ),
                Asks::Listed(object_type, _) => (BTreeSet::from([object_type.clone()]), None),
                Asks::One(object_type, id) => (
                    BTreeSet::from([object_type.clone()]),
                    Some(BTreeSet::from([id.clone()])),
                ),
                Asks::Whole(names) => (roots(&reader, names.iter().cloned()), None),
                Asks::Artifact(id) => {
                    let found = self
                        .mentions(&reader)?
                        .types_of(id, &types)
                        .ok_or_else(not_permitted)?;
                    (roots(&reader, found), None)
                }
                Asks::Linked(object_type) => {
                    (roots(&reader, reader.linked_types(object_type)), None)
                }
            };
            if !asked.is_subset(&types) {
                return Err(not_permitted());
            }
            (
                lineage(&reader).map_err(Refusal::host)?,
                types,
                pin.world.clone(),
                pin.base.clone(),
                asked,
                named,
            )
        };
        debug_assert!(asked.is_subset(&types), "a plan names known types");
        let one_by_one = matches!(asks, Asks::Listed(..) | Asks::One(..));
        let needs_all = !matches!(asks, Asks::Artifact(_));
        let reached = plan_lineage.reach(&asked);
        let tested = match &asks {
            Asks::Listed(object_type, query) => {
                tested(self.host(), object_type, &reached, query.as_ref())?
            }
            Asks::One(object_type, _) => tested(self.host(), object_type, &reached, None)?,
            Asks::Nothing
            | Asks::Every
            | Asks::Definitions
            | Asks::Whole(_)
            | Asks::Artifact(_)
            | Asks::Linked(_) => None,
        };
        let sources = reached
            .iter()
            .filter(|name| name.as_str() != EVERY_SOURCE)
            .map(|name| (name.clone(), named.clone()))
            .collect();
        Ok(Plan {
            question: ForkQuestion {
                nonce: nonce.to_owned(),
                world,
                horizon,
                operation,
                sources,
                every_type: needs_every || reached.contains(EVERY_SOURCE),
                one_by_one,
            },
            reading: Reading {
                asked,
                one_by_one,
                needs_all,
                needs_every,
                tested,
            },
            lineage: plan_lineage,
        })
    }

    #[doc = "`pub fn ask_for_fork(&self, request: &HttpRequest, nonce: &str) -> Result<ForkQuestion, Refusal>`\n\n# Errors\n\n`Result<ForkQuestion, Refusal>`"]
    pub fn ask_for_fork(
        &self,
        request: &HttpRequest,
        nonce: &str,
    ) -> Result<ForkQuestion, Refusal> {
        match self.fork_plan(request, nonce) {
            Ok(plan) => Ok(plan.question),
            Err(_kept_until_main_answers) => self.ask_to_enter(nonce),
        }
    }

    fn ask_to_enter(&self, nonce: &str) -> Result<ForkQuestion, Refusal> {
        let cell = self.host().cell()?;
        let pin = cell.owner().fork_pin().ok_or_else(not_permitted)?;
        Ok(ForkQuestion {
            nonce: nonce.to_owned(),
            world: pin.world.clone(),
            horizon: pin.base.clone(),
            operation: ForkOperation::Read,
            sources: BTreeMap::new(),
            every_type: false,
            one_by_one: false,
        })
    }

    #[doc = "`pub fn dispatch_in_fork(&self, request: &HttpRequest, actor: Option<&LocalActor>, question: &ForkQuestion, answer: ForkAnswer) -> HttpResponse`"]
    pub fn dispatch_in_fork(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        question: &ForkQuestion,
        answer: ForkAnswer,
    ) -> HttpResponse {
        self.answered_in_fork(request, actor, question, answer)
            .unwrap_or_else(|refusal| HttpResponse::refusal(&refusal))
    }

    fn answered_in_fork(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        question: &ForkQuestion,
        answer: ForkAnswer,
    ) -> Result<HttpResponse, Refusal> {
        self.entered(request, actor, (question, answer), || {
            self.dispatch(request, actor)
        })
    }

    pub(crate) fn entered<T>(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        (question, answer): (&ForkQuestion, ForkAnswer),
        work: impl FnOnce() -> T,
    ) -> Result<T, Refusal> {
        let person = actor
            .filter(|actor| actor.is_valid())
            .ok_or_else(not_permitted)?;
        let digest = question.digest(self.scope(), &person.user_id)?;
        let plan = self
            .fork_plan(request, &question.nonce)
            .map_err(|refusal| after_admission(refusal, &digest, &answer))?;
        if plan.question != *question {
            return Err(crate::object_routes::snapshot_moved());
        }
        let (view, usable) = judge(&plan, &digest, answer)?;
        let (names, planned) = {
            let cell = self.host().cell()?;
            let reader = cell.owner().read();
            let every = plan.reading.needs_every.then(|| EVERY_SOURCE.to_owned());
            let planned = (question.operation != ForkOperation::Define)
                .then(|| roots(&reader, usable.into_iter().chain(every)));
            let names = reader.type_names().map_err(Refusal::host)?;
            (Arc::new(names.without(&own_records(&plan))), planned)
        };
        let (done, watched) =
            norn_cell::fork_reads::watching(names, planned, || with_view(view, work));
        if watched.uncovered {
            return Err(not_permitted());
        }
        Ok(done)
    }
}
