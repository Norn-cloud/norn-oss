use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::copied_values::EarlierFlows;
use super::{DefinitionInstallRecord, HostStore, InstalledDefinitionSet};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::migration::{StorageChains, storage_chains};
use crate::model::{MarkedObjects, Model};
use crate::read::{HostReader, to_i64, to_u64};
use crate::system::{DEFINITION_VERSION, FACT_VALUES, LINK_VERSIONS, MARKING_OCCURRENCE, VERSIONS};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};

pub const MOST_LINKS_COUNTED: u64 = 1_000_000;
const MOST_MARKINGS_KEPT: usize = 32_768;
const MOST_FLOWS_KEPT: usize = 131_072;
const SAVED_ROWS_AT_ONCE: usize = 2_000;

type MarkedPlaces = BTreeMap<String, Vec<(String, bool)>>;
type MarkedTypes = BTreeMap<String, Arc<MarkedPlaces>>;
type FirstSaved = BTreeMap<String, u64>;
type SavedRow = (i64, String, i64);

#[derive(Debug)]
struct EarlierVersion {
    commit_seq: u64,
    receipt_sha256: String,
    marked: MarkedTypes,
}

#[derive(Debug, Default)]
struct ReadTo {
    last: SavedRow,
    through: Option<u64>,
}

#[derive(Debug, Default)]
pub(crate) struct SavedTypes {
    pub(crate) first: FirstSaved,
    worlds: BTreeMap<String, ReadTo>,
    through: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavesGoal {
    commit_seq: u64,
    file: Option<u64>,
}

#[derive(Debug)]
struct HeldChain {
    chain: Option<Vec<String>>,
    first: u64,
    last: u64,
}

impl HeldChain {
    fn next_to(&self, version: u64, chain: Option<&Vec<String>>) -> bool {
        self.chain.as_ref() == chain
            && (self.last.checked_add(1) == Some(version)
                || version.checked_add(1) == Some(self.first))
    }
}

#[derive(Debug)]
pub(crate) struct EarlierMarkings {
    pub(crate) most: usize,
    pub(crate) step: usize,
    pub(crate) most_flows: usize,
    pub(crate) flows: Arc<EarlierFlows>,
    file: Option<u64>,
    held: usize,
    full: bool,
    versions: BTreeMap<u64, Arc<EarlierVersion>>,
    known: BTreeSet<Arc<MarkedPlaces>>,
    chains: BTreeMap<String, Vec<HeldChain>>,
    saved_at: Option<(u64, String)>,
    pub(crate) saved: BTreeMap<String, SavedTypes>,
}

impl Default for EarlierMarkings {
    fn default() -> Self {
        Self {
            most: MOST_MARKINGS_KEPT,
            step: SAVED_ROWS_AT_ONCE,
            most_flows: MOST_FLOWS_KEPT,
            flows: Arc::default(),
            file: None,
            held: 0,
            full: false,
            versions: BTreeMap::new(),
            known: BTreeSet::new(),
            chains: BTreeMap::new(),
            saved_at: None,
            saved: BTreeMap::new(),
        }
    }
}

impl EarlierMarkings {
    fn forget(&mut self, file: Option<u64>) {
        *self = Self {
            most: self.most,
            step: self.step,
            most_flows: self.most_flows,
            file,
            ..Self::default()
        };
    }

    pub(super) fn follow_file<E: SqlEngine>(&mut self, engine: &E) -> Result<(), CellError> {
        let file = engine.external_data_version()?;
        if self.file != file {
            self.forget(file);
        }
        Ok(())
    }

    fn keep(
        &mut self,
        version: u64,
        mut found: EarlierVersion,
        chains: StorageChains,
    ) -> Arc<EarlierVersion> {
        let mut size = found.marked.len().saturating_add(1);
        let mut unknown = Vec::new();
        let mut shared = MarkedTypes::new();
        for (name, places) in found.marked {
            let places = if let Some(known) = self.known.get(&places) {
                Arc::clone(known)
            } else {
                size = places
                    .values()
                    .map(Vec::len)
                    .fold(size, usize::saturating_add);
                unknown.push(Arc::clone(&places));
                places
            };
            shared.insert(name, places);
        }
        found.marked = shared;
        for (name, chain) in &chains {
            let held = self.chains.get(name).map_or_default(Vec::as_slice);
            if !held
                .iter()
                .any(|held| held.next_to(version, chain.as_ref()))
            {
                let links = chain.as_ref().map_or(0, Vec::len);
                size = size.saturating_add(links).saturating_add(1);
            }
        }
        let found = Arc::new(found);
        let held = self.held.saturating_add(size);
        if held > self.most {
            self.full = true;
        } else {
            self.held = held;
            self.known.extend(unknown);
            self.versions.insert(version, Arc::clone(&found));
            for (name, chain) in chains {
                self.hold_chain(version, name, chain);
            }
        }
        found
    }

    pub(crate) fn hold_chain(&mut self, version: u64, name: String, chain: Option<Vec<String>>) {
        let held = self.chains.entry(name).or_default();
        if let Some(next) = held
            .iter_mut()
            .find(|held| held.next_to(version, chain.as_ref()))
        {
            next.first = next.first.min(version);
            next.last = next.last.max(version);
        } else {
            held.push(HeldChain {
                chain,
                first: version,
                last: version,
            });
        }
    }

    pub(crate) fn storage_chains<'a>(
        &self,
        (version, commit_seq): (u64, u64),
        names: impl IntoIterator<Item = &'a str>,
    ) -> Option<StorageChains> {
        if self.versions.get(&version)?.commit_seq != commit_seq {
            return None;
        }
        let chain_of = |name: &str| Some((name.to_owned(), self.chain_in(version, name)?.clone()));
        Some(names.into_iter().filter_map(chain_of).collect())
    }

    pub(crate) fn chain_in(&self, version: u64, name: &str) -> Option<&Option<Vec<String>>> {
        let held = self.chains.get(name)?;
        held.iter()
            .find(|held| (held.first..=held.last).contains(&version))
            .map(|held| &held.chain)
    }
}

fn marked_types(objects: &MarkedObjects) -> MarkedTypes {
    let mut found = MarkedTypes::new();
    for (name, stated) in objects.definition_markings() {
        let mut places = MarkedPlaces::new();
        for (place, markings) in stated {
            if !markings.is_empty() {
                let markings = markings
                    .into_iter()
                    .map(|marking| {
                        let loose = objects.is_loose_marking(name, &place, &marking);
                        (marking, loose)
                    })
                    .collect();
                places.insert(place, markings);
            }
        }
        if !places.is_empty() {
            found.insert(name.to_owned(), Arc::new(places));
        }
    }
    found
}

pub(super) fn installing_commit<E: SqlEngine>(
    engine: &E,
    version: u64,
) -> Result<Option<u64>, CellError> {
    let newest = crate::export_journal::head_hash(engine)?.map_or(0, |(commit_seq, _)| commit_seq);
    let newest = to_i64(newest, "commit_seq")?;
    engine
        .query_optional(
            &format!(r#"SELECT "commit_seq" FROM "{DEFINITION_VERSION}" WHERE "version"=?1"#),
            params![to_i64(version, "definitions version")?],
            |row| row.get::<i64>(0),
        )?
        .map(|stored| {
            crate::history_selection::decode_high_water(Some(stored), newest)
                .ok_or(CellError::OutOfRange("definitions commit_seq"))
        })
        .transpose()
}

pub(super) fn installed_in<E: SqlEngine>(
    engine: &E,
    version: u64,
) -> Result<(u64, DefinitionInstallRecord), CellError> {
    let corrupt = |seq: u64, reason: &str| CellError::LedgerCorrupt {
        seq,
        reason: reason.to_owned(),
    };
    let commit_seq = installing_commit(engine, version)?
        .ok_or_else(|| corrupt(version, "installed definitions version is missing"))?;
    let install = crate::export_journal::read_record(engine, commit_seq)?
        .and_then(|record| record.definition_install)
        .filter(|install| install.installed.version == version)
        .ok_or_else(|| {
            corrupt(
                commit_seq,
                "installed definitions version has no typed export record",
            )
        })?;
    Ok((commit_seq, install))
}

pub(super) fn keep_stated(
    (version, commit_seq): (u64, u64),
    install: &DefinitionInstallRecord,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<(), CellError> {
    let known = {
        let earlier = earlier.borrow();
        earlier.full || earlier.versions.contains_key(&version)
    };
    if !known {
        let _kept = keep_install((version, commit_seq), install, earlier)?;
    }
    Ok(())
}

fn stated_in<E: SqlEngine>(
    engine: &E,
    version: u64,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<Arc<EarlierVersion>, CellError> {
    if let Some(found) = earlier.borrow().versions.get(&version) {
        return Ok(Arc::clone(found));
    }
    let (commit_seq, install) = installed_in(engine, version)?;
    keep_install((version, commit_seq), &install, earlier)
}

fn keep_install(
    (version, commit_seq): (u64, u64),
    install: &DefinitionInstallRecord,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<Arc<EarlierVersion>, CellError> {
    let marked = marked_types(&MarkedObjects::of_retained_install(install)?);
    let chains = storage_chains(&install.model.object_types, |_| true);
    let found = EarlierVersion {
        commit_seq,
        receipt_sha256: install.installed.receipt_sha256.clone(),
        marked,
    };
    Ok(earlier.borrow_mut().keep(version, found, chains))
}

pub(crate) fn last_version<E: SqlEngine>(
    engine: &E,
    model: &Model,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<u64, CellError> {
    let Some((active, receipt)) = HostReader::new(engine, model).active_definitions_identity()?
    else {
        return Ok(0);
    };
    let mut earlier = earlier.borrow_mut();
    earlier.follow_file(engine)?;
    let kept = earlier.versions.get(&active);
    let newer = earlier.versions.keys().next_back() > Some(&active);
    if newer || kept.is_some_and(|kept| kept.receipt_sha256 != receipt) {
        let file = earlier.file;
        earlier.forget(file);
    }
    Ok(active)
}

pub(super) fn marked_after_saving<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<BTreeSet<String>, CellError> {
    let mut found = BTreeSet::new();
    for object in candidate.object_types() {
        let name = object.name.as_str();
        let held = if previous.has_type(name) {
            previous.definition_markings(name)?
        } else {
            BTreeMap::new()
        };
        let gains = candidate
            .definition_markings(name)?
            .iter()
            .any(|(place, markings)| {
                let held = held.get(place).map_or_default(Vec::as_slice);
                markings.iter().any(|marking| !held.contains(marking))
            });
        if gains && ever_saved(engine, candidate, name)? {
            found.insert(name.to_owned());
        }
    }
    Ok(found)
}

fn ever_saved<E: SqlEngine>(
    engine: &E,
    model: &Model,
    object_type: &str,
) -> Result<bool, CellError> {
    let root = crate::history_selection::storage_root(object_type, model.chain(object_type)?)
        .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
    Ok(engine
        .query_optional(
            &format!(
                r#"WITH RECURSIVE held(world) AS (
                    SELECT MIN(world) FROM "{VERSIONS}"
                    UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
                    FROM held WHERE held.world IS NOT NULL)
                SELECT 1 FROM held CROSS JOIN "{FACT_VALUES}" AS fv ON fv.world = held.world
                    AND fv.root_type = ?1
                WHERE fv.object_type = ?2 LIMIT 1"#
            ),
            params![root, object_type],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

pub(super) fn holds_commit<E: SqlEngine>(
    engine: &E,
    (commit_seq, hash): &(u64, String),
    newest: u64,
) -> Result<bool, CellError> {
    let (known, newest) = (
        to_i64(*commit_seq, "commit_seq")?,
        to_i64(newest, "commit_seq")?,
    );
    if crate::history_selection::decode_high_water(Some(known), newest).is_none() {
        return Ok(false);
    }
    let held = engine.query_optional(
        r#"SELECT "hash" FROM "_norn_export_journal" WHERE "commit_seq" = ?1"#,
        params![known],
        |row| row.get::<String>(0),
    )?;
    Ok(held.as_ref() == Some(hash))
}

fn follow_head<E: SqlEngine>(engine: &E, earlier: &mut EarlierMarkings) -> Result<u64, CellError> {
    earlier.follow_file(engine)?;
    let head = crate::export_journal::head_hash(engine)?;
    let newest = head.as_ref().map_or(0, |(commit_seq, _)| *commit_seq);
    if earlier.saved_at != head {
        let continues = match &earlier.saved_at {
            Some(known) => holds_commit(engine, known, newest)?,
            None => false,
        };
        if !continues {
            earlier.saved.clear();
        }
        earlier.saved_at = head;
    }
    Ok(newest)
}

fn saved_worlds<E: SqlEngine>(
    engine: &E,
    model: &Model,
    name: &str,
) -> Result<Vec<String>, CellError> {
    let root = crate::history_selection::storage_root(name, model.chain(name)?)
        .ok_or_else(|| CellError::UnknownObjectType(name.to_owned()))?;
    let rows = engine.query(
        &format!(
            r#"WITH RECURSIVE held(world) AS (
                SELECT MIN(world) FROM "{VERSIONS}"
                UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
                FROM held WHERE held.world IS NOT NULL)
            SELECT held.world FROM held WHERE EXISTS (SELECT 1 FROM "{FACT_VALUES}" AS fv
                WHERE fv.world = held.world AND fv.root_type = ?1)"#
        ),
        params![root],
    )?;
    rows.into_iter().map(|row| SqlRow(row).get(0)).collect()
}

fn saved_after<E: SqlEngine>(
    engine: &E,
    (world, root): (&str, &str),
    (commit_seq, id, version): &SavedRow,
    newest: u64,
    most: usize,
) -> Result<Vec<(String, u64, SavedRow)>, CellError> {
    let newest = to_i64(newest, "commit_seq")?;
    let rows = engine.query(
        &format!(
            r#"SELECT "object_type", "commit_seq", "id", "version" FROM "{FACT_VALUES}"
            WHERE "world" = ?1 AND "root_type" = ?2
                AND ("commit_seq", "id", "version") > (?3, ?4, ?5)
            ORDER BY "commit_seq", "id", "version" LIMIT ?6"#
        ),
        params![
            world,
            root,
            *commit_seq,
            id,
            *version,
            i64::try_from(most).unwrap_or(i64::MAX)
        ],
    )?;
    rows.into_iter()
        .map(SqlRow)
        .map(|row| {
            let stored: i64 = row.get(1)?;
            let commit_seq = crate::history_selection::decode_high_water(Some(stored), newest)
                .ok_or(CellError::OutOfRange("saved commit_seq"))?;
            Ok((row.get(0)?, commit_seq, (stored, row.get(2)?, row.get(3)?)))
        })
        .collect()
}

fn saved_root<'a>(model: &'a Model, name: &str) -> Result<&'a str, CellError> {
    crate::history_selection::storage_root(name, model.chain(name)?)
        .ok_or_else(|| CellError::UnknownObjectType(name.to_owned()))
}

fn read_saved<E: SqlEngine>(
    engine: &E,
    (model, name): (&Model, &str),
    (goal, newest): (u64, u64),
    saved: &mut SavedTypes,
    most: usize,
) -> Result<usize, CellError> {
    if saved.through >= Some(goal) {
        return Ok(most);
    }
    let root = saved_root(model, name)?;
    let mut left = most;
    for world in saved_worlds(engine, model, name)? {
        let read = saved.worlds.entry(world.clone()).or_default();
        while read.through < Some(goal) {
            if left == 0 {
                return Ok(0);
            }
            let asked = left.min(SAVED_ROWS_AT_ONCE);
            let rows = saved_after(engine, (&world, root), &read.last, newest, asked)?;
            let found = rows.len();
            if found < asked {
                read.through = Some(newest);
            } else if let Some((_, reached, _)) = rows.last() {
                read.through = reached.checked_sub(1);
            }
            for (object_type, commit_seq, last) in rows {
                let first = saved.first.entry(object_type).or_insert(commit_seq);
                *first = commit_seq.min(*first);
                read.last = last;
            }
            left = left.saturating_sub(found.max(1));
        }
    }
    saved.through = Some(goal);
    Ok(left)
}

fn first_saved<'a, E: SqlEngine>(
    engine: &E,
    model: &Model,
    names: &BTreeSet<&'a str>,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<BTreeMap<&'a str, u64>, CellError> {
    let mut first = BTreeMap::new();
    if names.is_empty() {
        return Ok(first);
    }
    let mut earlier = earlier.borrow_mut();
    let newest = follow_head(engine, &mut earlier)?;
    for &name in names {
        let root = saved_root(model, name)?;
        let saved = earlier.saved.entry(root.to_owned()).or_default();
        let _left = read_saved(engine, (model, name), (newest, newest), saved, usize::MAX)?;
        if let Some(seq) = saved.first.get(name) {
            first.insert(name, *seq);
        }
    }
    Ok(first)
}

#[derive(Debug, Default)]
struct Lost {
    stated: BTreeMap<DroppedMarking, u64>,
    loose: BTreeMap<DroppedMarking, u64>,
}

impl Lost {
    fn note(
        &mut self,
        before: &MarkedTypes,
        (candidate, now): (&Model, &BTreeMap<&str, BTreeMap<String, Vec<String>>>),
        until: u64,
    ) {
        for (&name, now) in now {
            let Some(before) = before.get(name) else {
                continue;
            };
            let whole = before.get(MARKING_OCCURRENCE);
            let kept_whole = now.get(MARKING_OCCURRENCE).map_or_default(Vec::as_slice);
            for (place, markings) in before.iter() {
                let kept = now.get(place).map_or_default(Vec::as_slice);
                for (marking, loose) in markings {
                    let loose = *loose;
                    let holds = |place: &str, kept: &[String]| {
                        kept.contains(marking)
                            && (loose || !candidate.is_loose_marking(name, place, marking))
                    };
                    if holds(place, kept) || holds(MARKING_OCCURRENCE, kept_whole) {
                        continue;
                    }
                    let named_by_the_type = place != MARKING_OCCURRENCE
                        && whole
                            .and_then(|whole| whole.iter().find(|(held, _)| held == marking))
                            .is_some_and(|(_, whole_loose)| loose || !whole_loose);
                    if named_by_the_type {
                        continue;
                    }
                    let found = if loose {
                        &mut self.loose
                    } else {
                        &mut self.stated
                    };
                    found
                        .entry(DroppedMarking {
                            object_type: name.to_owned(),
                            property: (place != MARKING_OCCURRENCE).then(|| place.clone()),
                            marking: marking.clone(),
                        })
                        .or_insert(until);
                }
            }
        }
    }

    fn with_records(mut self, first: &BTreeMap<&str, u64>) -> Self {
        let saved_until = |found: &DroppedMarking, until: &mut u64| {
            let saved = first.get(found.object_type.as_str());
            saved.is_some_and(|seq| *seq < *until)
        };
        self.stated.retain(saved_until);
        self.loose.retain(saved_until);
        self.loose
            .retain(|found, _| !self.stated.contains_key(found));
        self
    }
}

fn lost_markings<E: SqlEngine>(
    engine: &E,
    candidate: &Model,
    names: &BTreeSet<&str>,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<Lost, CellError> {
    let mut lost = Lost::default();
    let first = first_saved(engine, candidate, names, earlier)?;
    if first.is_empty() {
        return Ok(lost);
    }
    let now = first
        .keys()
        .map(|&name| Ok((name, candidate.definition_markings(name)?)))
        .collect::<Result<BTreeMap<_, _>, CellError>>()?;
    let mut until = u64::MAX;
    for version in (1..=last_version(engine, candidate, earlier)?).rev() {
        let before = stated_in(engine, version, earlier)?;
        lost.note(&before.marked, (candidate, &now), until);
        until = before.commit_seq;
    }
    if until > 1 {
        let (_, initial) = crate::export_journal::initial_model(engine)?;
        let before = marked_types(&MarkedObjects::of_initial_snapshot(&initial)?);
        lost.note(&before, (candidate, &now), until);
    }
    Ok(lost.with_records(&first))
}

fn added_types<'a>(previous: &Model, candidate: &'a Model) -> BTreeSet<&'a str> {
    candidate
        .object_types()
        .map(|object| object.name.as_str())
        .filter(|name| !previous.has_type(name))
        .collect()
}

pub(super) fn check_returning_types<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<(), CellError> {
    let added = added_types(previous, candidate);
    let lost = lost_markings(engine, candidate, &added, earlier)?;
    let (mut unmarked, mut missing) = (Vec::new(), Vec::new());
    for found in lost.stated.keys() {
        let name = found.object_type.as_str();
        match &found.property {
            Some(property) if !candidate.definition_markings(name)?.contains_key(property) => {
                missing.push(format!("`{name}.{property}` with `{}`", found.marking));
            }
            Some(property) => unmarked.push(format!("`{}` on `{name}.{property}`", found.marking)),
            None => unmarked.push(format!("`{}` on `{name}`", found.marking)),
        }
    }
    let mut reasons = Vec::new();
    if !unmarked.is_empty() {
        reasons.push(format!(
            "without markings they had: {}. State these markings again",
            unmarked.join(", ")
        ));
    }
    if !missing.is_empty() {
        reasons.push(format!(
            "without marked fields they had: {}. Bring these fields back with their markings",
            missing.join(", ")
        ));
    }
    if reasons.is_empty() {
        return Ok(());
    }
    Err(CellError::DefinitionMigrationRefused(format!(
        "install brings back object types with saved versions {}",
        reasons.join(", and ")
    )))
}

pub(crate) fn markings_to_state_again<E: SqlEngine>(
    engine: &E,
) -> Result<BTreeSet<DroppedMarking>, CellError> {
    let Some((_, model)) = active_model(engine)? else {
        return Ok(BTreeSet::new());
    };
    let names = model
        .object_types()
        .map(|object| object.name.as_str())
        .collect();
    let lost = lost_markings(engine, &model, &names, &RefCell::default())?;
    Ok(lost.stated.into_keys().collect())
}

fn newly_marked_whole<'a>(
    previous: &Model,
    candidate: &'a Model,
) -> Result<Vec<&'a str>, CellError> {
    let mut found = Vec::new();
    for object in candidate.object_types() {
        let name = object.name.as_str();
        let held = if previous.has_type(name) {
            previous.object_markings(name)?
        } else {
            BTreeSet::new()
        };
        if !candidate.object_markings(name)?.is_subset(&held) {
            found.push(name);
        }
    }
    Ok(found)
}

fn saved_links<E: SqlEngine>(
    engine: &E,
    model: &Model,
    object_type: &str,
    most: u64,
) -> Result<u64, CellError> {
    if !model.has_type(object_type) {
        return Ok(0);
    }
    let (chain, aliases) = (
        model.chain(object_type)?,
        model.interface_aliases(object_type),
    );
    let tables = model.tables(object_type)?;
    let (Some(root), Some(own)) = (tables.first(), tables.last()) else {
        return Err(CellError::UnknownObjectType(object_type.to_owned()));
    };
    let (root, own) = (quote_identifier(&root.table), quote_identifier(&own.table));
    let ends = |declared: &str| crate::review_subjects::model_is_a(chain, &aliases, declared);
    let type_of = |row: &str, id: &str| {
        format!(
            r#"(SELECT r."{TYPE_COLUMN}" FROM {root} AS r
                WHERE r."{WORLD_COLUMN}" = {row}."{WORLD_COLUMN}" AND r."{ID_COLUMN}" = {row}."{id}")"#
        )
    };
    let mut unrelated = Vec::new();
    for other in model.object_types() {
        let name = other.name.as_str();
        if model.chain(name)?.first() != chain.first() {
            unrelated.push(name);
        }
    }
    let unrelated = crate::codec::canonical_json(&unrelated)?;
    let to_another = format!(
        r#"AND NOT EXISTS (SELECT 1 FROM "{LINK_VERSIONS}" AS v
            WHERE v."world" = p."{WORLD_COLUMN}" AND v."link_table" = ?3
            AND v."source" = p."{SOURCE_COLUMN}" AND v."target" = p."{TARGET_COLUMN}"
            AND v."target_type" IN (SELECT value FROM json_each(?4)))"#
    );
    let mut found = 0_u64;
    for link in &model.schema().link_tables {
        let from = ends(link.source.as_str());
        let to = ends(link.target.as_str());
        let table = quote_identifier(&link.table);
        let by_target = quote_identifier(&format!("{}/target", link.table));
        let not_yet_counted = if from {
            format!("AND ?1 IS NOT {}", type_of("p", SOURCE_COLUMN))
        } else {
            String::new()
        };
        let shared = !model.has_type(link.target.as_str());
        let starting = (SOURCE_COLUMN, String::new(), String::new(), false);
        let ending = (
            TARGET_COLUMN,
            format!("INDEXED BY {by_target}"),
            not_yet_counted,
            shared,
        );
        for (column, index, not_yet_counted, shared) in from
            .then_some(starting)
            .into_iter()
            .chain(to.then_some(ending))
        {
            let left = most.saturating_sub(found);
            if left == 0 {
                return Ok(found);
            }
            let mut values = params![object_type, to_i64(left, "link count")?].to_vec();
            let to_another = if shared {
                values.push(SqlValue::from(&link.table));
                values.push(SqlValue::from(&unrelated));
                to_another.as_str()
            } else {
                ""
            };
            let rows: i64 = engine.query_row(
                &format!(
                    r#"SELECT COUNT(*) FROM (SELECT 1 FROM {own} AS o CROSS JOIN {table} AS p {index}
                        ON p."{WORLD_COLUMN}" = o."{WORLD_COLUMN}" AND p."{column}" = o."{ID_COLUMN}"
                        WHERE ?1 = {} {not_yet_counted} {to_another} LIMIT ?2)"#,
                    type_of("o", ID_COLUMN)
                ),
                &values,
                |row| row.get(0),
            )?;
            found = found.saturating_add(to_u64(rows, "link count")?);
        }
    }
    Ok(found)
}

fn newly_marked_links<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    most: u64,
) -> Result<BTreeMap<String, u64>, CellError> {
    let mut found = BTreeMap::new();
    for name in newly_marked_whole(previous, candidate)? {
        let links = saved_links(engine, previous, name, most)?;
        if links > 0 {
            found.insert(name.to_owned(), links);
        }
    }
    Ok(found)
}

pub(crate) fn links_marked_by_this_release<E: SqlEngine>(
    engine: &E,
) -> Result<BTreeMap<String, u64>, CellError> {
    let Some((_, model)) = active_model(engine)? else {
        return Ok(BTreeMap::new());
    };
    newly_marked_links(engine, model.as_saved()?, &model, MOST_LINKS_COUNTED)
}

pub(crate) fn active_model<E: SqlEngine>(
    engine: &E,
) -> Result<Option<(InstalledDefinitionSet, Model)>, CellError> {
    let Some(active) = HostStore::read_active_definitions(engine)? else {
        return Ok(None);
    };
    let install = crate::export_journal::read_record(engine, active.commit_seq)?
        .and_then(|record| record.definition_install)
        .ok_or_else(|| CellError::Engine("missing active definition model".to_owned()))?;
    let model = Model::from_retained_install(&install)?;
    Ok(Some((active, model)))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DroppedMarking {
    pub object_type: String,
    pub property: Option<String>,
    pub marking: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkingChanges {
    pub marked_after_saving: BTreeSet<String>,
    pub marked_after_linking: BTreeSet<String>,
    pub dropped: BTreeSet<DroppedMarking>,
}

fn dropped_markings(
    previous: &Model,
    candidate: &Model,
) -> Result<BTreeSet<DroppedMarking>, CellError> {
    let mut dropped = BTreeSet::new();
    for object in previous.object_types() {
        let name = object.name.as_str();
        if !candidate.has_type(name) {
            continue;
        }
        let new = candidate.definition_markings(name)?;
        for (place, markings) in previous.definition_markings(name)? {
            let kept = new.get(&place).map_or_default(Vec::as_slice);
            for marking in markings
                .into_iter()
                .filter(|marking| !kept.contains(marking))
            {
                dropped.insert(DroppedMarking {
                    object_type: name.to_owned(),
                    property: (place != MARKING_OCCURRENCE).then(|| place.clone()),
                    marking,
                });
            }
        }
    }
    Ok(dropped)
}

impl<E: SqlEngine> HostStore<E> {
    pub fn read_saves_ahead(
        &self,
        candidate: &Model,
        goal: Option<SavesGoal>,
    ) -> Result<Option<SavesGoal>, CellError> {
        self.read().check_live()?;
        let added = added_types(&self.model, candidate);
        if added.is_empty() {
            return Ok(None);
        }
        let mut earlier = self.earlier_markings.borrow_mut();
        let newest = follow_head(&self.conn, &mut earlier)?;
        let now = SavesGoal {
            commit_seq: newest,
            file: earlier.file,
        };
        let goal = goal.unwrap_or(now);
        if goal.file != now.file || goal.commit_seq > newest {
            return Ok(None);
        }
        let through = (goal.commit_seq, newest);
        let mut left = earlier.step;
        for name in added {
            let root = saved_root(candidate, name)?;
            let saved = earlier.saved.entry(root.to_owned()).or_default();
            left = read_saved(&self.conn, (candidate, name), through, saved, left)?;
            if saved.through < Some(goal.commit_seq) {
                return Ok(Some(goal));
            }
        }
        Ok(None)
    }

    pub fn unread_definitions(&self, candidate: &Model) -> Result<Vec<u64>, CellError> {
        self.read().check_live()?;
        let added = added_types(&self.model, candidate);
        let earlier = &self.earlier_markings;
        if first_saved(&self.conn, candidate, &added, earlier)?.is_empty() {
            return Ok(Vec::new());
        }
        let last = last_version(&self.conn, &self.model, earlier)?;
        let earlier = earlier.borrow();
        if earlier.full {
            return Ok(Vec::new());
        }
        Ok((1..=last)
            .filter(|version| !earlier.versions.contains_key(version))
            .collect())
    }

    pub fn read_definitions_ahead(&self, version: u64) -> Result<bool, CellError> {
        self.read().check_live()?;
        self.earlier_markings.borrow_mut().follow_file(&self.conn)?;
        let _found = stated_in(&self.conn, version, &self.earlier_markings)?;
        Ok(!self.earlier_markings.borrow().full)
    }

    pub fn marking_changes(&self, candidate: &Model) -> Result<MarkingChanges, CellError> {
        self.read().check_live()?;
        let mut dropped = dropped_markings(&self.model, candidate)?;
        let added = added_types(&self.model, candidate);
        let lost = lost_markings(&self.conn, candidate, &added, &self.earlier_markings)?;
        dropped.extend(lost.loose.into_keys());
        Ok(MarkingChanges {
            marked_after_saving: marked_after_saving(&self.conn, &self.model, candidate)?,
            marked_after_linking: newly_marked_links(&self.conn, &self.model, candidate, 1)?
                .into_keys()
                .collect(),
            dropped,
        })
    }
}
