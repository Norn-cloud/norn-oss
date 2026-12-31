use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_checker::v2_ext::value_flows::{MarkedPlace, ReachedFields, ValueFlows};
use norn_ir::{ArtifactEnvelope, MarkingId};

use super::HostStore;
use super::marking_changes::{installed_in, installing_commit, keep_stated, marked_after_saving};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::model::Model;
use crate::system::MARKING_OCCURRENCE;

type Marked = BTreeMap<MarkedPlace, BTreeSet<MarkingId>>;

#[derive(Debug, Clone, Default)]
pub(crate) struct EarlierFlows {
    file: Option<u64>,
    versions: BTreeMap<u64, u64>,
    sets: BTreeSet<String>,
    flows: ValueFlows,
}

impl EarlierFlows {
    fn size(&self) -> usize {
        self.flows
            .size()
            .saturating_add(self.versions.len())
            .saturating_add(self.sets.len())
    }

    #[cfg(test)]
    pub(crate) const fn versions(&self) -> &BTreeMap<u64, u64> {
        &self.versions
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewlyMarked(Marked);

#[derive(Debug)]
pub struct EarlierSet {
    commit_seq: u64,
    canonical_set: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopiedMarkings {
    pub fields: ReachedFields,
    pub unread: BTreeSet<String>,
    pub unread_versions: BTreeSet<u64>,
    pub unread_origin: bool,
}

#[derive(Debug)]
pub struct FlowWalk {
    earlier: Arc<EarlierFlows>,
    open: BTreeSet<u64>,
    unread: BTreeSet<u64>,
    unread_origin: bool,
}

impl FlowWalk {
    pub fn next_version(&mut self) -> Option<u64> {
        self.open.pop_first()
    }

    pub fn add(&mut self, version: u64, found: Result<EarlierSet, CellError>) {
        let Ok(found) = found else {
            self.unread.insert(version);
            return;
        };
        let digest = crate::retained::payload_sha256(&found.canonical_set);
        if !self.earlier.sets.contains(&digest) {
            let Ok(artifacts) = serde_json::from_str::<Vec<ArtifactEnvelope>>(&found.canonical_set)
            else {
                self.unread.insert(version);
                return;
            };
            let earlier = Arc::make_mut(&mut self.earlier);
            earlier.flows.add(&artifacts);
            earlier.sets.insert(digest);
        }
        Arc::make_mut(&mut self.earlier)
            .versions
            .insert(version, found.commit_seq);
    }

    pub fn answer(
        &self,
        candidate: &Model,
        marked: &NewlyMarked,
    ) -> Result<CopiedMarkings, CellError> {
        let mut now = Marked::new();
        for object in candidate.object_types() {
            now.extend(applied_places(candidate, object.name.as_str())?);
        }
        Ok(CopiedMarkings {
            fields: self.earlier.flows.reached(&marked.0, &now),
            unread: self.earlier.flows.unread().clone(),
            unread_versions: self.unread.clone(),
            unread_origin: self.unread_origin,
        })
    }
}

fn marked_places(model: &Model, object_type: &str) -> Result<Marked, CellError> {
    let stated = model.definition_markings(object_type)?.into_iter();
    Ok(stated
        .map(|(place, markings)| marked_place(object_type, &place, markings))
        .collect())
}

fn applied_places(model: &Model, object_type: &str) -> Result<Marked, CellError> {
    let stated = model.definition_markings(object_type)?.into_iter();
    let mut applied = stated
        .map(|(place, markings)| (place, markings.into_iter().collect()))
        .collect::<BTreeMap<String, BTreeSet<String>>>();
    model.close_computed_markings(object_type, &mut applied)?;
    Ok(applied
        .into_iter()
        .map(|(place, markings)| marked_place(object_type, &place, markings))
        .collect())
}

fn marked_place(
    object_type: &str,
    place: &str,
    markings: impl IntoIterator<Item = String>,
) -> (MarkedPlace, BTreeSet<MarkingId>) {
    let place = if place == MARKING_OCCURRENCE {
        MarkedPlace::whole(object_type)
    } else {
        MarkedPlace::field(object_type, place)
    };
    (place, markings.into_iter().map(MarkingId).collect())
}

fn newly_marked_places(
    previous: &Model,
    candidate: &Model,
    object_type: &str,
) -> Result<Marked, CellError> {
    let mut added = marked_places(candidate, object_type)?;
    if previous.has_type(object_type) {
        for (place, held) in marked_places(previous, object_type)? {
            if let Some(markings) = added.get_mut(&place) {
                markings.retain(|marking| !held.contains(marking));
            }
        }
    }
    let whole = MarkedPlace::whole(object_type);
    let on_the_type = added.get(&whole).cloned().unwrap_or_default();
    for (place, markings) in &mut added {
        if *place != whole {
            markings.retain(|marking| !on_the_type.contains(marking));
        }
    }
    added.retain(|_, markings| !markings.is_empty());
    Ok(added)
}

impl<E: SqlEngine> HostStore<E> {
    pub fn check_active(&self, version: u64, commit_seq: u64) -> Result<(), CellError> {
        let active = self.read().active_definitions_identity()?;
        let active = active.map(|(version, _)| version);
        if active == Some(version) && installing_commit(&self.conn, version)? == Some(commit_seq) {
            return Ok(());
        }
        Err(CellError::DefinitionVersionConflict {
            expected: Some(version),
            actual: active,
        })
    }

    pub fn marks_saved_values(&self, candidate: &Model) -> Result<bool, CellError> {
        self.read().check_live()?;
        let marked = marked_after_saving(&self.conn, &self.model, candidate)?;
        Ok(self.newly_marked(candidate, &marked)?.is_some())
    }

    pub fn newly_marked(
        &self,
        candidate: &Model,
        marked_after_saving: &BTreeSet<String>,
    ) -> Result<Option<NewlyMarked>, CellError> {
        let mut added = Marked::new();
        for object_type in marked_after_saving {
            added.extend(newly_marked_places(&self.model, candidate, object_type)?);
        }
        Ok((!added.is_empty()).then_some(NewlyMarked(added)))
    }

    pub fn flow_walk(&self, active: u64) -> Result<FlowWalk, CellError> {
        self.read().check_live()?;
        let file = self.conn.external_data_version()?;
        let mut earlier = Arc::clone(&self.earlier_markings.borrow().flows);
        let last = earlier.versions.last_key_value();
        let last = last.map(|(version, commit_seq)| (*version, *commit_seq));
        let continues = match last {
            Some((version, commit_seq)) if earlier.file == file && version <= active => {
                installing_commit(&self.conn, version)? == Some(commit_seq)
            }
            _ => false,
        };
        if !continues {
            earlier = Arc::new(EarlierFlows {
                file,
                ..EarlierFlows::default()
            });
        }
        let open = (1..=active)
            .filter(|version| !earlier.versions.contains_key(version))
            .collect();
        Ok(FlowWalk {
            earlier,
            open,
            unread: BTreeSet::new(),
            unread_origin: !matches!(installing_commit(&self.conn, 1), Ok(Some(1))),
        })
    }

    pub fn earlier_set(&self, version: u64, with_markings: bool) -> Result<EarlierSet, CellError> {
        self.read().check_live()?;
        if with_markings {
            self.earlier_markings.borrow_mut().follow_file(&self.conn)?;
        }
        let (commit_seq, install) = installed_in(&self.conn, version)?;
        if with_markings {
            let at = (version, commit_seq);
            let _kept = keep_stated(at, &install, &self.earlier_markings);
        }
        Ok(EarlierSet {
            commit_seq,
            canonical_set: install.installed.canonical_set,
        })
    }

    pub fn keep_flows(&self, walk: FlowWalk) -> Result<(), CellError> {
        let file = self.conn.external_data_version()?;
        let mut kept = self.earlier_markings.borrow_mut();
        if walk.earlier.file == file {
            kept.flows = if walk.earlier.size() > kept.most_flows {
                Arc::default()
            } else {
                walk.earlier
            };
        }
        Ok(())
    }
}
