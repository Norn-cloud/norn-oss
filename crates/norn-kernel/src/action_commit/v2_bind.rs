//! Binding a v2 call's declared objects. Each row is authorized for the
//! caller the moment it is loaded, before its existence, its link targets
//! or its claim state can shape any answer. A row loaded through a link
//! first clears the caller for the link's source occurrence and both
//! endpoint types, so no uncleared caller learns how many targets it has;
//! a given id a declared link contradicts is deferred until the caller's
//! labels clear, and one no link backs is never loaded.

use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::v2_ext::law_flow;
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::label::{LabelExpr, LabelSet};
use norn_ir::{ActionRoot, JsonValue, ObjectTypeName, RuntimeValue, SliceKey, SliceReadPolicy};
use serde::Deserialize;

use crate::cell_host::{CellHost, FactKey, JsonObject, LinkKey, LinkMutation, LinkWrite};

use super::super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionReadAuthzRequest, ActionRefusal,
};
use super::super::v2_claims::{ClaimRead, ClaimSnapshotState, bind_claims};
use super::super::v2_commit::V2Stop;
use super::super::v2_labels::{ClearanceStage, HostSnapshot, LabelRefusal, instantiate};
use super::rules::{ActionDecl, LinkLog, V2Policy, liveness_path};
use super::values::decode;
use super::{Bound, Refused, invalid, stopped, unwired};

type Bindings<X> = (Vec<Bound>, Option<Refused<X>>);

/// What a link-derived binding clears the caller against: the policy, its
/// marking catalog and the caller's clearance.
pub(super) type Clearance<'a> = (&'a V2Policy, &'a LabelCatalog, &'a LabelSet);

const MAX_LINK_KEY_BYTES: u64 = 4_096;
/// Claim markers share the call-record type under a key no
/// `<action_id>/<idempotency_key>` can take: action ids never start with `$`,
/// and the length prefix keeps a `/` in the type from shifting the id.
const CLAIM_PREFIX: &str = "$claim/";

/// The caller's authority over each bound row. The action's permit governs
/// its primary binding, the first consumed, else pinned, else produced one;
/// every other row needs an explicit read grant on its type.
pub(super) struct Gate<'a> {
    call: &'a ActionCall<'a>,
    authorizer: &'a dyn ActionAuthorizer,
    primary: Option<&'a str>,
    reader: ActionRoot,
}

impl<'a> Gate<'a> {
    pub(super) fn new(
        call: &'a ActionCall<'a>,
        authorizer: &'a dyn ActionAuthorizer,
        decl: &'a ActionDecl,
    ) -> Self {
        let primary = [BindingMode::Consume, BindingMode::Pin, BindingMode::Produce]
            .into_iter()
            .find_map(|mode| decl.contract.bindings.iter().find(|b| b.mode == mode))
            .map(|binding| binding.name.as_str());
        let reader = ActionRoot {
            slice_read_policy: SliceReadPolicy::ExplicitGrant,
            ..call.action.clone()
        };
        Self {
            call,
            authorizer,
            primary,
            reader,
        }
    }

    /// Authorizes `values` of the row `name` binds at `key`; an absent row
    /// answers not-found whatever the verdict.
    ///
    /// # Errors
    /// A denial, or an absent row.
    pub(super) fn check<X>(
        &self,
        name: &str,
        key: &FactKey,
        values: Option<&JsonObject>,
    ) -> Result<(), Refused<X>> {
        let call = self.call;
        if self.primary == Some(name) {
            let verdict = self.authorizer.authorize(&ActionAuthzRequest {
                action: call.action,
                scope: &call.scope,
                actor: &call.actor,
                input: &call.input,
                target: key,
                target_values: values,
            });
            return match (verdict, values.is_some()) {
                (Ok(()), true) => Ok(()),
                (Err(ActionDenial::Forbidden { reason }), true) => {
                    Err(ActionRefusal::PermissionDenied { reason })
                }
                (Err(ActionDenial::Invisible), _)
                | (Ok(()) | Err(ActionDenial::Forbidden { .. }), false) => {
                    Err(ActionRefusal::TargetNotFound)
                }
            };
        }
        let verdict = self.authorizer.authorize_read(&ActionReadAuthzRequest {
            action: &self.reader,
            scope: &call.scope,
            actor: &call.actor,
            input: &call.input,
            declared_type: &key.object_type,
            target: key,
            target_values: values,
        });
        match (verdict, values.is_some()) {
            (Ok(()), true) => Ok(()),
            (Ok(()) | Err(_), _) => Err(ActionRefusal::TargetNotFound),
        }
    }
}

/// The rows `decl` binds for `call`, each authorized as loaded, and the
/// refusal a contradicted link id defers.
///
/// # Errors
/// An undeclared or missing id, an unauthorized or absent row, a caller
/// uncleared for a link it loads through, an ambiguous link, or a host
/// failure.
pub(super) fn bind<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    (decl, ids): (&ActionDecl, &BTreeMap<String, String>),
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<Bindings<H::Error>, Refused<H::Error>> {
    if let Some(extra) = ids
        .keys()
        .find(|name| !decl.contract.bindings.iter().any(|b| &b.name == *name))
    {
        return Err(invalid(&format!("ids.{extra}")));
    }
    let (mut bound, mut deferred) = (Vec::<Bound>::new(), None);
    let mut by_name = BTreeMap::<&str, usize>::new();
    for binding in &decl.contract.bindings {
        let linked = decl.slice.iter().find_map(|entry| match &entry.key {
            SliceKey::Link { from, link } if entry.name == binding.name => Some((from, link)),
            SliceKey::Parameter { .. }
            | SliceKey::Link { .. }
            | SliceKey::TriggerObject
            | SliceKey::TriggerBefore
            | SliceKey::TriggerAfter
            | SliceKey::TriggerChanges
            | SliceKey::Property { .. }
            | SliceKey::Predicate { .. } => None,
        });
        let derived = match linked {
            Some((from, link)) => {
                let source = by_name
                    .get(from.as_str())
                    .and_then(|&at| bound.get(at))
                    .ok_or_else(|| invalid(&format!("ids.{from}")))?;
                let target = ObjectTypeName(binding.object_type.as_str().to_owned());
                link_cleared(host, source, &target, clearance)?;
                read_target(host, &source.key, link, log)?.map(|key| key.key)
            }
            None => None,
        };
        let id = match (ids.get(&binding.name), derived) {
            (Some(given), Some(derived)) => {
                if *given != derived {
                    deferred.get_or_insert(ActionRefusal::TargetNotFound);
                }
                derived
            }
            (Some(_) | None, None) if linked.is_some() => {
                return Err(ActionRefusal::TargetNotFound);
            }
            (Some(id), None) => id.clone(),
            (None, Some(id)) => id,
            (None, None) => return Err(invalid(&format!("ids.{}", binding.name))),
        };
        let key = FactKey::new(binding.object_type.as_str(), id);
        crate::check_fact_key_identity(&key).map_err(|error| {
            ActionRefusal::Decision(crate::decision_commit::DecisionRefusal::from_commit(error))
        })?;
        let state = host.load(&key).map_err(super::super::host_failure)?;
        if binding.mode != BindingMode::Produce || state.exists() {
            gate.check(&binding.name, &key, state.values.as_ref())?;
        }
        by_name.insert(binding.name.as_str(), bound.len());
        bound.push(Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        });
    }
    Ok((bound, deferred))
}

/// Refuse a caller uncleared for the occurrence of `source` and the object
/// markings of its type and of `target`: whether `source` links to zero, one
/// or several `target` rows is labelled by them.
///
/// # Errors
/// An uncleared caller, unavailable or undeclared lineage, or a host failure.
pub(super) fn link_cleared<H: CellHost + ?Sized>(
    host: &H,
    source: &Bound,
    target: &ObjectTypeName,
    (policy, labels, clearance): Clearance<'_>,
) -> Result<(), Refused<H::Error>> {
    let refused = |refusal: LabelRefusal<H::Error>| stopped(V2Stop::Labels(Box::new(refusal)));
    let mut label = labels.join(
        &policy.object_label(labels, &source.key.object_type),
        &policy.object_label(labels, target),
    );
    if source.state.exists() {
        let path = liveness_path(&source.name);
        let rows = BTreeMap::from([(path.clone(), (source.key.clone(), source.state.version))]);
        let links = BTreeMap::new();
        let snapshot = HostSnapshot {
            host,
            rows: &rows,
            links: &links,
        };
        let occurrence =
            instantiate(&LabelExpr::RowMarkings { path }, &snapshot, labels).map_err(refused)?;
        label = labels.join(&label, &occurrence);
    }
    if labels.flows_to(&label, clearance) {
        return Ok(());
    }
    Err(refused(LabelRefusal::Uncleared {
        stage: ClearanceStage::CommitPc,
        label,
        bound: clearance.clone(),
    }))
}

/// The one target of `source.link`, recording the complete set read so the
/// commit can fence it.
///
/// # Errors
/// More than one target, or a host failure.
pub(super) fn read_target<H: CellHost + ?Sized>(
    host: &H,
    source: &FactKey,
    link: &str,
    log: &LinkLog,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    let targets = host
        .read_link_targets(source, link, 2, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?
        .unwrap_or_default();
    log.borrow_mut()
        .insert((source.clone(), link.to_owned()), targets.clone());
    match targets.as_slice() {
        [one] => Ok(Some(one.key.target.clone())),
        [] => Ok(None),
        [_, _, ..] => Err(ActionRefusal::SliceObjectMissing {
            entry: link.to_owned(),
        }),
    }
}

/// The call-record key that marks `claim` consumed: it exists once a commit
/// consumes the claim, and a later consume of it refuses.
#[must_use]
pub fn claim_key(claim: &ClaimRef) -> FactKey {
    let object_type = claim.object_type.as_str();
    FactKey::new(
        ACTION_CALL_TYPE,
        format!(
            "{CLAIM_PREFIX}{}:{object_type}/{}",
            object_type.len(),
            claim.object_id
        ),
    )
}

pub(super) fn claims<H: CellHost + ?Sized>(
    host: &H,
    bound: &[Bound],
) -> Result<(ClaimDelta, Vec<ClaimRead>), Refused<H::Error>> {
    let refs: Vec<(BindingMode, ClaimRef)> = bound
        .iter()
        .map(|row| {
            let claim = ClaimRef {
                object_type: row.key.object_type.clone(),
                object_id: row.key.key.clone(),
            };
            (row.mode, claim)
        })
        .collect();
    let delta = bind_claims(refs.iter().map(|(mode, claim)| (*mode, claim)))
        .map_err(|refused| stopped(V2Stop::Claims(refused)))?;
    let mut reads = Vec::new();
    for (row, (_, claim)) in bound.iter().zip(refs) {
        let spent = host
            .load(&claim_key(&claim))
            .map_err(super::super::host_failure)?
            .exists();
        let state = match (spent, row.state.exists()) {
            (true, _) => ClaimSnapshotState::Consumed,
            (false, true) => ClaimSnapshotState::Live,
            (false, false) => ClaimSnapshotState::Absent,
        };
        reads.push(ClaimRead {
            claim,
            state,
            version: row.state.version.0,
        });
    }
    Ok((delta, reads))
}

pub(super) fn produced_links<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    bound: &[Bound],
) -> Result<Vec<LinkWrite>, Refused<H::Error>> {
    let mut links = Vec::new();
    for row in bound.iter().filter(|row| row.mode == BindingMode::Produce) {
        for ((owner, link), target) in &policy.links {
            if *owner != row.key.object_type {
                continue;
            }
            let mut targets = bound.iter().filter(|other| {
                other.mode != BindingMode::Produce && other.key.object_type == *target
            });
            let (Some(other), None) = (targets.next(), targets.next()) else {
                continue;
            };
            let key = LinkKey::new(row.key.clone(), link.clone(), other.key.clone());
            let expected = host
                .load_link(&key)
                .map_err(super::super::host_failure)?
                .version;
            links.push(LinkWrite {
                key,
                expected,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
        }
    }
    Ok(links)
}

/// The lifecycle state, when `values` holds one.
pub(super) fn state(values: Option<&JsonObject>, property: &str) -> Option<String> {
    match values?.get(property)? {
        RuntimeValue::String(state) => Some(state.clone()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

/// The `linkWrites` of a v2 action declaration.
#[derive(Deserialize)]
struct LinkExt {
    action: LinkDecls,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkDecls {
    #[serde(default)]
    link_writes: Vec<LinkDecl>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkDecl {
    alias: String,
    link: String,
    #[serde(default)]
    target_binding: Option<String>,
    #[serde(default)]
    rule: Option<serde::de::IgnoredAny>,
}

impl LinkDecl {
    /// The binding this link targets, unless a rule computes its target.
    fn target(&self) -> Option<&str> {
        if self.rule.is_some() {
            return None;
        }
        self.target_binding.as_deref()
    }
}

/// The bindings of `bound` and the links the action `raw` declares writes,
/// with every object type's links from `policy`, as the law flow reads them.
pub(super) fn shape<X>(
    raw: &JsonValue,
    bound: &[Bound],
    policy: &V2Policy,
) -> Result<law_flow::Bindings, Refused<X>> {
    let decls: LinkExt = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let groups: Vec<String> = bound
        .iter()
        .map(|row| format!("{}/{}", row.key.object_type.as_str(), row.key.key))
        .collect();
    let bindings: Vec<law_flow::Binding<'_>> = bound
        .iter()
        .zip(&groups)
        .map(|(row, group)| law_flow::Binding {
            name: &row.name,
            object_type: row.key.object_type.as_str(),
            group: group.as_str(),
            produced: row.mode == BindingMode::Produce,
        })
        .collect();
    let writes: Vec<law_flow::LinkWrite<'_>> = decls
        .action
        .link_writes
        .iter()
        .map(|decl| law_flow::LinkWrite {
            alias: &decl.alias,
            link: &decl.link,
            target: decl.target(),
        })
        .collect();
    let links_of = |object_type: &str| {
        let mut out = Vec::new();
        for ((owner, link), target) in &policy.links {
            if owner.as_str() == object_type {
                out.push((link.clone(), target.as_str().to_owned()));
            }
        }
        out
    };
    Ok(law_flow::Bindings::new(&bindings, &writes, &links_of))
}
