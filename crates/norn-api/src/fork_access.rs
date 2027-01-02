use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{HostReader, LedgerHead, MAIN_WORLD, engine::SqlEngine};
use norn_ir::RuntimeObject;
use norn_kernel::{FactKey, KernelRecordKind};
use serde::{Deserialize, Serialize};

use crate::{
    authz::{
        AccessRequest, Operation,
        ReadCapability::{self, Population, Sources, Values},
        ReadRequest, RefusalDetailRequest, read_denied,
    },
    host::{DevHost, Reads},
    object_routes::{
        ObjectAccess, RowVisibilityCache, SCAN_BATCH, Version, grid_visibility_cached,
        held_marked_disclosed, locked, mapped, question_sources_permitted, rows_with_sources,
    },
    policy::{LocalActor, PolicyObjectAccess, with_actor},
    privacy::disclosure::{DisclosedListed, project_listed_row},
    refusal::Refusal,
    scope::CellScope,
};

#[doc = "`pub const MAX_LISTED: usize`"]
pub const MAX_LISTED: usize = 20_000;
const QUESTION_DOMAIN: &[u8] = b"norn.fork.question/1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub enum ForkOperation`"]
pub enum ForkOperation {
    #[doc = "`Read`"]
    Read,
    #[doc = "`Define`"]
    Define,
    #[serde(rename_all = "camelCase")]
    #[doc = "`Act`"]
    Act {
        #[doc = "`action_id: String`"]
        action_id: String,
        #[doc = "`target: (String, String)`"]
        target: (String, String),
        #[doc = "`ids: BTreeMap<String, String>`"]
        ids: BTreeMap<String, String>,
        #[doc = "`input: RuntimeObject`"]
        input: RuntimeObject,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkQuestion`"]
pub struct ForkQuestion {
    #[doc = "`pub nonce: String`"]
    pub nonce: String,
    #[doc = "`pub world: String`"]
    pub world: String,
    #[doc = "`pub horizon: LedgerHead`"]
    pub horizon: LedgerHead,
    #[doc = "`pub operation: ForkOperation`"]
    pub operation: ForkOperation,
    #[doc = "`pub every_type: bool`"]
    pub every_type: bool,
    #[doc = "`pub one_by_one: bool`"]
    pub one_by_one: bool,
    #[doc = "`pub sources: BTreeMap<String, Option<BTreeSet<String>>>`"]
    pub sources: BTreeMap<String, Option<BTreeSet<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "sight")]
#[doc = "`pub enum MainSight`"]
pub enum MainSight {
    #[doc = "`Unknown`"]
    Unknown,
    #[doc = "`Nothing`"]
    Nothing,
    #[doc = "`Empty`"]
    Empty,
    #[doc = "`Listed`"]
    Listed {
        #[doc = "`ids: BTreeSet<String>`"]
        ids: BTreeSet<String>,
        #[doc = "`cleared: BTreeSet<String>`"]
        cleared: BTreeSet<String>,
    },
    #[doc = "`Whole`"]
    Whole {
        #[doc = "`removed: BTreeSet<String>`"]
        removed: BTreeSet<String>,
        #[doc = "`behind: bool`"]
        behind: bool,
        #[doc = "`marked: BTreeSet<String>`"]
        marked: BTreeSet<String>,
        #[doc = "`sourced: bool`"]
        sourced: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each answer is independent and sent by name"
)]
#[doc = "`pub struct ForkAnswer`"]
pub struct ForkAnswer {
    #[doc = "`pub question: String`"]
    pub question: String,
    #[doc = "`pub definitions: Option<(u64, String)>`"]
    pub definitions: Option<(u64, String)>,
    #[doc = "`pub permitted: bool`"]
    pub permitted: bool,
    #[doc = "`pub reads_definitions: bool`"]
    pub reads_definitions: bool,
    #[doc = "`pub every_type: bool`"]
    pub every_type: bool,
    #[doc = "`pub every_source: bool`"]
    pub every_source: bool,
    #[doc = "`pub audits: bool`"]
    pub audits: bool,
    #[doc = "`pub explains: bool`"]
    pub explains: bool,
    #[doc = "`pub reveals: BTreeSet<String>`"]
    pub reveals: BTreeSet<String>,
    #[doc = "`pub declassifies: BTreeSet<String>`"]
    pub declassifies: BTreeSet<String>,
    #[doc = "`pub sources: BTreeMap<String, MainSight>`"]
    pub sources: BTreeMap<String, MainSight>,
}

impl ForkQuestion {
    #[doc = "`pub fn read(body: &str) -> Result<Self, Refusal>`\n\n# Errors\n\n`Result<Self, Refusal>`"]
    pub fn read(body: &str) -> Result<Self, Refusal> {
        serde_json::from_str(body)
            .map_err(|_error| Refusal::invalid("the fork's question is not valid"))
    }

    #[doc = "`pub fn digest(&self, scope: &CellScope, actor: &str) -> Result<String, Refusal>`\n\n# Errors\n\n`Result<String, Refusal>`"]
    pub fn digest(&self, scope: &CellScope, actor: &str) -> Result<String, Refusal> {
        norn_ir::canonical::domain_hash_hex(QUESTION_DOMAIN, &(scope.key(), actor, self))
            .map_err(Refusal::host)
    }
}

pub(crate) fn is_own_record(name: &str) -> bool {
    KernelRecordKind::ALL
        .iter()
        .any(|kind| kind.as_str() == name)
}

fn too_many() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "fork.too_many_records",
        "this copy has too many records to check one by one",
        "name the records, or use an account that may read the whole type",
    )
}

struct Main<'a, 'h, E: SqlEngine> {
    host: &'a Reads<'h, E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    horizon: u64,
    reveals: &'a BTreeSet<String>,
}

enum Standing {
    Unknown,
    Redefined,
    RowByRow,
    Empty,
    Whole(MainSight),
}

impl<E: SqlEngine> Main<'_, '_, E> {
    fn opens(&self, object_type: &str) -> bool {
        mapped(
            self.host.scope(),
            self.access,
            self.actor,
            Population,
            object_type,
            None,
        )
        .is_ok_and(|access| {
            self.host.read_permitted(&ReadRequest {
                capability: Population,
                access: &access,
            })
        })
    }

    fn reads_all(&self, kinds: &BTreeSet<String>, capabilities: &[ReadCapability]) -> bool {
        let sources: Vec<_> = kinds
            .iter()
            .map(|kind| norn_cell::flow_run::RunQuestionSource {
                source_type: kind.clone(),
                requires_sources: false,
            })
            .collect();
        capabilities.iter().all(|&capability| {
            question_sources_permitted(self.host, self.access, self.actor, &sources, capability)
        })
    }

    fn standing(
        &self,
        reader: &HostReader<'_, E>,
        object_type: &str,
    ) -> Result<Standing, norn_cell::CellError> {
        let model = reader.model();
        if !model.has_type(object_type) {
            return Ok(Standing::Unknown);
        }
        let kinds = reader.kinds_of(object_type);
        let (mut removed, mut marked) = (BTreeSet::new(), BTreeSet::new());
        let (mut behind, mut redefined) = (false, false);
        let mut saved = false;
        for kind in &kinds {
            saved |= reader.ever_saved(kind)?;
        }
        let mut clear = self.reads_all(&kinds, &[Population, Values])
            && reader.quarantined_object_types(object_type)?.is_empty();
        for kind in &kinds {
            let Some(head) = reader.type_head(kind, self.horizon)? else {
                return Ok(Standing::Redefined);
            };
            redefined |= head.defined > self.horizon;
            behind |= head.unlinked > self.horizon;
            if !clear {
                continue;
            }
            removed.extend(head.removed);
            for (property, ids) in reader.carried_markings(MAIN_WORLD, kind)? {
                clear &= ids.is_subset(self.reveals);
                if !ids.is_empty() {
                    marked.insert(property);
                }
            }
        }
        if clear {
            behind |= redefined || !removed.is_empty();
            return Ok(Standing::Whole(MainSight::Whole {
                removed,
                behind,
                marked,
                sourced: self.reads_all(&kinds, &[Sources]),
            }));
        }
        Ok(if !saved {
            Standing::Empty
        } else if redefined {
            Standing::Redefined
        } else {
            Standing::RowByRow
        })
    }

    fn standing_now(
        &self,
        object_type: &str,
        start: &mut Option<Version>,
    ) -> Result<Standing, Refusal> {
        locked(self.host, self.access, start, |reader| {
            self.standing(reader, object_type).map_err(Refusal::host)
        })
    }

    fn every_type(&self, start: &mut Option<Version>) -> Result<(bool, bool), Refusal> {
        let kinds: Vec<String> = locked(self.host, self.access, start, |reader| {
            Ok(reader
                .model()
                .object_types()
                .map(|kind| kind.name.as_str())
                .filter(|kind| !is_own_record(kind))
                .map(str::to_owned)
                .collect())
        })?;
        let mut every_source = true;
        for kind in kinds {
            match self.standing_now(&kind, start)? {
                Standing::Whole(MainSight::Whole { sourced, .. }) => every_source &= sourced,
                Standing::Empty => {}
                Standing::Whole(_)
                | Standing::Unknown
                | Standing::Redefined
                | Standing::RowByRow => return Ok((false, false)),
            }
        }
        Ok((true, every_source))
    }

    fn listed(
        &self,
        object_type: &str,
        named: Option<&BTreeSet<String>>,
        start: &mut Option<Version>,
    ) -> Result<MainSight, Refusal> {
        let mut cache = RowVisibilityCache::new(self.host, self.access, self.actor);
        let mut ids = BTreeSet::new();
        let mut cleared: BTreeSet<String> = locked(self.host, self.access, start, |reader| {
            reader
                .model()
                .effective_property_types(object_type)
                .map_err(Refusal::host)
        })?
        .into_iter()
        .map(|(property, _)| property)
        .collect();
        let mut named = named.map(|ids| ids.iter());
        let mut cursor: Option<String> = None;
        let mut seen_rows = 0_usize;
        loop {
            let (batch, ended) = locked(self.host, self.access, start, |reader| {
                let (rows, ended) = if let Some(named) = named.as_mut() {
                    let some: Vec<&str> = named
                        .by_ref()
                        .take(SCAN_BATCH)
                        .map(String::as_str)
                        .collect();
                    let ended = some.len() < SCAN_BATCH;
                    (
                        reader.governed_objects(MAIN_WORLD, object_type, &some),
                        ended,
                    )
                } else {
                    let rows = reader.governed_objects_after(
                        MAIN_WORLD,
                        object_type,
                        cursor.as_deref(),
                        SCAN_BATCH,
                    );
                    let ended = rows.as_ref().map_or(0, Vec::len) < SCAN_BATCH;
                    (rows, ended)
                };
                Ok((rows_with_sources(reader, rows)?, ended))
            })?;
            cursor = batch.last().map(|(row, _)| row.id.clone());
            let visible = grid_visibility_cached(&mut cache, batch);
            let checked =
                held_marked_disclosed(self.host, self.access, self.actor, None, visible, start)?;
            let rows: Vec<_> = checked
                .rows
                .into_iter()
                .filter_map(|row| project_listed_row(self.host, self.actor, &checked.catalog, row))
                .filter_map(|row| match row {
                    DisclosedListed::Withheld(_) => None,
                    DisclosedListed::Projected { row, projected } => Some((row, projected)),
                })
                .collect();
            seen_rows = seen_rows.saturating_add(rows.len());
            if seen_rows > MAX_LISTED {
                return Err(too_many());
            }
            locked(self.host, self.access, start, |reader| {
                for (row, projected) in rows {
                    let written = reader
                        .last_written(&row.object_type, &row.id)
                        .map_err(Refusal::host)?;
                    if written.is_none_or(|commit| commit > self.horizon) {
                        continue;
                    }
                    cleared.retain(|property| {
                        !projected.masked.contains_key(property)
                            && !projected.withheld.contains(property)
                    });
                    ids.insert(row.id);
                }
                Ok(())
            })?;
            if ended {
                return Ok(MainSight::Listed { ids, cleared });
            }
        }
    }
}

fn holds<E: SqlEngine>(host: &DevHost<E>, actor: &str, operation: Operation) -> bool {
    host.authorizer
        .authorize(&AccessRequest {
            scope: host.scope(),
            actor: Some(actor),
            operation,
        })
        .is_ok()
}

fn allowed<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    operation: &ForkOperation,
) -> Result<bool, Refusal> {
    let admitted = match operation {
        ForkOperation::Read => true,
        ForkOperation::Define => holds(host, actor, Operation::WriteDefinitions),
        ForkOperation::Act { action_id, .. } => {
            holds(host, actor, Operation::CallAction(action_id.clone()))
        }
    };
    let ForkOperation::Act {
        action_id,
        target: (object_type, key),
        ids,
        input,
    } = operation
    else {
        return Ok(admitted);
    };
    Ok(admitted
        && may_act(
            host,
            actor,
            (action_id, ids, input),
            &FactKey::new(object_type.clone(), key.clone()),
        )?)
}

type Asked<'a> = (&'a str, &'a BTreeMap<String, String>, &'a RuntimeObject);

#[cfg(not(target_arch = "wasm32"))]
fn may_act<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    (action_id, ids, input): Asked<'_>,
    target: &FactKey,
) -> Result<bool, Refusal> {
    crate::actions::v2::native::allows_in_fork(
        host,
        actor,
        &norn_cell_wasm::ActionMsg {
            action_id: action_id.to_owned(),
            ids: ids.clone(),
            input: input.clone(),
            idempotency_key: String::new(),
        },
        target,
    )
}

#[cfg(target_arch = "wasm32")]
fn may_act<E: SqlEngine>(
    _host: &DevHost<E>,
    _actor: &str,
    _asked: Asked<'_>,
    _target: &FactKey,
) -> Result<bool, Refusal> {
    Ok(false)
}

#[doc = "`pub fn answer<E: SqlEngine>(host: &DevHost<E>, actor: &LocalActor, question: &ForkQuestion) -> Result<ForkAnswer, Refusal>`\n\n# Errors\n\n`Result<ForkAnswer, Refusal>`"]
pub fn answer<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &LocalActor,
    question: &ForkQuestion,
) -> Result<ForkAnswer, Refusal> {
    let person = actor.user_id.as_str();
    let host = &host.reads_with_writes();
    with_actor(Some(actor), || {
        let access = PolicyObjectAccess;
        let mut start = None;
        let (marking_ids, held, definitions) = locked(host, &access, &mut start, |reader| {
            Ok((
                host.marking_catalog(reader)?
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
                reader
                    .holds_receipt(&question.horizon)
                    .map_err(Refusal::host)?,
                reader
                    .active_definitions_identity()
                    .map_err(Refusal::host)?,
            ))
        })?;
        if !held {
            return Err(read_denied());
        }
        let granted = |holds: &dyn Fn(&str) -> bool| -> BTreeSet<String> {
            marking_ids.iter().filter(|id| holds(id)).cloned().collect()
        };
        let reveals = granted(&|id| host.reveals(person, id));
        let declassifies = granted(&|id| host.authorizer.declassify(person, id));
        let main = Main {
            host,
            access: &access,
            actor: person,
            horizon: question.horizon.commits,
            reveals: &reveals,
        };
        let mut sources = BTreeMap::new();
        let mut asks_every_type =
            question.every_type || question.operation == ForkOperation::Define;
        for (object_type, named) in &question.sources {
            let sight = match main.standing_now(object_type, &mut start)? {
                Standing::Unknown => {
                    asks_every_type = true;
                    MainSight::Unknown
                }
                Standing::Redefined => MainSight::Nothing,
                Standing::Whole(whole) => whole,
                Standing::Empty if !question.one_by_one => MainSight::Empty,
                Standing::RowByRow if !question.one_by_one => MainSight::Nothing,
                Standing::RowByRow | Standing::Empty => {
                    let listed = main.listed(object_type, named.as_ref(), &mut start)?;
                    let none = matches!(&listed, MainSight::Listed { ids, .. } if ids.is_empty());
                    if none && !main.opens(object_type) {
                        MainSight::Nothing
                    } else {
                        listed
                    }
                }
            };
            sources.insert(object_type.clone(), sight);
        }
        let explains = match &question.operation {
            ForkOperation::Read | ForkOperation::Define => false,
            ForkOperation::Act { action_id, .. } => {
                host.authorizer
                    .disclose_refusal_detail(&RefusalDetailRequest {
                        scope: host.scope(),
                        actor: person,
                        action_id,
                    })
            }
        };
        let (every_type, every_source) = if asks_every_type {
            main.every_type(&mut start)?
        } else {
            (false, false)
        };
        let answer = ForkAnswer {
            question: question.digest(host.scope(), person)?,
            definitions,
            permitted: allowed(host, person, &question.operation)?,
            reads_definitions: holds(host, person, Operation::ReadDefinitions),
            every_type,
            every_source,
            audits: host.audits(person),
            explains,
            reveals,
            declassifies,
            sources,
        };
        locked(host, &access, &mut start, |_| Ok(()))?;
        Ok(answer)
    })
}
