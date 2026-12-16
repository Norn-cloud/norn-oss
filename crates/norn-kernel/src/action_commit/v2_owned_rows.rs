#![doc = " `action.ownedRows`: replace the rows of `binding.collection` with the list"]
#![doc = " in input field `input`, inside the action's one commit."]
#![doc = ""]
#![doc = " - The live rows linked to `(parent, collection)`, in `(order, key)` order,"]
#![doc = "   take the list's items in place: row `n` (1-based) holds item `n` alone"]
#![doc = "   (its lifecycle states kept), its key in its row-id property and `n` in"]
#![doc = "   its order property. Items past the live rows go to fresh rows keyed by a"]
#![doc = "   digest of the parent's type and key, the collection, the call and `n`,"]
#![doc = "   so no deleted or unlinked key is ever reused and a retry replays the"]
#![doc = "   recorded call. Live rows past the list are deleted when the collection"]
#![doc = "   cascades, unlinked otherwise."]
#![doc = " - The caller is cleared for the collection link before its set is read."]
#![doc = "   The set is fenced; its link markings, each existing row's occurrence and"]
#![doc = "   lifecycle markings, and every read of the child's write laws join"]
#![doc = "   `commit_pc`. Row refusals wait until the labels clear."]
#![doc = " - Every child post-state joins the summary as a public write under its"]
#![doc = "   declared sink label, takes its lifecycle's initial state or a declared"]
#![doc = "   transition, is authorized on its post-state and is checked by its type's"]
#![doc = "   write laws and `noOverlap` laws in the same commit."]
#![doc = " - Refused: a list longer than the collection's `max`, or more than"]
#![doc = "   [`MAX_ROWS`] rows across clauses; a collection the catalog does not"]
#![doc = "   declare; a child type with a consumption discipline or protected"]
#![doc = "   properties; a law of any type that reads a child row through a link; and,"]
#![doc = "   since the owned-row proof waives the host's owned-row and protected-write"]
#![doc = "   checks for the whole commit, any other write or link those checks refuse"]
#![doc = "   ([`guard`])."]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::Value;
use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, ImplicitRead, LabelExpr, LabelSet, WriteSite};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    Decimal, JsonValue, LinkId, ObjectTypeName, OwnedChildCollection, PropertyId, RuntimeValue,
};
use serde::Deserialize;

use crate::cell_host::{
    CellCommit, CellHost, CommitError, CommitReceipt, FactKey, FactMutation, FactVersion,
    FactWrite, JsonObject, LinkKey, LinkMutation, LinkReadTarget, LinkWrite, OwnedRowsCommitProof,
    QuantityFenceMode,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::limits::EnvelopeLimits;
use crate::refusal::RefusalCategory;

use super::super::receipt::ActionReferenceReads;
use super::super::types::{ActionCall, ActionRefusal};
use super::super::v2_commit::V2Admitted;
use super::super::v2_labels::occurrences;
use super::bind::{Clearance, Gate, link_cleared};
use super::rules::{Snapshot, V2Policy, View, footprint, liveness_path};
use super::values::{decode, runtime};
use super::{Bound, Refused, authorized, invalid, transitions, typed, unwired};

#[path = "v2_owned_guard.rs"]
mod guard;

#[doc = " The platform bound on the rows of one collection, and of one call."]
const MAX_ROWS: usize = 100;
const MAX_KEY_BYTES: u64 = 65_536;
#[doc = " The hex digits of a fresh row's key."]
const ROW_KEY_HEX: usize = 32;
const ROW_KEY_DOMAIN: &[u8] = b"norn.v2-owned-row-key.v1\0";

type Sinks = BTreeMap<(ObjectTypeName, PropertyId), LabelSet>;
type Outcome<X> = Result<CommitReceipt, CommitError<X>>;
type Quantity<'q> = Option<(&'q QuantityRequest, &'q str, QuantityFenceMode)>;
type Deferred<X> = Option<Refused<X>>;
type Loaded<X> = (Owned, Deferred<X>);

#[derive(Deserialize)]
struct Ext {
    action: Decls,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decls {
    #[serde(default)]
    owned_rows: Vec<Decl>,
    #[serde(default)]
    input_schema: BTreeMap<String, CoreType>,
}

#[doc = " One owned row collection a call replaces."]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decl {
    binding: String,
    collection: String,
    child_type: ObjectTypeName,
    input: String,
}

#[doc = " The owned rows one call replaces, loaded and authorized before any write."]
pub(super) struct Owned {
    #[doc = " Every child row the call writes, as its write laws observe it."]
    pub(super) rows: Vec<Bound>,
    #[doc = " Each written row's post-state and the link that adds it, if unlinked."]
    posts: Vec<(JsonObject, Option<LinkWrite>)>,
    #[doc = " Each removed row, the link removing it, and whether it is deleted."]
    removed: Vec<(Bound, LinkWrite, bool)>,
    #[doc = " Each existing child row's alias and ordering property read for sorting."]
    ordered: Vec<(String, PropertyId)>,
    #[doc = " What the replacement reads: collection links, existing rows' lifecycle"]
    #[doc = " and ordering markings, and the child laws' reads."]
    implicit: Vec<LabelExpr>,
    #[doc = " Every write and link change [`Self::stage`] prepared."]
    staged: (Vec<FactWrite>, Vec<LinkWrite>),
}

impl Owned {
    #[doc = " Load every row each `ownedRows` clause of `raw` replaces, recording"]
    #[doc = " what it reads in `snapshot`, and the refusal a missing, unauthorized"]
    #[doc = " or reused row defers until the labels clear."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An undeclared binding or collection, a malformed or over-long row"]
    #[doc = " list, a restricted child type, an uncleared caller, or a host failure."]
    pub(super) fn load<H: CellHost + ?Sized>(
        raw: &JsonValue,
        (catalog, call): (&TypeCatalog<'_>, &ActionCall<'_>),
        (view, gate, clearance): (&View<'_, H>, &Gate<'_>, Clearance<'_>),
        (bound, inputs): (&[Bound], &BTreeMap<String, Value>),
        snapshot: &mut Snapshot,
    ) -> Result<Loaded<H::Error>, Refused<H::Error>> {
        let ext: Ext = decode(raw.clone()).map_err(|e| unwired(&e))?;
        let mut owned = Self {
            rows: Vec::new(),
            posts: Vec::new(),
            removed: Vec::new(),
            ordered: Vec::new(),
            implicit: Vec::new(),
            staged: (Vec::new(), Vec::new()),
        };
        let mut total_inputs = 0_usize;
        for decl in &ext.action.owned_rows {
            if let Some(Value::List(items)) = inputs.get(&decl.input) {
                total_inputs = total_inputs.saturating_add(items.len());
                if total_inputs > MAX_ROWS {
                    return Err(invalid(&decl.input));
                }
            }
        }
        let (mut sources, mut deferred) = (BTreeSet::new(), None);
        for decl in &ext.action.owned_rows {
            let row = row_type(&ext.action.input_schema, decl)?;
            let parent = parent(bound, decl)?;
            if !sources.insert((parent.key.clone(), decl.collection.clone())) {
                return Err(unwired(&format!("{} is replaced twice", decl.collection)));
            }
            let written = owned.collection(
                (decl, row, parent),
                (catalog, call),
                (view, gate, clearance),
                inputs,
                (&mut *snapshot, &mut deferred),
            )?;
            if written.saturating_add(owned.removed.len()) > MAX_ROWS {
                deferred.get_or_insert_with(|| invalid(&decl.input));
                break;
            }
        }
        owned.govern(view, clearance.1, snapshot)?;
        Ok((owned, deferred))
    }

    #[doc = " Replace one collection; returns how many rows the call now writes."]
    fn collection<H: CellHost + ?Sized>(
        &mut self,
        (decl, row, parent): (&Decl, &CoreType, &Bound),
        (catalog, call): (&TypeCatalog<'_>, &ActionCall<'_>),
        (view, gate, clearance): (&View<'_, H>, &Gate<'_>, Clearance<'_>),
        inputs: &BTreeMap<String, Value>,
        (snapshot, deferred): (&mut Snapshot, &mut Deferred<H::Error>),
    ) -> Result<usize, Refused<H::Error>> {
        let declared = declared(catalog, &parent.key.object_type, decl)?;
        let (row_id, order) = (
            declared.row_id_property.as_str(),
            declared.ordering_key.as_str(),
        );
        if let CoreType::Record { members } = row
            && (members.contains_key(row_id) || members.contains_key(order))
        {
            return Err(unwired(&format!(
                "input {} may not supply {row_id} or {order}",
                decl.input
            )));
        }
        let Some(Value::List(items)) = inputs.get(&decl.input) else {
            return Err(invalid(&decl.input));
        };
        let max = usize::try_from(declared.max_rows.0).unwrap_or(MAX_ROWS);
        if items.len() > max.min(MAX_ROWS) {
            return Err(invalid(&decl.input));
        }
        if catalog.restricts_consumption(&decl.child_type) {
            return Err(unwired(&format!(
                "{} restricts consumption, which owned rows do not track",
                decl.child_type.as_str()
            )));
        }
        let mut decoded = Vec::with_capacity(items.len());
        for item in items {
            let RuntimeValue::Object(values) = runtime(item, row)? else {
                return Err(invalid(&decl.input));
            };
            decoded.push(values);
        }
        unguarded(view.policy, catalog, &decl.child_type)?;
        let live = self.linked(
            (decl, parent),
            (view, gate, clearance),
            &declared.ordering_key,
            (&mut *snapshot, &mut *deferred),
        )?;
        let mut live = live.into_iter();
        for (at, values) in decoded.into_iter().enumerate() {
            let position = at.saturating_add(1);
            let (child, link) = if let Some((child, _)) = live.next() {
                (child, None)
            } else {
                let parent = (&parent.key, decl, call);
                let sink = (&mut *snapshot, &mut *deferred);
                fresh(view.host, gate, parent, position, sink)?
            };
            let after = post(&child, values, view.policy, (declared, position))
                .ok_or_else(|| invalid(&decl.input))?;
            self.rows.push(child);
            self.posts.push((after, link));
        }
        for (child, target) in live {
            let link = LinkWrite {
                key: target.key,
                expected: target.version,
                mutation: LinkMutation::Remove,
            };
            self.removed
                .push((child, link, declared.cascade_on_parent_delete));
        }
        Ok(self.rows.len())
    }

    #[doc = " The live rows of `(parent, collection)` in `(order, key)` order, read"]
    #[doc = " once the caller is cleared for the link, each loaded and authorized."]
    fn linked<H: CellHost + ?Sized>(
        &mut self,
        (decl, parent): (&Decl, &Bound),
        (view, gate, clearance): (&View<'_, H>, &Gate<'_>, Clearance<'_>),
        order: &PropertyId,
        (snapshot, deferred): (&mut Snapshot, &mut Deferred<H::Error>),
    ) -> Result<Vec<(Bound, LinkReadTarget)>, Refused<H::Error>> {
        link_cleared(view.host, parent, &decl.child_type, clearance)?;
        let current = view
            .host
            .read_link_targets(&parent.key, &decl.collection, MAX_ROWS, MAX_KEY_BYTES)
            .map_err(super::super::host_failure)?
            .ok_or_else(|| unwired(&format!("the host cannot read rows {}", decl.collection)))?;
        if current
            .iter()
            .any(|target| target.key.target.object_type != decl.child_type)
        {
            return Err(unwired(&format!("{} links another type", decl.collection)));
        }
        view.log.borrow_mut().insert(
            (parent.key.clone(), decl.collection.clone()),
            current.clone(),
        );
        let path = ReadPath {
            alias: parent.name.clone(),
            hops: vec![LinkId(decl.collection.clone())],
            property: PropertyId(String::new()),
        };
        let keys = current.iter().map(|target| target.key.clone()).collect();
        snapshot.1.insert(path.clone(), keys);
        self.implicit.push(LabelExpr::LinkMarkings { path });
        let mut live: Vec<(Option<Decimal>, Bound, LinkReadTarget)> = Vec::new();
        for target in current {
            let sink = (&mut *snapshot, &mut *deferred);
            let child = load(view.host, gate, target.key.target.clone(), sink)?;
            if child.state.exists() {
                self.ordered.push((child.name.clone(), order.clone()));
            } else {
                deferred.get_or_insert_with(|| detached(&child.key, decl));
            }
            let at = child
                .state
                .values
                .as_ref()
                .and_then(|values| values.get(order.as_str()))
                .and_then(|value| {
                    if let RuntimeValue::Number(at) = value {
                        Some(*at)
                    } else {
                        None
                    }
                });
            live.push((at, child, target));
        }
        live.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.key.cmp(&b.1.key)));
        Ok(live
            .into_iter()
            .map(|(_, child, target)| (child, target))
            .collect())
    }

    #[doc = " Snapshot the reads of the written rows' write laws and each existing"]
    #[doc = " row's lifecycle states, and label each as an implicit read."]
    fn govern<H: CellHost + ?Sized>(
        &mut self,
        view: &View<'_, H>,
        labels: &LabelCatalog,
        snapshot: &mut Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        let every: Vec<&Bound> = self
            .rows
            .iter()
            .chain(self.removed.iter().map(|(row, ..)| row))
            .collect();
        let child = View {
            host: view.host,
            policy: view.policy,
            aliases: every
                .iter()
                .filter(|row| row.state.exists())
                .map(|row| (row.name.as_str(), &row.key))
                .collect(),
            types: every
                .iter()
                .map(|row| (row.name.as_str(), &row.key.object_type))
                .collect(),
            pending: BTreeMap::new(),
            links: &[],
            log: view.log,
            today: view.today,
        };
        let mut paths = Vec::new();
        for (row, _, rule) in child.written_laws(self.rows.iter())? {
            let alias = row.name.clone();
            paths.extend(rule.reads.into_keys().map(|path| ReadPath {
                alias: alias.clone(),
                ..path
            }));
        }
        for row in every.iter().filter(|row| row.state.exists()) {
            let lifecycles = view.policy.lifecycles.get(&row.key.object_type);
            paths.extend(lifecycles.into_iter().flatten().map(|lifecycle| ReadPath {
                alias: row.name.clone(),
                hops: Vec::new(),
                property: PropertyId(lifecycle.property.clone()),
            }));
        }
        paths.extend(self.ordered.iter().map(|(alias, property)| ReadPath {
            alias: alias.clone(),
            hops: Vec::new(),
            property: property.clone(),
        }));
        child.snapshot(paths.iter(), snapshot)?;
        let all = || labels.label(view.policy.markings.iter().map(|marking| &marking.id));
        let mut implicit = Vec::new();
        for path in &paths {
            let label = child
                .path_label(labels, path)
                .or_else(|| all().ok())
                .unwrap_or_default();
            let parts = vec![LabelExpr::Static { label }];
            implicit.push(occurrences(path, parts, &snapshot.0, &snapshot.1));
        }
        self.implicit.extend(implicit);
        Ok(())
    }

    #[doc = " Join every row written or removed into `summary`: a public write of"]
    #[doc = " each property under its declared sink, and each existing row's"]
    #[doc = " occurrence markings and everything the replacement reads as implicit"]
    #[doc = " reads."]
    pub(super) fn summarize(
        &self,
        policy: &V2Policy,
        summary: &mut IfcSummary,
        sinks: &mut Sinks,
        labels: &LabelCatalog,
    ) {
        let written = self
            .rows
            .iter()
            .zip(&self.posts)
            .map(|(row, (after, _))| (row, Some(after)));
        let removed = self
            .removed
            .iter()
            .map(|(row, ..)| (row, row.state.values.as_ref()));
        let guard = ValueId::from_raw(0);
        for (row, values) in written.chain(removed) {
            let object_type = &row.key.object_type;
            let lifecycles = policy.lifecycles.get(object_type).into_iter().flatten();
            let properties = values
                .into_iter()
                .flat_map(JsonObject::keys)
                .chain(lifecycles.map(|lifecycle| &lifecycle.property))
                .collect::<BTreeSet<_>>();
            for property in properties {
                let label = policy.label(labels, object_type, property);
                let property = PropertyId(property.clone());
                sinks.insert((object_type.clone(), property.clone()), label);
                summary.writes.push(WriteSite {
                    object_type: object_type.clone(),
                    property,
                    value: guard,
                    label: LabelExpr::Static {
                        label: LabelSet::default(),
                    },
                });
            }
            if row.state.exists() {
                let parts = vec![
                    LabelExpr::Static {
                        label: policy.object_label(labels, object_type),
                    },
                    LabelExpr::RowMarkings {
                        path: liveness_path(&row.name),
                    },
                ];
                summary.implicit_reads.push(ImplicitRead {
                    guard,
                    label: LabelExpr::Join { parts },
                });
            }
        }
        summary
            .implicit_reads
            .extend(self.implicit.iter().map(|label| ImplicitRead {
                guard,
                label: label.clone(),
            }));
    }

    #[doc = " Stage every row write, deletion and link change, each row's lifecycle"]
    #[doc = " events, and each post-state into `pending`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An undeclared lifecycle move; a post-state the caller may not hold."]
    pub(super) fn stage<X>(
        &mut self,
        (policy, call, gate): (&V2Policy, &ActionCall<'_>, &Gate<'_>),
        pending: &mut BTreeMap<FactKey, JsonObject>,
        (writes, events, links): (
            &mut Vec<FactWrite>,
            &mut Vec<FactEvent>,
            &mut Vec<LinkWrite>,
        ),
    ) -> Result<(), Refused<X>> {
        let (mut staged, mut linked) = (Vec::new(), Vec::new());
        for (row, (after, link)) in self.rows.iter().zip(&self.posts) {
            let mut after = after.clone();
            let moved = transitions(policy, call, row, &mut after)?;
            gate.check(&row.name, &row.key, Some(&authorized(row, &after, &moved)))?;
            events.extend(moved);
            staged.push(FactWrite {
                key: row.key.clone(),
                expected: row.state.version,
                mutation: FactMutation::Put {
                    values: after.clone(),
                },
            });
            pending.insert(row.key.clone(), after);
            linked.extend(link.clone());
        }
        for (row, link, cascade) in &self.removed {
            linked.push(link.clone());
            if *cascade && row.state.exists() {
                staged.push(FactWrite {
                    key: row.key.clone(),
                    expected: row.state.version,
                    mutation: FactMutation::Delete,
                });
            }
        }
        writes.extend(staged.iter().cloned());
        links.extend(linked.iter().cloned());
        self.staged = (staged, linked);
        Ok(())
    }

    #[doc = " Commit through `host`: under a one-use owned-row proof when the call"]
    #[doc = " writes or removes a row, else as any v2 commit."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Another write or link of the commit the proof would admit unchecked."]
    pub(super) fn commit<H: CellHost + ?Sized>(
        &self,
        host: &mut H,
        catalog: &TypeCatalog<'_>,
        commit: CellCommit<H::Event, H::Command, H::Input>,
        admitted: &V2Admitted,
        (lineage, quantity): (Option<ActionReferenceReads>, Quantity<'_>),
    ) -> Result<Outcome<H::Error>, Refused<H::Error>> {
        if self.rows.is_empty() && self.removed.is_empty() {
            return Ok(host.commit_v2(commit, admitted, None, lineage, quantity));
        }
        guard::foreign(&*host, catalog, &commit, (&self.staged.0, &self.staged.1))?;
        let quantity = quantity.map(|(r, k, mode)| (r.clone(), k.to_owned(), mode));
        let proof = OwnedRowsCommitProof::new(&commit, EnvelopeLimits::V1.max_events, quantity);
        Ok(host.commit_v2_owned_rows(commit, admitted, lineage, proof))
    }
}

#[doc = " The collection `decl` replaces on a `parent_type` row."]
fn declared<'c, X>(
    catalog: &TypeCatalog<'c>,
    parent_type: &ObjectTypeName,
    decl: &Decl,
) -> Result<&'c OwnedChildCollection, Refused<X>> {
    catalog
        .owned_collections(parent_type)
        .into_iter()
        .find(|c| c.id.as_str() == decl.collection && c.child_type == decl.child_type)
        .ok_or_else(|| {
            unwired(&format!(
                "{} owns no rows {} of {}",
                parent_type.as_str(),
                decl.collection,
                decl.child_type.as_str()
            ))
        })
}

#[doc = " Refuse a child type with protected properties, and any law that reads"]
#[doc = " a child row, or a row of a supertype, through a link: neither is checked"]
#[doc = " on an owned row."]
fn unguarded<X>(
    policy: &V2Policy,
    catalog: &TypeCatalog<'_>,
    child: &ObjectTypeName,
) -> Result<(), Refused<X>> {
    protected(catalog, child)?;
    let lineage = catalog.lineage(child);
    let reads = |owner: &ObjectTypeName, path: &ReadPath| {
        let start = (Some(owner), lineage.contains(owner));
        let (_, reached) = path.hops.iter().fold(start, |(at, reached), hop| {
            let next = at.and_then(|from| policy.links.get(&(from.clone(), hop.0.clone())));
            (next, reached || next.is_none_or(|ty| lineage.contains(ty)))
        });
        reached
    };
    for (owner, payloads) in &policy.laws {
        for payload in payloads {
            let program = &payload.program;
            let (mut paths, mut ignored) = (BTreeMap::new(), BTreeSet::new());
            footprint(&program.body, program, &mut paths, &mut ignored);
            for path in paths.keys().filter(|path| !path.hops.is_empty()) {
                if reads(owner, path) {
                    return Err(unwired(&format!(
                        "law {} reads a {} row through a link",
                        payload.rule_id,
                        child.as_str()
                    )));
                }
            }
        }
    }
    Ok(())
}

#[doc = " The row `decl` binds as the parent of its collection."]
fn parent<'b, X>(bound: &'b [Bound], decl: &Decl) -> Result<&'b Bound, Refused<X>> {
    bound
        .iter()
        .find(|row| row.name == decl.binding)
        .ok_or_else(|| unwired(&format!("undeclared binding {}", decl.binding)))
}

#[doc = " The record type of one row of `decl`'s input list."]
fn row_type<'s, X>(
    schema: &'s BTreeMap<String, CoreType>,
    decl: &Decl,
) -> Result<&'s CoreType, Refused<X>> {
    match schema.get(&decl.input) {
        Some(CoreType::List { elem, .. }) if matches!(**elem, CoreType::Record { .. }) => {
            Ok(&**elem)
        }
        Some(_) | None => Err(unwired(&format!(
            "input {} is not a list of {} rows",
            decl.input,
            decl.child_type.as_str()
        ))),
    }
}

#[doc = " A fresh row `position` of `parent`'s collection for this call, and the"]
#[doc = " link that adds it: its key digests the parent's type and key, the"]
#[doc = " collection, the call and `position`, and must never have been written."]
fn fresh<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    (parent, decl, call): (&FactKey, &Decl, &ActionCall<'_>),
    position: usize,
    (snapshot, deferred): (&mut Snapshot, &mut Deferred<H::Error>),
) -> Result<(Bound, Option<LinkWrite>), Refused<H::Error>> {
    let scope = (
        parent.object_type.as_str(),
        parent.key.as_str(),
        decl.collection.as_str(),
        format!("{}/{}", call.action.action_id, call.idempotency_key),
        position.to_string(),
    );
    let digest = norn_ir::canonical::domain_hash_hex(ROW_KEY_DOMAIN, &scope)
        .map_err(|error| unwired(&error.to_string()))?;
    let id = digest
        .get(..ROW_KEY_HEX)
        .unwrap_or(digest.as_str())
        .to_owned();
    let child = load(
        host,
        gate,
        FactKey::new(decl.child_type.as_str(), id),
        (snapshot, &mut *deferred),
    )?;
    if child.state.version != FactVersion::ABSENT || child.state.exists() {
        deferred.get_or_insert_with(|| detached(&child.key, decl));
    }
    let key = LinkKey::new(parent.clone(), &decl.collection, child.key.clone());
    let expected = host
        .load_link(&key)
        .map_err(super::super::host_failure)?
        .version;
    let link = LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    };
    Ok((child, Some(link)))
}

#[doc = " The post-state of `child` holding `values` alone at `position`: the"]
#[doc = " item, the child's lifecycle states unless the item sets them, its key and"]
#[doc = " its position."]
fn post(
    child: &Bound,
    mut values: JsonObject,
    policy: &V2Policy,
    (rows, position): (&OwnedChildCollection, usize),
) -> Option<JsonObject> {
    let lifecycles = policy.lifecycles.get(&child.key.object_type);
    for lifecycle in lifecycles.into_iter().flatten() {
        let before = child.state.values.as_ref();
        if let Some(state) = before.and_then(|before| before.get(&lifecycle.property))
            && !values.contains_key(&lifecycle.property)
        {
            values.insert(lifecycle.property.clone(), state.clone());
        }
    }
    let id = RuntimeValue::String(child.key.key.clone());
    values.insert(rows.row_id_property.0.clone(), id);
    let order = RuntimeValue::from_json_text(position.to_string()).ok()?;
    values.insert(rows.ordering_key.0.clone(), order);
    Some(values)
}

#[doc = " Load the child row at `key`, deferring the refusal of an unauthorized"]
#[doc = " existing one, and recording its liveness in `snapshot`."]
fn load<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    key: FactKey,
    (snapshot, deferred): (&mut Snapshot, &mut Deferred<H::Error>),
) -> Result<Bound, Refused<H::Error>> {
    crate::check_fact_key_identity(&key)
        .map_err(|error| ActionRefusal::Decision(DecisionRefusal::from_commit(error)))?;
    let state = host.load(&key).map_err(super::super::host_failure)?;
    let child = Bound {
        name: format!("$rows/{}/{}", key.object_type.as_str(), key.key),
        mode: if state.exists() {
            BindingMode::Consume
        } else {
            BindingMode::Produce
        },
        key,
        state,
    };
    if child.state.exists() {
        if let Err(refusal) = gate.check(&child.name, &child.key, child.state.values.as_ref()) {
            deferred.get_or_insert(refusal);
        }
        snapshot.0.insert(
            liveness_path(&child.name),
            (child.key.clone(), child.state.version),
        );
    }
    Ok(child)
}

fn detached<X>(key: &FactKey, decl: &Decl) -> Refused<X> {
    typed(
        "owned_rows.detached_row",
        RefusalCategory::Conflict,
        &format!("{} is not a live row of {}", key.key, decl.collection),
    )
}

#[doc = " Refuse `object_type` when it has protected properties or no effective view."]
fn protected<X>(catalog: &TypeCatalog<'_>, object_type: &ObjectTypeName) -> Result<(), Refused<X>> {
    let guarded = catalog
        .effective_type(object_type)
        .is_none_or(|view| view.properties.iter().any(EffectiveProperty::protected));
    if guarded {
        return Err(unwired(&format!(
            "an owned-row commit cannot write {}, which has protected properties",
            object_type.as_str()
        )));
    }
    Ok(())
}
