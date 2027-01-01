use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::ReadPath;
use norn_ir::{LinkId, ObjectTypeName};
use serde::{Deserialize, Serialize};

use crate::cell_host::{
    CellHost, FactKey, FactVersion, LinkKey, LinkMarkingsLookup, LinkReadTarget,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::TypeCatalog;

use super::beyond::beyond;
use super::bind::{MAX_LINK_KEY_BYTES, link_holder};
use super::rules::{LinkLog, Snapshot, V2Policy, View};
use super::{ActionRefusal, Bound, Refused};

const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceRecord {
    pub key: FactKey,
    pub fields: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnreachedPath {
    pub from: ObjectTypeName,
    pub links: Vec<LinkId>,
    pub field: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultSources {
    pub records: Vec<SourceRecord>,
    pub links: Vec<LinkReadTarget>,
    pub unreached: BTreeSet<UnreachedPath>,
    pub unknown: bool,
}

fn concrete<H: CellHost + ?Sized>(host: &H, key: &FactKey) -> Result<FactKey, H::Error> {
    let stored = host
        .load_reference(key, MAX_LINK_KEY_BYTES)?
        .and_then(|row| row.concrete_type);
    Ok(stored.map_or_else(
        || key.clone(),
        |object_type| FactKey::new(object_type.as_str(), key.key.clone()),
    ))
}

fn stopped<H: CellHost + ?Sized>(
    view: &View<'_, H>,
    path: &ReadPath,
) -> Result<Option<UnreachedPath>, Refused<H::Error>> {
    let Some(&start) = view.aliases.get(path.alias.as_str()) else {
        return Ok(None);
    };
    let mut at = start.clone();
    for (index, hop) in path.hops.iter().enumerate() {
        let Some(holder) = link_holder(view.host, view.policy, &at, &hop.0)? else {
            return Ok(None);
        };
        let from = holder.object_type.clone();
        let log = view.log.borrow();
        let Some(targets) = log.get(&(holder, hop.0.clone())) else {
            return Ok(None);
        };
        if let [one] = targets.as_slice() {
            let next = view.host.load(&one.key.target);
            if next.map_err(super::super::host_failure)?.exists() {
                at = one.key.target.clone();
                continue;
            }
        }
        return Ok(Some(UnreachedPath {
            from,
            links: path.hops.get(index..).unwrap_or_default().to_vec(),
            field: path.property.as_str().to_owned(),
        }));
    }
    Ok(None)
}

fn unreached<H: CellHost + ?Sized>(
    view: &View<'_, H>,
    (rows, _, traced): &Snapshot,
) -> Result<BTreeSet<UnreachedPath>, Refused<H::Error>> {
    let mut found = BTreeSet::new();
    for path in traced.keys().filter(|path| !rows.contains_key(*path)) {
        found.extend(stopped(view, path)?);
        found.extend(
            view.types
                .get(path.alias.as_str())
                .map(|start| UnreachedPath {
                    from: (*start).clone(),
                    links: path.hops.clone(),
                    field: path.property.as_str().to_owned(),
                }),
        );
    }
    Ok(found)
}

fn followed<H: CellHost + ?Sized>(
    host: &H,
    log: &LinkLog,
    links: &mut BTreeMap<LinkKey, FactVersion>,
    found: &mut ResultSources,
) -> Result<(), H::Error> {
    for ((source, link), targets) in log.borrow().iter() {
        let mut reached = !targets.is_empty();
        for target in targets {
            reached &= host.load(&target.key.target)?.exists();
            links.insert(target.key.clone(), target.version);
        }
        if !reached {
            found.unreached.insert(UnreachedPath {
                from: source.object_type.clone(),
                links: vec![LinkId(link.clone())],
                field: String::new(),
            });
        }
        found.unknown |= targets.is_empty()
            && host
                .read_link_targets(source, link, 2, MAX_LINK_KEY_BYTES)?
                .is_none();
    }
    Ok(())
}

pub(super) fn collect<H: CellHost + ?Sized>(
    view: &View<'_, H>,
    catalog: &TypeCatalog<'_>,
    (bound, governed): (&[Bound], &[&Bound]),
    snapshot: &Snapshot,
) -> Result<ResultSources, Refused<H::Error>> {
    let mut found = ResultSources::default();
    let log = LinkLog::default();
    let mut laws = Snapshot::default();
    let walk = View {
        host: view.host,
        policy: view.policy,
        aliases: view.aliases.clone(),
        types: view.types.clone(),
        pending: BTreeMap::new(),
        links: &[],
        log: &log,
        today: view.today,
    };
    for (row, _, rule) in walk.written_laws(governed.iter().copied())? {
        for path in rule.reads.keys() {
            let path = ReadPath {
                alias: row.name.clone(),
                ..path.clone()
            };
            match walk.snapshot(catalog, std::iter::once(&path), &mut laws) {
                Ok(()) => {}
                Err(ActionRefusal::SliceObjectMissing { .. }) => found.unknown = true,
                Err(error) => return Err(error),
            }
        }
    }
    found.unreached.extend(unreached(view, snapshot)?);
    found.unreached.extend(unreached(&walk, &laws)?);
    let mut links = BTreeMap::new();
    for log in [view.log, &log] {
        followed(view.host, log, &mut links, &mut found).map_err(super::super::host_failure)?;
    }
    found.links = links
        .into_iter()
        .map(|(key, version)| LinkReadTarget { key, version })
        .collect();
    let model = CommitModel::new(catalog);
    let whole: BTreeSet<CanonicalKey> = bound
        .iter()
        .map(|row| model.canonical_key(&row.key))
        .collect();
    let mut records: BTreeMap<CanonicalKey, (&FactKey, BTreeSet<String>)> = BTreeMap::new();
    let bound = bound.iter().filter(|row| row.state.exists());
    for (key, field) in bound.map(|row| (&row.key, "")).chain(
        snapshot
            .0
            .iter()
            .chain(&laws.0)
            .map(|(path, (key, _))| (key, path.property.as_str())),
    ) {
        let (_, fields) = records
            .entry(model.canonical_key(key))
            .or_insert_with(|| (key, BTreeSet::new()));
        if !field.is_empty() {
            fields.insert(field.to_owned());
        }
    }
    for (canonical, (key, mut fields)) in records {
        let key = concrete(view.host, key).map_err(super::super::host_failure)?;
        let Some(object) = catalog.effective_type(&key.object_type) else {
            found.unknown = true;
            continue;
        };
        let keys = object.keys.iter().flat_map(|key| &key.components);
        fields.extend(keys.map(|field| field.as_str().to_owned()));
        if whole.contains(&canonical) {
            let every = object.properties.iter();
            fields.extend(every.map(|field| field.id.as_str().to_owned()));
        }
        found.records.push(SourceRecord { key, fields });
    }
    Ok(found)
}

pub fn source_markings<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    sources: &ResultSources,
) -> Result<BTreeSet<String>, H::Error> {
    let unknown = || BTreeSet::from([UNKNOWN_LINEAGE.to_owned()]);
    let mut found = BTreeSet::new();
    if sources.unknown {
        found.extend(unknown());
    }
    for record in &sources.records {
        let key = concrete(host, &record.key)?;
        let version = host.load(&key)?.version;
        let fields: Vec<&str> = record.fields.iter().map(String::as_str).collect();
        let markings = host.fact_property_markings(&key, version, Some(&fields))?;
        found.extend(markings.unwrap_or_else(unknown));
    }
    for link in &sources.links {
        found.extend(match host.link_markings(&link.key)? {
            LinkMarkingsLookup::Known(markings) => markings,
            LinkMarkingsLookup::Unavailable => unknown(),
        });
        let state = host.load_link(&link.key)?;
        let same = state.exists() && state.version == link.version;
        if !same && host.stores_link_markings(&link.key)? {
            found.extend(unknown());
        }
    }
    for path in &sources.unreached {
        let read = (path.links.as_slice(), path.field.as_str());
        match beyond((catalog, policy), &path.from, read) {
            Some(markings) => {
                found.extend(markings.record);
                found.extend(markings.field);
            }
            None => found.extend(unknown()),
        }
    }
    Ok(found)
}
