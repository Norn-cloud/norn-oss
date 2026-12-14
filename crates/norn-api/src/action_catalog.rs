//! ACTION-CATALOG-1: the retained actions an actor may call, for forms and tool
//! lists (`GET /v1/actions`).
//!
//! The list is decided by exactly the gate `call_action` applies before it
//! reads anything: a verified actor, the request scope admitted against the
//! physical cell, and the host authorizer's `Operation::CallAction` for each
//! action. There is no second permission check and no client filter. It is a
//! convenience, never a grant: every call is decided again when it is made, by
//! the same gate and by the kernel's per-target authorization, laws and
//! preconditions, so an action missing from the list is still refused when it
//! is called directly, and one on the list may still be refused for its target.
//!
//! ACTION-CATALOG-STATE-1: with `objectId` (and `objectKind`), the list is the
//! actions that can act on that object now: a `fire_transition` action is
//! left out unless the object's current lifecycle state is one its
//! transition fires from. The object is read with the reader's own authority
//! (`GET /v1/objects/{type}/{id}`), so an object the reader cannot see is
//! refused exactly as that read is, and its state is never disclosed. Guards
//! are not evaluated here: the call decides them.
//!
//! ACTION-CATALOG-V2-1: an `@norn/authoring/v2` action declares no effect
//! program; its `norn.v2/1.0.0` contract does. It is listed as an
//! `upsert_input_object` of its trigger binding (the first binding it does
//! not produce), named by `ids.<binding>`; every other binding the caller
//! names (one not derived through a declared link) is an input link of its
//! object type, and its input schema is the admitted `{ ids, input }` one.
//!
//! ACTION-CATALOG-UI-1: each item also says how strictly it consumes what it
//! binds (the strictest consumption of the object types it consumes), the
//! confirmation a form asks for before it calls (`typed` for an irreversible
//! or destructive action, `click` for one that consumes an affine or linear
//! object, moves money or a ledger quantity, or sends a command, `none`
//! otherwise) and every refusal code it declares. All three are read from
//! the definitions alone and default to omitted for a v1 action.
use crate::{
    actions::{ActionQuery, action_denied},
    authz::{AccessRequest, Operation},
    host::DevHost,
    refusal::Refusal,
};
use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_ir::entity_v2::object::ConsumptionMode;
use norn_ir::v2::claims::{ActionContractV2, BindingMode, ResourceBinding};
use norn_ir::{ActionEffectProgram, ActionRoot, ActionUiEffect, ArtifactEnvelope, SliceKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::openapi::schema::Object;
use utoipa::{IntoParams, ToSchema};

/// The retained actions one actor may call in one definitions revision.
#[derive(Debug)]
pub struct CallableActions {
    /// The active definitions version the list was read from; a call may pin it.
    pub version: u64,
    /// The admission receipt of that version: the model the list was read from.
    pub receipt: String,
    /// Each callable action with its retained artifact identity, in retained order.
    pub actions: Vec<(ArtifactEnvelope, ActionRoot)>,
}

/// The retained actions `actor` may call in the cell's active revision: the
/// gate `call_action` applies, per action, and nothing else.
///
/// # Errors
/// `authz.denied` (403) for a missing actor, a scope the cell does not admit
/// or a cell with nothing installed, exactly as a call would be refused;
/// `host.error` for a store failure.
pub fn callable_actions<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionQuery,
    actor: Option<&str>,
) -> Result<CallableActions, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(action_denied)?;
    host.scope()
        .admit(query.org_id.as_deref(), query.environment_id.as_deref())
        .map_err(|_refused| action_denied())?;
    let _epoch = host.definition_read()?;
    let ((version, receipt), retained) = {
        let cell = host.cell()?;
        host.retained(&cell.owner().read())?
            .ok_or_else(action_denied)?
    };
    let authority_moved =
        host.authorizer
            .authority_identity()
            .is_some_and(|(auth_version, auth_receipt)| {
                auth_version != version || auth_receipt != receipt
            })
            || host
                .authorizer
                .authority_version()
                .is_some_and(|authority| authority != version);
    if authority_moved {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "defs.stale",
            "the definitions changed; refresh the action catalog",
            "the active definitions changed after authority was captured",
        ));
    }
    let actions = retained
        .actions
        .iter()
        .filter(|(_, action)| {
            host.authorizer
                .authorize(&AccessRequest {
                    scope: host.scope(),
                    actor: Some(actor),
                    operation: Operation::CallAction(action.action_id.clone()),
                })
                .is_ok()
        })
        .cloned()
        .collect();
    Ok(CallableActions {
        version,
        receipt,
        actions,
    })
}

/// `GET /v1/actions` query: the scope, and optionally one target object type.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionCatalogQuery {
    /// Organization, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Environment, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// Only actions whose effect targets this object type.
    #[param(nullable = false)]
    pub object_kind: Option<String>,
    /// With `objectKind`: only actions that can act on this object in its
    /// current lifecycle state.
    #[param(nullable = false)]
    #[serde(default)]
    pub object_id: Option<String>,
}

/// How an action's admitted effect program changes its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NornActionEffect {
    /// Create or update the object the input names.
    UpsertInputObject,
    /// Fire one declared lifecycle transition of the object the input names.
    FireTransition,
    /// Change a parent object and its owned rows together.
    MutateParentWithRows,
}

/// How strictly an action consumes the objects it binds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NornActionConsumption {
    /// It consumes no affine or linear object.
    #[default]
    Unrestricted,
    /// It consumes an object that may be consumed at most once.
    Affine,
    /// It consumes an object that must be consumed exactly once.
    Linear,
}

/// The confirmation a form asks for before it calls an action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NornActionConfirmation {
    /// A plain call.
    #[default]
    None,
    /// One deliberate click.
    Click,
    /// The caller types the action's confirmation.
    Typed,
}

/// The effects a form must handle before it calls, from the action's own definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornActionUiEffects {
    /// The action declares an effect that cannot be reversed.
    #[schema(value_type = bool)]
    pub irreversible: ActionReversibility,
    /// The action may destroy existing data (declared, or a deleting write).
    pub destructive: bool,
    /// Currency identities its monetary effects use.
    pub money: Vec<String>,
}

/// Whether the action declares an effect that cannot be reversed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(into = "bool")]
pub enum ActionReversibility {
    /// The action does not declare an irreversible effect.
    Reversible,
    /// The action declares an irreversible effect.
    Irreversible,
}

impl From<ActionReversibility> for bool {
    fn from(value: ActionReversibility) -> Self {
        value == ActionReversibility::Irreversible
    }
}

/// One action the actor may call, as a form needs it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornActionSummary {
    /// The admitted action identity, the path segment of its call.
    pub action_id: String,
    /// Its title, or its identity when it declares none.
    pub title: String,
    /// Its description, when it declares one.
    pub description: Option<String>,
    /// The object type its effect targets.
    pub object_kind: String,
    /// How its effect changes that object.
    pub effect: NornActionEffect,
    /// The input field that names the target object.
    pub object_id_field: String,
    /// The input a caller supplies: the admitted input schema, in the action's
    /// closed input dialect, without the fields the server derives from the
    /// verified actor (ACTION-ACTOR-1), which a caller never supplies.
    #[schema(schema_with = input_schema_schema)]
    pub input_schema: serde_json::Value,
    /// The effects a caller must handle.
    pub ui_effects: NornActionUiEffects,
    /// How strictly it consumes what it binds; omitted when unrestricted.
    #[serde(default, skip_serializing_if = "is_default")]
    pub consumption: NornActionConsumption,
    /// The confirmation a form asks for before it calls; omitted when none.
    #[serde(default, skip_serializing_if = "is_default")]
    pub required_confirmation: NornActionConfirmation,
    /// Every refusal code it declares it may raise; omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusal_codes: Vec<String>,
    /// Input fields that name an existing record (a link the action creates
    /// to it), so a form offers a picker of that type's records
    /// . Omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_links: Vec<NornActionInputLink>,
    /// For a `fire_transition` action: the lifecycle state its transition
    /// leaves the object in, so a receipt can say what the record is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<NornActionInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "The interval an action moves: each end's input field and the record property it writes."
)]
pub struct NornActionInterval {
    pub start: NornActionIntervalBound,
    pub end: NornActionIntervalBound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(description = "One end of an interval an action moves.")]
pub struct NornActionIntervalBound {
    pub input: String,
    pub property: String,
}

/// One input field that names a record of `objectKind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornActionInputLink {
    /// The top-level input field holding the record's id.
    pub field: String,
    /// The object type it names.
    pub object_kind: String,
}

/// `GET /v1/actions`: the callable actions, by action identity.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornActionCatalog {
    /// The definitions version this list was read from.
    pub definitions_version: u64,
    /// The callable actions an effect program can run, ordered by identity.
    pub items: Vec<NornActionSummary>,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn input_schema_schema() -> Object {
    crate::objects::free_form(
        "The input a caller supplies: the admitted input schema, in the action's closed input dialect, without the fields the server derives from the verified actor (ACTION-ACTOR-1), which a caller never supplies.",
        false,
    )
}

/// The admitted input schema without the fields derived from the verified
/// actor: the kernel refuses a caller value for them, so a form never offers one.
pub(crate) fn caller_input_schema(action: &ActionRoot) -> Result<serde_json::Value, Refusal> {
    let mut schema = serde_json::to_value(&action.input_schema).map_err(Refusal::host)?;
    let mut derived = norn_kernel::actor_derived_fields(action);
    derived.extend(norn_kernel::clock_derived_fields(action));
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        properties.retain(|field, _| !derived.contains(field));
    }
    if let Some(required) = schema
        .get_mut("required")
        .and_then(serde_json::Value::as_array_mut)
    {
        required.retain(|field| field.as_str().is_none_or(|field| !derived.contains(field)));
    }
    Ok(schema)
}

/// The created links whose target is an existing record: a required slice
/// read of the target type keyed by the link's input field, which the commit
/// refuses when the record is absent. A target the same proposal creates
/// (a composed transition's `created` write) is not one, so a form keeps its
/// caller-supplied id rather than a picker of stored records.
fn existing_targets(action: &ActionRoot) -> Vec<NornActionInputLink> {
    action
        .create_links
        .iter()
        .filter(|link| {
            action.slice.iter().any(|entry| {
                !entry.optional
                    && entry.object_type.as_str() == link.target_type
                    && matches!(&entry.key, norn_ir::SliceKey::Property { from, property }
                        if from == "input" && property.as_str() == link.target_id_field)
            })
        })
        .map(|link| NornActionInputLink {
            field: link.target_id_field.clone(),
            object_kind: link.target_type.clone(),
        })
        .collect()
}

/// The `norn.v2/1.0.0` declaration of a v2 action: its contract bindings,
/// the slice entries that derive a binding through a link, its refusal
/// codes and commands, and the ledger quantities it moves.
#[derive(Deserialize)]
struct V2Extension {
    action: V2Declaration,
    #[serde(default, rename = "quantityEffects")]
    quantity_effects: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    commands: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    refusals: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct V2TimerDecl {
    id: String,
    action: String,
}

#[derive(Deserialize)]
struct V2Declaration {
    contract: ActionContractV2,
    #[serde(default)]
    slice: Vec<norn_ir::SliceDeclaration>,
    #[serde(default)]
    refusals: Vec<String>,
    #[serde(default)]
    commands: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    transfers: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    timers: Vec<V2TimerDecl>,
    #[serde(default, rename = "uiEffects")]
    ui_effects: Option<serde_json::Value>,
}

/// The `norn.v2/1.0.0` extension of `action`, if it is a v2 action.
fn v2_extension(action: &ActionRoot) -> Option<V2Extension> {
    if action.effect_program.is_some() || action.synchronous_rule.is_some() {
        return None;
    }
    let ext = action.extensions.as_ref()?.get(V2_EXTENSION)?;
    serde_json::to_value(ext)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
}

/// The `norn.v2/1.0.0` declaration of `action`, if it is a v2 action.
pub(crate) fn v2_contract(action: &ActionRoot) -> Option<ActionContractV2> {
    v2_declaration(action).map(|decl| decl.contract)
}

/// Whether `action` explicitly declares a v2 `action.timers` entry `(timer_id, target)`.
pub(crate) fn declares_v2_timer(action: &ActionRoot, timer_id: &str, target: &str) -> bool {
    v2_declaration(action).is_some_and(|decl| {
        decl.timers
            .iter()
            .any(|entry| entry.id == timer_id && entry.action == target)
    })
}

fn v2_declaration(action: &ActionRoot) -> Option<V2Declaration> {
    v2_extension(action).map(|ext| ext.action)
}

/// A v2 action's target: its trigger binding (the first consumed, then
/// pinned, then produced binding), and every other binding the
/// caller names as an existing record. `None` for an action without a v2
/// declaration or one that binds nothing.
fn v2_target(action: &ActionRoot) -> Option<(ResourceBinding, Vec<NornActionInputLink>)> {
    let decl = v2_declaration(action)?;
    let bindings = decl.contract.bindings;
    let trigger = [BindingMode::Consume, BindingMode::Pin, BindingMode::Produce]
        .into_iter()
        .find_map(|mode| bindings.iter().find(|binding| binding.mode == mode))?
        .clone();
    let derived = |name: &str| {
        decl.slice
            .iter()
            .any(|entry| entry.name == name && matches!(entry.key, SliceKey::Link { .. }))
    };
    let links = bindings
        .iter()
        .filter(|binding| {
            binding.name != trigger.name
                && binding.mode != BindingMode::Produce
                && !derived(&binding.name)
        })
        .map(|binding| NornActionInputLink {
            field: format!("ids.{}", binding.name),
            object_kind: binding.object_type.as_str().to_owned(),
        })
        .collect();
    Some((trigger, links))
}

const V2_EXTENSION: &str = norn_kernel::action_commit::v2_exec::V2_EXTENSION;

/// The object type an action's effect targets, v1 or v2.
pub(crate) fn target_kind(action: &ActionRoot) -> Option<String> {
    match &action.effect_program {
        Some(program) => Some(program.target().object_kind.to_owned()),
        None => v2_target(action).map(|(trigger, _)| trigger.object_type.as_str().to_owned()),
    }
}

fn summary(action: &ActionRoot) -> Result<Option<NornActionSummary>, Refusal> {
    let (effect, object_kind, object_id_field, input_links) = if let Some(program) =
        &action.effect_program
    {
        let effect = match program {
            ActionEffectProgram::UpsertInputObject { .. } => NornActionEffect::UpsertInputObject,
            ActionEffectProgram::FireTransition { .. } => NornActionEffect::FireTransition,
            ActionEffectProgram::MutateParentWithRows { .. } => {
                NornActionEffect::MutateParentWithRows
            }
        };
        let target = program.target();
        (
            effect,
            target.object_kind.to_owned(),
            target.object_id_field.to_owned(),
            existing_targets(action),
        )
    } else {
        let Some((trigger, links)) = v2_target(action) else {
            return Ok(None);
        };
        (
            NornActionEffect::UpsertInputObject,
            trigger.object_type.as_str().to_owned(),
            format!("ids.{}", trigger.name),
            links,
        )
    };
    let effects = action.effective_ui_effects();
    let v2 = v2_extension(action);
    let mut refusal_codes = BTreeSet::new();
    if let Some(ext) = &v2 {
        refusal_codes.extend(ext.action.refusals.iter().cloned());
        for entry in &ext.refusals {
            if let Some(code) = entry.get("code").and_then(serde_json::Value::as_str) {
                refusal_codes.insert(code.to_owned());
            }
        }
    }
    let mut ui_effects = NornActionUiEffects {
        irreversible: if effects.contains(&ActionUiEffect::Irreversible) {
            ActionReversibility::Irreversible
        } else {
            ActionReversibility::Reversible
        },
        destructive: effects.contains(&ActionUiEffect::Destructive),
        money: effects
            .iter()
            .filter_map(|effect| {
                if let ActionUiEffect::Money { currency_ref } = effect {
                    Some(currency_ref.clone())
                } else {
                    None
                }
            })
            .collect(),
    };
    if let Some(ui) = v2.as_ref().and_then(|ext| ext.action.ui_effects.as_ref()) {
        merge_v2_ui_effects(&mut ui_effects, ui);
    }
    Ok(Some(NornActionSummary {
        action_id: action.action_id.clone(),
        title: action
            .title
            .clone()
            .unwrap_or_else(|| action.action_id.clone()),
        description: action.description.clone(),
        object_kind,
        effect,
        object_id_field,
        input_schema: caller_input_schema(action)?,
        input_links,
        to_state: None,
        consumption: NornActionConsumption::Unrestricted,
        required_confirmation: NornActionConfirmation::None,
        refusal_codes: refusal_codes.into_iter().collect(),
        interval: action.interval.as_ref().map(|interval| NornActionInterval {
            start: NornActionIntervalBound {
                input: interval.start.input.clone(),
                property: interval.start.property.as_str().to_owned(),
            },
            end: NornActionIntervalBound {
                input: interval.end.input.clone(),
                property: interval.end.property.as_str().to_owned(),
            },
        }),
        ui_effects,
    }))
}

/// `GET /v1/actions`: the actions the caller may call, each as a form needs it.
///
/// # Errors
/// As [`callable_actions`]; `host.error` when a retained action cannot be projected.
#[utoipa::path(get, path = "/v1/actions", operation_id = "list_actions", tag = "crate::actions", params(ActionCatalogQuery), responses((status = 200, description = "The actions the caller may call now. Each call is still decided when it is made.", body = NornActionCatalog), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn list_actions<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionCatalogQuery,
    actor: Option<&str>,
) -> Result<NornActionCatalog, Refusal> {
    list_actions_on(host, query, actor, None)
}

/// [`list_actions`], narrowed to one object's current state when the query
/// names `objectId` (ACTION-CATALOG-STATE-1). The object is read through
/// `access`, the reader's object gate; without one, `objectId` is refused.
///
/// # Errors
/// As [`list_actions`]; the object read's own refusal (one opaque 403 or
/// 404); `objectId` without `objectKind` or without an object gate (400).
pub fn list_actions_on<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionCatalogQuery,
    actor: Option<&str>,
    access: Option<&dyn crate::object_routes::ObjectAccess>,
) -> Result<NornActionCatalog, Refusal> {
    let states = match (&query.object_id, &query.object_kind, access) {
        (None, _, _) => None,
        (Some(id), Some(kind), Some(access)) => {
            Some(current_states(host, query, actor, kind, id, access)?)
        }
        (Some(_), _, _) => {
            return Err(Refusal::invalid(
                "objectId narrows the catalog of one objectKind on a host that serves object reads",
            ));
        }
    };
    let callable = callable_actions(
        host,
        &ActionQuery {
            org_id: query.org_id.clone(),
            environment_id: query.environment_id.clone(),
            version: None,
        },
        actor,
    )?;
    let mut matched = Vec::new();
    for (_, action) in &callable.actions {
        let Some(kind) = target_kind(action) else {
            continue;
        };
        if query
            .object_kind
            .as_deref()
            .is_some_and(|wanted| wanted != kind)
        {
            continue;
        }
        if states
            .as_ref()
            .is_some_and(|states| !fires_from(action, states))
        {
            continue;
        }
        if let Some(item) = summary(action)? {
            matched.push((action, item));
        }
    }
    matched.sort_by(|(_, a), (_, b)| a.action_id.cmp(&b.action_id));
    let targets = transition_targets(host)?;
    let modes = consumption_modes(host)?;
    let items = matched
        .into_iter()
        .map(|(action, mut item)| {
            item.to_state = match &action.effect_program {
                Some(ActionEffectProgram::FireTransition {
                    object_kind,
                    lifecycle,
                    transition,
                    ..
                }) => targets
                    .get(&(
                        object_kind.clone(),
                        lifecycle.as_str().to_owned(),
                        transition.as_str().to_owned(),
                    ))
                    .cloned(),
                _ => None,
            };
            item.consumption = consumed(action, &modes);
            item.required_confirmation = confirmation(action, &item);
            item
        })
        .collect();
    Ok(NornActionCatalog {
        definitions_version: callable.version,
        items,
    })
}

/// One lifecycle of an object: its property, its declared transitions and
/// the object's current state, if it has one.
type LifecycleState = (
    String,
    Vec<norn_ir::entity_v2::lifecycle::Transition>,
    Option<String>,
);

/// The object's current value of each lifecycle property of its type, read
/// with the reader's authority, by lifecycle property.
fn current_states<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionCatalogQuery,
    actor: Option<&str>,
    kind: &str,
    id: &str,
    access: &dyn crate::object_routes::ObjectAccess,
) -> Result<Vec<LifecycleState>, Refusal> {
    let record = crate::object_routes::get_object(
        host,
        &crate::scope::ScopeQuery {
            org_id: query.org_id.clone(),
            environment_id: query.environment_id.clone(),
        },
        actor,
        kind,
        id,
        access,
    )?;
    let cell = host.cell()?;
    let reader = cell.owner().read();
    Ok(reader
        .model()
        .object_types()
        .filter(|object_type| object_type.name.as_str() == kind)
        .flat_map(|object_type| object_type.lifecycles.iter())
        .map(|lifecycle| {
            let property = lifecycle.property.as_str().to_owned();
            let state = record
                .values
                .get(&property)
                .and_then(norn_ir::RuntimeValue::as_str)
                .map(str::to_owned);
            (property, lifecycle.transitions.clone(), state)
        })
        .collect())
}

/// Whether `action` can act on an object in `states`: anything but a
/// `fire_transition` can; a transition can when the object's state is one it
/// fires from. A lifecycle this host does not find leaves the action listed,
/// and the call decides.
fn fires_from(action: &ActionRoot, states: &[LifecycleState]) -> bool {
    let Some(ActionEffectProgram::FireTransition {
        lifecycle,
        transition,
        ..
    }) = &action.effect_program
    else {
        return true;
    };
    let Some((_, transitions, state)) = states
        .iter()
        .find(|(property, _, _)| property.as_str() == lifecycle.as_str())
    else {
        return true;
    };
    transitions
        .iter()
        .find(|declared| declared.id.as_str() == transition.as_str())
        .is_none_or(|declared| {
            state
                .as_ref()
                .is_some_and(|state| declared.from.iter().any(|from| from == state))
        })
}

/// The strictest consumption of the object types `action` consumes.
fn consumed(
    action: &ActionRoot,
    modes: &BTreeMap<String, NornActionConsumption>,
) -> NornActionConsumption {
    v2_declaration(action)
        .into_iter()
        .flat_map(|decl| decl.contract.bindings)
        .filter(|binding| binding.mode == BindingMode::Consume)
        .filter_map(|binding| modes.get(binding.object_type.as_str()).copied())
        .max()
        .unwrap_or_default()
}

fn merge_v2_ui_effects(target: &mut NornActionUiEffects, ui: &serde_json::Value) {
    let mut seen: BTreeSet<String> = target.money.iter().cloned().collect();
    if ui.get("destructive") == Some(&serde_json::Value::Bool(true)) {
        target.destructive = true;
    }
    if ui.get("irreversible") == Some(&serde_json::Value::Bool(true)) {
        target.irreversible = ActionReversibility::Irreversible;
    }
    if let Some(items) = ui.get("money").and_then(serde_json::Value::as_array) {
        for item in items {
            let entry = item
                .as_str()
                .or_else(|| item.get("currencyRef").and_then(serde_json::Value::as_str));
            if let Some(currency) = entry
                && seen.insert(currency.to_owned())
            {
                target.money.push(currency.to_owned());
            }
        }
    }
    if let Some(items) = ui.as_array() {
        for item in items {
            if item.as_str() == Some("destructive") {
                target.destructive = true;
            } else if item.as_str() == Some("irreversible") {
                target.irreversible = ActionReversibility::Irreversible;
            } else if let Some(currency) = item
                .get("currencyRef")
                .and_then(serde_json::Value::as_str)
                .or_else(|| item.get("money").and_then(serde_json::Value::as_str))
                && seen.insert(currency.to_owned())
            {
                target.money.push(currency.to_owned());
            }
        }
    }
}

/// The confirmation `item` asks for (ACTION-CATALOG-UI-1).
fn confirmation(action: &ActionRoot, item: &NornActionSummary) -> NornActionConfirmation {
    let effects = &item.ui_effects;
    if effects.destructive || effects.irreversible == ActionReversibility::Irreversible {
        return NornActionConfirmation::Typed;
    }
    let moves = v2_extension(action).is_some_and(|ext| {
        !ext.quantity_effects.is_empty()
            || !ext.commands.is_empty()
            || !ext.action.commands.is_empty()
            || !ext.action.transfers.is_empty()
    });
    let consumes = item.consumption != NornActionConsumption::Unrestricted;
    if consumes || moves || !effects.money.is_empty() {
        NornActionConfirmation::Click
    } else {
        NornActionConfirmation::None
    }
}

/// Every object type's effective consumption discipline (including inherited
/// supertype and interface disciplines), by type name.
fn consumption_modes<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<BTreeMap<String, NornActionConsumption>, Refusal> {
    let cell = host.cell()?;
    let reader = cell.owner().read();
    let model = reader.model();
    let objects: BTreeMap<&str, &norn_ir::ObjectTypeDef> = model
        .object_types()
        .map(|def| (def.name.as_str(), def))
        .collect();
    let interfaces: BTreeMap<&norn_ir::InterfaceName, &norn_ir::InterfaceDef> =
        model.interfaces().map(|def| (&def.name, def)).collect();
    Ok(objects
        .iter()
        .map(|(&name, &def)| {
            let mut strictest = def.consumption;
            let mut seen = BTreeSet::from([name]);
            let mut cur = Some(def);
            while let Some(ty) = cur {
                strictest = strictest.max(ty.consumption);
                for iface_name in &ty.implements {
                    if let Some(iface) = interfaces.get(iface_name) {
                        for owner in iface.contract_owners(|id| interfaces.get(id).copied()) {
                            strictest = strictest.max(owner.consumption);
                        }
                    }
                }
                cur = ty.extends.as_ref().and_then(|parent| {
                    seen.insert(parent.as_str())
                        .then(|| objects.get(parent.as_str()).copied())
                        .flatten()
                });
            }
            let mode = match strictest {
                ConsumptionMode::Unrestricted => NornActionConsumption::Unrestricted,
                ConsumptionMode::Affine => NornActionConsumption::Affine,
                ConsumptionMode::Linear => NornActionConsumption::Linear,
            };
            (name.to_owned(), mode)
        })
        .collect())
}

/// Every declared transition's target state, by (object type, lifecycle
/// property, transition id).
fn transition_targets<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<std::collections::BTreeMap<(String, String, String), String>, Refusal> {
    let cell = host.cell()?;
    let reader = cell.owner().read();
    Ok(reader
        .model()
        .object_types()
        .flat_map(|object_type| {
            object_type.lifecycles.iter().flat_map(move |lifecycle| {
                lifecycle.transitions.iter().map(move |transition| {
                    (
                        (
                            object_type.name.as_str().to_owned(),
                            lifecycle.property.as_str().to_owned(),
                            transition.id.as_str().to_owned(),
                        ),
                        transition.to.clone(),
                    )
                })
            })
        })
        .collect())
}
