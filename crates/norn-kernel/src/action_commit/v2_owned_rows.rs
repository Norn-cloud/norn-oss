//! `action.ownedRows`: replace the rows of `binding.collection` with the list
//! in input field `input`, inside the action's one commit.
//!
//! - Row `n` (1-based) of a parent is the child `<parent key>:<collection>:<n>`;
//!   its row-id property holds that key and its order property `n`. A retried
//!   or reordered list rewrites the same rows in place, and a shorter list
//!   removes the rows past its end: deleted when the collection cascades,
//!   unlinked otherwise.
//! - The complete link set of `(parent, collection)` is read once and fenced.
//!   Every existing child is loaded and authorized on its pre-state, and its
//!   occurrence markings join `commit_pc`, before anything is written. Each
//!   row write compares and swaps the row version it read, each link write the
//!   link version.
//! - Every child post-state joins the summary as a public write under its
//!   declared sink label, takes its lifecycle's initial state or a declared
//!   transition, is authorized on its post-state and is checked by its type's
//!   write laws in the same commit.
//! - Refused: a list longer than the collection's `max`; a row key that exists
//!   but is not linked to this parent; a collection the catalog does not
//!   declare; a law of any type that reads a child row through a link; and a
//!   commit writing a type with protected properties, since the owned-row
//!   proof that admits the child writes also waives the protected-write check.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::Value;
use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, ImplicitRead, LabelExpr, LabelSet, WriteSite};
use norn_ir::v2::ty::CoreType;
use norn_ir::{JsonValue, ObjectTypeName, OwnedChildCollection, PropertyId, RuntimeValue};
use serde::Deserialize;

use crate::cell_host::{
    CellCommit, CellHost, CommitError, CommitReceipt, FactKey, FactMutation, FactWrite, JsonObject,
    LinkKey, LinkMutation, LinkReadTarget, LinkWrite, OwnedRowsCommitProof, QuantityFenceMode,
};
use crate::decision_commit::{FactEvent, TypeCatalog};
use crate::limits::EnvelopeLimits;
use crate::refusal::RefusalCategory;

use super::super::receipt::ActionReferenceReads;
use super::super::types::{ACTION_CALL_TYPE, ActionCall};
use super::super::v2_commit::V2Admitted;
use super::bind::Gate;
use super::rules::{Snapshot, V2Policy, View, footprint, liveness_path};
use super::values::{decode, runtime};
use super::{Bound, Refused, authorized, invalid, transitions, typed, unwired};

/// The platform bound on the rows of one collection.
const MAX_ROWS: usize = 100;
const MAX_KEY_BYTES: u64 = 65_536;

type Sinks = BTreeMap<(ObjectTypeName, PropertyId), LabelSet>;
type Outcome<X> = Result<CommitReceipt, CommitError<X>>;
type Quantity<'q> = Option<(&'q QuantityRequest, &'q str, QuantityFenceMode)>;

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

/// One owned row collection a call replaces.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decl {
    binding: String,
    collection: String,
    child_type: ObjectTypeName,
    input: String,
}

/// The owned rows one call replaces, loaded and authorized before any write.
pub(super) struct Owned {
    /// Every child row the call writes, as its write laws observe it.
    pub(super) rows: Vec<Bound>,
    /// Each written row's post-state and the link that adds it, if unlinked.
    posts: Vec<(JsonObject, Option<LinkWrite>)>,
    /// Each removed row, the link removing it, and whether it is deleted.
    removed: Vec<(Bound, LinkWrite, bool)>,
    /// Every `(parent, collection)` whose complete link set is replaced.
    sources: BTreeSet<(FactKey, String)>,
}

impl Owned {
    /// Load and authorize every row each `ownedRows` clause of `raw` replaces,
    /// recording each existing row's liveness in `snapshot`.
    ///
    /// # Errors
    /// An undeclared binding or collection, a malformed or over-long row
    /// list, a detached row key, an unauthorized row, or a host failure.
    pub(super) fn load<H: CellHost + ?Sized>(
        raw: &JsonValue,
        catalog: &TypeCatalog<'_>,
        (view, gate): (&View<'_, H>, &Gate<'_>),
        (bound, inputs): (&[Bound], &BTreeMap<String, Value>),
        snapshot: &mut Snapshot,
    ) -> Result<Self, Refused<H::Error>> {
        let ext: Ext = decode(raw.clone()).map_err(|e| unwired(&e))?;
        let mut owned = Self {
            rows: Vec::new(),
            posts: Vec::new(),
            removed: Vec::new(),
            sources: BTreeSet::new(),
        };
        for decl in &ext.action.owned_rows {
            let row = row_type(&ext.action.input_schema, decl)?;
            owned.collection(decl, row, catalog, (view, gate), (bound, inputs), snapshot)?;
        }
        Ok(owned)
    }

    fn collection<H: CellHost + ?Sized>(
        &mut self,
        decl: &Decl,
        row: &CoreType,
        catalog: &TypeCatalog<'_>,
        (view, gate): (&View<'_, H>, &Gate<'_>),
        (bound, inputs): (&[Bound], &BTreeMap<String, Value>),
        snapshot: &mut Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        let parent = bound
            .iter()
            .find(|row| row.name == decl.binding)
            .ok_or_else(|| unwired(&format!("undeclared binding {}", decl.binding)))?;
        let declared = catalog
            .owned_collections(&parent.key.object_type)
            .into_iter()
            .find(|c| c.id.as_str() == decl.collection && c.child_type == decl.child_type)
            .ok_or_else(|| {
                unwired(&format!(
                    "{} owns no rows {} of {}",
                    parent.key.object_type.as_str(),
                    decl.collection,
                    decl.child_type.as_str()
                ))
            })?;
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
        unguarded(view.policy, catalog, &decl.child_type)?;
        let host = view.host;
        let current = host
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
        if !self
            .sources
            .insert((parent.key.clone(), decl.collection.clone()))
        {
            return Err(unwired(&format!("{} is replaced twice", decl.collection)));
        }
        let mut stale: BTreeMap<FactKey, LinkReadTarget> = current
            .into_iter()
            .map(|target| (target.key.target.clone(), target))
            .collect();
        for (at, item) in items.iter().enumerate() {
            let RuntimeValue::Object(values) = runtime(item, row)? else {
                return Err(invalid(&decl.input));
            };
            let (child, after, link) = upsert(
                (host, gate),
                (&parent.key, decl, declared),
                &mut stale,
                (at.saturating_add(1), values),
                snapshot,
            )?;
            self.rows.push(child);
            self.posts.push((after, link));
        }
        for (key, target) in stale {
            let child = load(host, gate, key, snapshot)?;
            let link = LinkWrite {
                key: target.key,
                expected: target.version,
                mutation: LinkMutation::Remove,
            };
            self.removed
                .push((child, link, declared.cascade_on_parent_delete));
        }
        Ok(())
    }

    /// Join every row written or removed into `summary`: a public write of
    /// each property under its declared sink, and each existing row's
    /// occurrence markings as an implicit read.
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
                    value: ValueId::from_raw(0),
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
                    guard: ValueId::from_raw(0),
                    label: LabelExpr::Join { parts },
                });
            }
        }
    }

    /// Stage every row write, deletion and link change, each row's lifecycle
    /// events, and each post-state into `pending`.
    ///
    /// # Errors
    /// A link write of the action on a replaced collection; an undeclared
    /// lifecycle move; a post-state the caller may not hold.
    pub(super) fn stage<X>(
        &self,
        (policy, call, gate): (&V2Policy, &ActionCall<'_>, &Gate<'_>),
        pending: &mut BTreeMap<FactKey, JsonObject>,
        (writes, events, links): (
            &mut Vec<FactWrite>,
            &mut Vec<FactEvent>,
            &mut Vec<LinkWrite>,
        ),
    ) -> Result<(), Refused<X>> {
        let targeted: BTreeSet<(FactKey, String)> = links
            .iter()
            .map(|link| (link.key.source.clone(), link.key.link.clone()))
            .collect();
        if !targeted.is_disjoint(&self.sources) {
            return Err(unwired(
                "an action link write targets an owned row collection",
            ));
        }
        for (row, (after, link)) in self.rows.iter().zip(&self.posts) {
            let mut after = after.clone();
            let moved = transitions(policy, call, row, &mut after)?;
            gate.check(&row.name, &row.key, Some(&authorized(row, &after, &moved)))?;
            events.extend(moved);
            writes.push(FactWrite {
                key: row.key.clone(),
                expected: row.state.version,
                mutation: FactMutation::Put {
                    values: after.clone(),
                },
            });
            pending.insert(row.key.clone(), after);
            links.extend(link.clone());
        }
        for (row, link, cascade) in &self.removed {
            links.push(link.clone());
            if *cascade && row.state.exists() {
                writes.push(FactWrite {
                    key: row.key.clone(),
                    expected: row.state.version,
                    mutation: FactMutation::Delete,
                });
            }
        }
        Ok(())
    }

    /// Commit through `host`: under a one-use owned-row proof when the call
    /// writes or removes a row, else as any v2 commit.
    ///
    /// # Errors
    /// A written type with protected properties.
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
        for write in &commit.writes {
            if write.key.object_type.as_str() != ACTION_CALL_TYPE {
                protected(catalog, &write.key.object_type)?;
            }
        }
        let quantity = quantity.map(|(r, k, mode)| (r.clone(), k.to_owned(), mode));
        let proof = OwnedRowsCommitProof::new(&commit, EnvelopeLimits::V1.max_events, quantity);
        Ok(host.commit_v2_owned_rows(commit, admitted, lineage, proof))
    }
}

/// Refuse a child type with protected properties, and any law that reads
/// a child row through a link: neither is checked on an owned row.
fn unguarded<X>(
    policy: &V2Policy,
    catalog: &TypeCatalog<'_>,
    child: &ObjectTypeName,
) -> Result<(), Refused<X>> {
    protected(catalog, child)?;
    for (owner, payloads) in &policy.laws {
        for payload in payloads {
            let program = payload.program.as_ref().ok_or_else(|| {
                unwired(&format!("{} carries no compiled program", payload.rule_id))
            })?;
            let (mut paths, mut ignored) = (BTreeMap::new(), BTreeSet::new());
            footprint(&program.body, program, &mut paths, &mut ignored);
            for path in paths.keys().filter(|path| !path.hops.is_empty()) {
                let mut at = Some(owner);
                let mut reached = owner == child;
                for hop in &path.hops {
                    let Some(from) = at else { break };
                    at = policy.links.get(&(from.clone(), hop.0.clone()));
                    reached |= at.is_none_or(|ty| ty == child);
                }
                if reached {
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

/// The record type of one row of `decl`'s input list.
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

/// Row `position` of `parent`'s collection holding `values`, taken out of
/// the `stale` links: the row, its post-state, and the link that adds it
/// when it is not linked yet.
fn upsert<H: CellHost + ?Sized>(
    (host, gate): (&H, &Gate<'_>),
    (parent, decl, rows): (&FactKey, &Decl, &OwnedChildCollection),
    stale: &mut BTreeMap<FactKey, LinkReadTarget>,
    (position, values): (usize, JsonObject),
    snapshot: &mut Snapshot,
) -> Result<(Bound, JsonObject, Option<LinkWrite>), Refused<H::Error>> {
    let id = format!("{}:{}:{position}", parent.key, decl.collection);
    let key = FactKey::new(decl.child_type.as_str(), id.clone());
    let child = load(host, gate, key, snapshot)?;
    let linked = stale.remove(&child.key).is_some();
    let link = match (linked, child.state.exists()) {
        (true, true) => None,
        (false, false) => {
            let key = LinkKey::new(parent.clone(), &decl.collection, child.key.clone());
            let expected = host
                .load_link(&key)
                .map_err(super::super::host_failure)?
                .version;
            Some(LinkWrite {
                key,
                expected,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            })
        }
        (true, false) | (false, true) => {
            return Err(typed(
                "owned_rows.detached_row",
                RefusalCategory::Conflict,
                &format!("{id} is not a live row of {}", decl.collection),
            ));
        }
    };
    let mut after = child.state.values.clone().unwrap_or_default();
    after.extend(values);
    after.insert(rows.row_id_property.0.clone(), RuntimeValue::String(id));
    let order =
        RuntimeValue::from_json_text(position.to_string()).map_err(|_e| invalid(&decl.input))?;
    after.insert(rows.ordering_key.0.clone(), order);
    Ok((child, after, link))
}

/// Load the child row at `key`, authorizing an existing one on its pre-state
/// and recording its liveness in `snapshot`.
fn load<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    key: FactKey,
    snapshot: &mut Snapshot,
) -> Result<Bound, Refused<H::Error>> {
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
        gate.check(&child.name, &child.key, child.state.values.as_ref())?;
        snapshot.0.insert(
            liveness_path(&child.name),
            (child.key.clone(), child.state.version),
        );
    }
    Ok(child)
}

/// Refuse `object_type` when it has protected properties or no effective view.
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
