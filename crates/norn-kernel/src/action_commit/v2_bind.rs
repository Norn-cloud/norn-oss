//! Binding a v2 call's declared objects. Each row is authorized for the
//! caller the moment it is loaded, before its existence, its link targets
//! or its claim state can shape any answer; a given id a declared link
//! contradicts is deferred until the caller's labels clear.

use std::collections::BTreeMap;

use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::{ActionRoot, RuntimeValue, SliceKey, SliceReadPolicy};

use crate::cell_host::{CellHost, FactKey, JsonObject, LinkKey, LinkMutation, LinkWrite};

use super::super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionReadAuthzRequest, ActionRefusal,
};
use super::super::v2_claims::{ClaimRead, ClaimSnapshotState, bind_claims};
use super::super::v2_commit::V2Stop;
use super::rules::{ActionDecl, LinkLog, V2Policy};
use super::{Bound, Refused, invalid, stopped};

type Bindings<X> = (Vec<Bound>, Option<Refused<X>>);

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
/// An undeclared or missing id, an unauthorized or absent row, an ambiguous
/// link, or a host failure.
pub(super) fn bind<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    (decl, ids): (&ActionDecl, &BTreeMap<String, String>),
    log: &LinkLog,
) -> Result<Bindings<H::Error>, Refused<H::Error>> {
    if let Some(extra) = ids
        .keys()
        .find(|name| !decl.contract.bindings.iter().any(|b| &b.name == *name))
    {
        return Err(invalid(&format!("ids.{extra}")));
    }
    let (mut bound, mut deferred) = (Vec::<Bound>::new(), None);
    let mut keys: BTreeMap<String, FactKey> = BTreeMap::new();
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
                let source = keys
                    .get(from.as_str())
                    .ok_or_else(|| invalid(&format!("ids.{from}")))?;
                read_target(host, source, link, log)?.map(|key| key.key)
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
            (Some(id), None) => {
                if linked.is_some() {
                    deferred.get_or_insert(ActionRefusal::TargetNotFound);
                }
                id.clone()
            }
            (None, Some(id)) => id,
            (None, None) if linked.is_some() => return Err(ActionRefusal::TargetNotFound.into()),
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
        keys.insert(binding.name.clone(), key.clone());
        bound.push(Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        });
    }
    Ok((bound, deferred))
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

pub(super) fn claim_key(claim: &ClaimRef) -> FactKey {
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
