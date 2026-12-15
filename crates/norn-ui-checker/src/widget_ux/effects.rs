//! UI effect laws, lexical handler subtraction, and lifecycle transition conditions.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::{EffectiveKind, EffectiveObjectType};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ActionUiEffect, ArtifactEnvelope, ArtifactKind,
    ArtifactPayload, PropertyId, PropertyType, WidgetActionConfirmation, WidgetComponent,
    WidgetCondition, WidgetConfirmationStrength, WidgetDataBinding, WidgetEffectHandler,
    WidgetExpressionInputs, WidgetNode, WidgetOutcomeState, WidgetOverrideValue, WidgetUx,
};

use super::handling::valid_effect_ref;
use super::{
    MAX_COMPOSITION_EXPANSIONS, UxChecker, action_cache_key, dependency_matches,
    exceeds_widget_node_depth,
};

/// Why a transition's canonical UI enabled condition could not be generated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratedTransitionEnabledWhenError {
    /// The supplied record binding id is blank.
    BlankRecordBinding,
    /// The action targets an unrelated object kind.
    ObjectTypeMismatch,
    /// The object's effective type does not expose the named lifecycle.
    MissingLifecycle,
    /// The lifecycle does not declare the action's transition id.
    UnknownTransition,
    /// The effective transition has no source states after narrowing.
    NoSourceStates,
    /// A state could not be encoded as a typed Core literal.
    StateEncoding,
}

impl std::fmt::Display for GeneratedTransitionEnabledWhenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BlankRecordBinding => "record binding id is blank",
            Self::ObjectTypeMismatch => "transition action targets an unrelated object type",
            Self::MissingLifecycle => "transition action names no effective lifecycle",
            Self::UnknownTransition => "transition action names an unknown lifecycle transition",
            Self::NoSourceStates => "effective lifecycle transition has no source states",
            Self::StateEncoding => {
                "effective lifecycle state could not be encoded as a typed Core literal"
            }
        })
    }
}

impl std::error::Error for GeneratedTransitionEnabledWhenError {}

/// Generate the canonical `enabledWhen` condition for a lifecycle transition.
///
/// # Errors
///
/// Returns an error when the transition cannot be resolved on the effective
/// object type or has no effective source states.
pub fn generated_transition_enabled_when(
    action: &ActionRoot,
    object_type: &EffectiveObjectType,
    record_binding_id: &str,
) -> Result<Option<WidgetCondition>, GeneratedTransitionEnabledWhenError> {
    let Some(ActionEffectProgram::FireTransition {
        object_kind,
        lifecycle,
        transition,
        ..
    }) = action.effect_program.as_ref()
    else {
        return Ok(None);
    };
    if record_binding_id.trim().is_empty() {
        return Err(GeneratedTransitionEnabledWhenError::BlankRecordBinding);
    }
    if !object_type
        .lineage
        .iter()
        .any(|a| a.as_str() == object_kind)
    {
        return Err(GeneratedTransitionEnabledWhenError::ObjectTypeMismatch);
    }
    let effective = object_type
        .lifecycle(lifecycle.as_str())
        .ok_or(GeneratedTransitionEnabledWhenError::MissingLifecycle)?;
    let tr = effective
        .lifecycle
        .transitions
        .iter()
        .find(|c| c.id == *transition)
        .ok_or(GeneratedTransitionEnabledWhenError::UnknownTransition)?;
    if tr.from.is_empty() {
        return Err(GeneratedTransitionEnabledWhenError::NoSourceStates);
    }
    let prop = lifecycle.as_str();
    let enum_vals: Option<BTreeSet<String>> = object_type.property(prop).and_then(|p| {
        if let EffectiveKind::Base(PropertyType::Enum { values }) = &p.kind {
            Some(values.iter().map(|v| v.value.clone()).collect())
        } else {
            None
        }
    });
    let state_ty = match &enum_vals {
        Some(values) => CoreType::Enum {
            values: values.clone(),
        },
        None => CoreType::Text {
            max_bytes: tr
                .from
                .iter()
                .map(|s| u32::try_from(s.len()).unwrap_or(u32::MAX))
                .max()
                .unwrap_or(0)
                .max(256),
        },
    };
    let expression = build_transition_program(prop, enum_vals.is_some(), &state_ty, &tr.from)?;
    Ok(Some(WidgetCondition {
        expression,
        inputs: WidgetExpressionInputs {
            record_binding_id: Some(record_binding_id.to_owned()),
            draft_form_id: None,
            selection_binding_id: None,
            context_page_id: None,
            row_grid_id: None,
        },
    }))
}

fn build_transition_program(
    property: &str,
    is_enum: bool,
    state_ty: &CoreType,
    from_states: &[String],
) -> Result<CoreProgram, GeneratedTransitionEnabledWhenError> {
    let mut lets = vec![
        Let {
            id: ValueId::from_raw(0),
            ty: CoreType::Record {
                members: BTreeMap::from([(property.to_owned(), state_ty.clone())]),
            },
            op: Op::Read {
                path: ReadPath {
                    alias: "input".to_owned(),
                    hops: Vec::new(),
                    property: PropertyId("record".to_owned()),
                },
            },
        },
        Let {
            id: ValueId::from_raw(1),
            ty: state_ty.clone(),
            op: Op::Field {
                record: ValueId::from_raw(0),
                field: property.to_owned(),
            },
        },
    ];
    let mut next_raw = 2_u32;
    let mut alloc = || -> Result<ValueId, GeneratedTransitionEnabledWhenError> {
        let id = ValueId::from_raw(next_raw);
        next_raw = next_raw
            .checked_add(1)
            .ok_or(GeneratedTransitionEnabledWhenError::StateEncoding)?;
        Ok(id)
    };
    let mut combined = None;
    for state in from_states {
        let lit_id = alloc()?;
        lets.push(Let {
            id: lit_id,
            ty: state_ty.clone(),
            op: Op::Const {
                value: if is_enum {
                    Literal::Enum(state.clone())
                } else {
                    Literal::Text(state.clone())
                },
            },
        });
        let eq_id = alloc()?;
        lets.push(Let {
            id: eq_id,
            ty: CoreType::Bool,
            op: Op::Bin {
                fun: BinOp::Eq,
                lhs: ValueId::from_raw(1),
                rhs: lit_id,
            },
        });
        combined = Some(if let Some(prev) = combined {
            let or_id = alloc()?;
            lets.push(Let {
                id: or_id,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Or,
                    lhs: prev,
                    rhs: eq_id,
                },
            });
            or_id
        } else {
            eq_id
        });
    }
    let result = combined.ok_or(GeneratedTransitionEnabledWhenError::NoSourceStates)?;
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block { lets, result },
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExternalCoverage {
    Internal,
    Uncovered,
    Covered,
}

struct EffectInvocation {
    action_id: String,
    action_version: String,
    binding_id: String,
    path: String,
    pointer: String,
    owner_id: String,
    owner_version: String,
    effects: BTreeSet<ActionUiEffect>,
    external_coverage: ExternalCoverage,
    currencies: BTreeSet<String>,
}

struct EffectRenderSite {
    path: String,
    pointer: String,
}

impl EffectRenderSite {
    fn child(&self, index: usize) -> Self {
        Self {
            path: format!("{}/children/{index}", self.path),
            pointer: self.member(&format!("children/{index}")),
        }
    }

    fn composed(&self, page: &str) -> Self {
        Self {
            path: format!("{}/composed/{page}/root", self.path),
            pointer: self.pointer.clone(),
        }
    }

    fn member(&self, member: &str) -> String {
        if self.path == self.pointer {
            format!("{}/{member}", self.pointer)
        } else {
            self.pointer.clone()
        }
    }
}

#[derive(Clone, Copy)]
struct EffectScope<'a> {
    owner: &'a ArtifactEnvelope,
    ux: &'a WidgetUx,
    site: &'a EffectRenderSite,
    overrides: &'a [(&'a ArtifactEnvelope, &'a WidgetUx)],
    record: Option<&'a WidgetDataBinding>,
}

struct EffectWalk {
    stack: BTreeSet<(String, String, String)>,
    expansions: usize,
}

fn has_state(states: &[WidgetOutcomeState], target: WidgetOutcomeState) -> bool {
    states.contains(&target)
}

fn complete_outcome_states(states: &[WidgetOutcomeState]) -> bool {
    has_state(states, WidgetOutcomeState::Success)
        && has_state(states, WidgetOutcomeState::Failure)
        && has_state(states, WidgetOutcomeState::UnknownOutcome)
}

fn covers_currencies(needed: &BTreeSet<String>, refs: &[String]) -> bool {
    needed.iter().all(|c| refs.iter().any(|r| r == c))
}

fn subtract_confirmation(effects: &mut BTreeSet<ActionUiEffect>, conf: &WidgetActionConfirmation) {
    if conf.strength == WidgetConfirmationStrength::Typed
        && conf.phrase.as_ref().is_some_and(|p| !p.is_blank())
    {
        effects.remove(&ActionUiEffect::Irreversible);
        effects.remove(&ActionUiEffect::Destructive);
    } else if conf.strength == WidgetConfirmationStrength::Click {
        effects.remove(&ActionUiEffect::Destructive);
    }
}

fn subtract_handlers(inv: &mut EffectInvocation, handlers: &[WidgetEffectHandler], shell: bool) {
    if !shell
        && inv.external_coverage == ExternalCoverage::Uncovered
        && handlers.iter().any(|h| {
            matches!(
                h,
                WidgetEffectHandler::OutcomeSurface { states, currency_refs }
                    if complete_outcome_states(states) && covers_currencies(&inv.currencies, currency_refs)
            )
        })
    {
        inv.external_coverage = ExternalCoverage::Covered;
    }
    for handler in handlers {
        match handler {
            WidgetEffectHandler::ConfirmGuard { confirmation } if !shell => {
                subtract_confirmation(&mut inv.effects, confirmation);
            }
            WidgetEffectHandler::OutcomeSurface {
                states,
                currency_refs,
            } if !shell => {
                let complete = complete_outcome_states(states);
                let covers = covers_currencies(&inv.currencies, currency_refs);
                if complete && covers {
                    inv.effects.remove(&ActionUiEffect::External);
                }
                if has_state(states, WidgetOutcomeState::Pending) {
                    inv.effects.remove(&ActionUiEffect::Async);
                }
                if has_state(states, WidgetOutcomeState::UnknownOutcome) {
                    inv.effects.remove(&ActionUiEffect::Error {
                        code: "OutcomeUnknown".to_owned(),
                    });
                }
                if covers && (inv.external_coverage == ExternalCoverage::Internal || complete) {
                    for c in &inv.currencies {
                        inv.effects.remove(&ActionUiEffect::Money {
                            currency_ref: c.clone(),
                        });
                    }
                }
            }
            WidgetEffectHandler::ErrorBanner { codes } => {
                for c in codes.iter().filter(|c| valid_effect_ref(c)) {
                    inv.effects
                        .remove(&ActionUiEffect::Error { code: c.clone() });
                }
            }
            WidgetEffectHandler::ResultSurface { codes } => {
                for c in codes.iter().filter(|c| valid_effect_ref(c)) {
                    inv.effects
                        .remove(&ActionUiEffect::Result { code: c.clone() });
                }
            }
            WidgetEffectHandler::ConfirmGuard { .. }
            | WidgetEffectHandler::OutcomeSurface { .. } => {}
        }
    }
}

fn effect_label(e: &ActionUiEffect) -> String {
    match e {
        ActionUiEffect::External => "external".to_owned(),
        ActionUiEffect::Irreversible => "irreversible".to_owned(),
        ActionUiEffect::Destructive => "destructive".to_owned(),
        ActionUiEffect::Money { currency_ref } => format!("money({currency_ref:?})"),
        ActionUiEffect::Async => "async".to_owned(),
        ActionUiEffect::Idempotent => "idempotent".to_owned(),
        ActionUiEffect::Error { code } => format!("error({code:?})"),
        ActionUiEffect::Result { code } => format!("result({code:?})"),
    }
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_effect_laws(&self) {
        if !self.enforce_effect_root {
            return;
        }
        if let Some(shell) = &self.ux.shell_handlers {
            self.check_effect_handlers_at(
                &shell.handlers,
                "/payload/ux/shellHandlers/handlers",
                true,
                None,
            );
        }
        for (i, page) in self.ux.pages.iter().enumerate() {
            let path = format!("/payload/ux/pages/{i}/root");
            let site = EffectRenderSite {
                pointer: path.clone(),
                path,
            };
            let mut walk = EffectWalk {
                stack: BTreeSet::from([(
                    self.owner.artifact_id.clone(),
                    self.owner.version.clone(),
                    page.page_id.clone(),
                )]),
                expansions: 0,
            };
            let mut invs = self.effect_tree(
                &EffectScope {
                    owner: self.owner,
                    ux: self.ux,
                    site: &site,
                    overrides: &[],
                    record: None,
                },
                &page.root,
                &mut walk,
            );
            if let Some(shell) = &self.ux.shell_handlers {
                for inv in &mut invs {
                    subtract_handlers(inv, &shell.handlers, true);
                }
            }
            for inv in invs {
                for eff in &inv.effects {
                    if matches!(
                        eff,
                        ActionUiEffect::Irreversible | ActionUiEffect::Destructive
                    ) {
                        self.law(
                            "unconfirmed_effect",
                            [
                                inv.pointer.as_str(),
                                inv.action_id.as_str(),
                                effect_label(eff).as_str(),
                            ],
                        );
                    } else {
                        self.error(
                            &inv.pointer,
                            format!(
                                "UI law: action {:?} has unhandled {} at render path {}",
                                inv.action_id,
                                effect_label(eff),
                                inv.path
                            ),
                        );
                    }
                }
            }
        }
    }

    fn effect_tree(
        &self,
        scope: &EffectScope<'_>,
        node: &WidgetNode,
        walk: &mut EffectWalk,
    ) -> Vec<EffectInvocation> {
        let record = if let WidgetComponent::List {
            data_binding_id, ..
        }
        | WidgetComponent::Detail { data_binding_id } = &node.component
        {
            scope
                .ux
                .data_bindings
                .iter()
                .find(|b| b.binding_id == *data_binding_id)
        } else if let WidgetComponent::Form { form_id } = &node.component {
            scope
                .ux
                .forms
                .iter()
                .find(|f| f.form_id == *form_id)
                .and_then(|f| f.data_binding_id.as_ref())
                .and_then(|id| scope.ux.data_bindings.iter().find(|b| b.binding_id == *id))
        } else {
            scope.record
        };
        let scoped = EffectScope { record, ..*scope };
        let mut invs = Vec::new();
        if let WidgetComponent::Action { placement_id } = &node.component {
            if let Some(inv) = self.effect_action_node(&scoped, node, placement_id) {
                invs.push(inv);
            }
        } else if let WidgetComponent::Form { form_id } = &node.component {
            if let Some(inv) =
                self.effect_form_node(scope.owner, scope.ux, form_id, scope.site, record)
            {
                invs.push(inv);
            }
        } else if let WidgetComponent::Composition { widget, page_id } = &node.component {
            invs.extend(self.effect_composition(&scoped, widget, page_id, walk));
        }
        for (i, child) in node.children.iter().enumerate() {
            let cs = scope.site.child(i);
            invs.extend(self.effect_tree(
                &EffectScope {
                    site: &cs,
                    ..scoped
                },
                child,
                walk,
            ));
        }
        self.check_effect_handlers_at(
            &node.handlers,
            &format!("{}/handlers", scope.site.path),
            false,
            (scope.site.pointer != scope.site.path).then_some(scope.site.pointer.as_str()),
        );
        for inv in &mut invs {
            subtract_handlers(inv, &node.handlers, false);
        }
        if let WidgetComponent::Dialog {
            binding_id,
            blocking,
            dismissal_methods,
        } = &node.component
        {
            self.check_dialog_effects(
                scope.owner,
                binding_id.as_deref(),
                *blocking,
                dismissal_methods,
                &invs,
                scope.site,
            );
        }
        invs
    }

    fn effect_composition(
        &self,
        scope: &EffectScope<'_>,
        widget: &norn_ir::WidgetArtifactRef,
        page_id: &str,
        walk: &mut EffectWalk,
    ) -> Vec<EffectInvocation> {
        if walk.expansions >= MAX_COMPOSITION_EXPANSIONS {
            self.error(
                &scope.site.pointer,
                format!(
                    "widget composition exceeds maximum expansion limit of {MAX_COMPOSITION_EXPANSIONS}"
                ),
            );
            return Vec::new();
        }
        let Some(art) = scope
            .owner
            .dependencies
            .iter()
            .any(|d| dependency_matches(d, &widget.id, &widget.version, &ArtifactKind::Widget))
            .then(|| {
                self.find_visible_exact(
                    scope.owner,
                    &widget.id,
                    &widget.version,
                    &ArtifactKind::Widget,
                )
            })
            .flatten()
        else {
            return Vec::new();
        };
        let ArtifactPayload::Widget(payload) = &art.payload else {
            return Vec::new();
        };
        let Some(composed) = payload
            .ux
            .as_value()
            .and_then(|r| {
                serde_json::to_value(r)
                    .and_then(serde_json::from_value::<WidgetUx>)
                    .ok()
            })
            .filter(|u| exceeds_widget_node_depth(u).is_none())
        else {
            return Vec::new();
        };
        let Some(page) = composed.pages.iter().find(|p| p.page_id == page_id) else {
            return Vec::new();
        };
        let id = (
            art.artifact_id.clone(),
            art.version.clone(),
            page_id.to_owned(),
        );
        if !walk.stack.insert(id.clone()) {
            return Vec::new();
        }
        walk.expansions = walk.expansions.saturating_add(1);
        let mut scopes = scope.overrides.to_vec();
        scopes.push((scope.owner, scope.ux));
        let cs = scope.site.composed(page_id);
        let invs = self.effect_tree(
            &EffectScope {
                owner: art,
                ux: &composed,
                site: &cs,
                overrides: &scopes,
                record: scope.record,
            },
            &page.root,
            walk,
        );
        walk.stack.remove(&id);
        invs
    }

    fn effect_action_node(
        &self,
        scope: &EffectScope<'_>,
        node: &WidgetNode,
        placement_id: &str,
    ) -> Option<EffectInvocation> {
        let replacement = node.semantic_id.as_ref().and_then(|id| {
            scope.overrides.iter().find_map(|(so, su)| {
                su.overrides.iter().find_map(|ov| {
                    if ov.target_semantic_id == *id
                        && let WidgetOverrideValue::ActionPlacement { placement_id } = &ov.value
                    {
                        Some((*so, *su, placement_id.as_str()))
                    } else {
                        None
                    }
                })
            })
        });
        let (p_owner, p_ux, id) = replacement.unwrap_or((scope.owner, scope.ux, placement_id));
        let (idx, pl) = p_ux
            .action_placements
            .iter()
            .enumerate()
            .find(|(_, c)| c.placement_id == id)?;
        let anchor = (p_owner.artifact_id != self.owner.artifact_id
            || p_owner.version != self.owner.version)
            .then_some(scope.site.pointer.as_str());
        self.check_effect_handlers_at(
            &pl.handlers,
            &format!("/payload/ux/actionPlacements/{idx}/handlers"),
            false,
            anchor,
        );
        let root = self.effect_action(p_owner, p_ux, &pl.binding_id, &scope.site.pointer);
        if let Some(root) = root.as_ref() {
            self.check_transition_condition(
                root,
                p_ux,
                &pl.binding_id,
                pl.enabled_when.as_ref(),
                scope.record,
                scope.site,
            );
        }
        if pl.form_id.is_some() {
            if pl.retry {
                self.error(
                    &scope.site.pointer,
                    "UI law: a form opener cannot expose retry because it invokes no action",
                );
            }
            return None;
        }
        let mut inv =
            Self::effect_invocation(p_owner, p_ux, &pl.binding_id, root.as_ref()?, scope.site)?;
        if pl.retry && !inv.effects.contains(&ActionUiEffect::Idempotent) {
            self.error(
                &scope.site.pointer,
                format!(
                    "UI law: retry requires idempotent capability for action {:?}",
                    inv.action_id
                ),
            );
        }
        inv.effects.remove(&ActionUiEffect::Idempotent);
        subtract_confirmation(&mut inv.effects, &pl.confirmation);
        subtract_handlers(&mut inv, &pl.handlers, false);
        Some(inv)
    }

    fn effect_form_node(
        &self,
        owner: &ArtifactEnvelope,
        ux: &WidgetUx,
        form_id: &str,
        site: &EffectRenderSite,
        record: Option<&WidgetDataBinding>,
    ) -> Option<EffectInvocation> {
        let (idx, form) = ux
            .forms
            .iter()
            .enumerate()
            .find(|(_, c)| c.form_id == form_id)?;
        let anchor = (owner.artifact_id != self.owner.artifact_id
            || owner.version != self.owner.version)
            .then_some(site.pointer.as_str());
        self.check_effect_handlers_at(
            &form.submit.handlers,
            &format!("/payload/ux/forms/{idx}/submit/handlers"),
            false,
            anchor,
        );
        let root = self.effect_action(owner, ux, &form.submit_binding_id, &site.pointer)?;
        self.check_transition_condition(&root, ux, &form.submit_binding_id, None, record, site);
        let mut inv = Self::effect_invocation(owner, ux, &form.submit_binding_id, &root, site)?;
        inv.effects.remove(&ActionUiEffect::Idempotent);
        subtract_confirmation(&mut inv.effects, &form.submit.confirmation);
        subtract_handlers(&mut inv, &form.submit.handlers, false);
        Some(inv)
    }

    fn check_dialog_effects(
        &self,
        owner: &ArtifactEnvelope,
        binding_id: Option<&str>,
        blocking: bool,
        dismissal_methods: &[norn_ir::WidgetDismissalMethod],
        invs: &[EffectInvocation],
        site: &EffectRenderSite,
    ) {
        let ext: Vec<_> = invs
            .iter()
            .filter(|i| i.external_coverage != ExternalCoverage::Internal)
            .collect();
        if dismissal_methods.is_empty() {
            self.error(
                &site.member("component/dismissalMethods"),
                "UI law: every dialog requires at least one terminal dismissal method",
            );
        }
        if dismissal_methods.iter().collect::<BTreeSet<_>>().len() != dismissal_methods.len() {
            self.error(
                &site.member("component/dismissalMethods"),
                "UI law: dialog dismissal methods must be unique",
            );
        }
        if !ext.is_empty() && !blocking {
            self.error(
                &site.member("component/blocking"),
                "UI law: a dialog containing an external invocation must be blocking",
            );
        }
        if blocking {
            let mismatch = ext.is_empty()
                || ext.iter().any(|i| {
                    binding_id != Some(i.binding_id.as_str())
                        || i.owner_id != owner.artifact_id
                        || i.owner_version != owner.version
                })
                || ext.first().is_some_and(|first| {
                    ext.iter().any(|i| {
                        i.action_id != first.action_id || i.action_version != first.action_version
                    })
                });
            if mismatch {
                self.error(
                    &site.member("component/bindingId"),
                    "UI law: blocking dialog must bind its actual external descendant invocation; all external descendants must use that binding",
                );
            }
            if ext
                .iter()
                .any(|i| i.external_coverage == ExternalCoverage::Uncovered)
            {
                self.error(
                    &site.member("handlers"),
                    "UI law: blocking dialog requires its own or descendant complete outcome surface including unknown outcome",
                );
            }
        } else if binding_id.is_some() {
            self.error(
                &site.member("component/bindingId"),
                "UI law: only a blocking dialog may bind an external invocation",
            );
        }
    }

    pub(super) fn effect_action(
        &self,
        owner: &ArtifactEnvelope,
        ux: &WidgetUx,
        binding_id: &str,
        path: &str,
    ) -> Option<ActionRoot> {
        let b = ux
            .action_bindings
            .iter()
            .find(|b| b.binding_id == binding_id)?;
        if !owner
            .dependencies
            .iter()
            .any(|d| dependency_matches(d, &b.action.id, &b.action.version, &ArtifactKind::Action))
        {
            self.error(
                path,
                "UI law: invocation requires an exact required ActionIR dependency",
            );
            return None;
        }
        let art = self.find_visible_exact(
            owner,
            &b.action.id,
            &b.action.version,
            &ArtifactKind::Action,
        )?;
        let ArtifactPayload::Action(payload) = &art.payload else {
            return None;
        };
        let cached = self
            .validated_actions
            .borrow_mut()
            .entry(action_cache_key(art))
            .or_insert_with(|| {
                serde_json::to_value(payload.to_json_value())
                    .and_then(serde_json::from_value::<ActionRoot>)
                    .ok()
                    .filter(|_| crate::validate_artifact(art).is_ok())
            })
            .clone();
        if cached.is_none() {
            self.error(
                path,
                format!(
                    "UI law: referenced ActionIR {:?} is malformed; effect admission fails closed",
                    b.action.id
                ),
            );
        }
        cached
    }

    fn effect_invocation(
        owner: &ArtifactEnvelope,
        ux: &WidgetUx,
        binding_id: &str,
        root: &ActionRoot,
        site: &EffectRenderSite,
    ) -> Option<EffectInvocation> {
        let b = ux
            .action_bindings
            .iter()
            .find(|b| b.binding_id == binding_id)?;
        let effects = root.effective_ui_effects();
        Some(EffectInvocation {
            action_id: b.action.id.clone(),
            action_version: b.action.version.clone(),
            binding_id: binding_id.to_owned(),
            path: site.path.clone(),
            pointer: site.pointer.clone(),
            owner_id: owner.artifact_id.clone(),
            owner_version: owner.version.clone(),
            external_coverage: if effects.contains(&ActionUiEffect::External) {
                ExternalCoverage::Uncovered
            } else {
                ExternalCoverage::Internal
            },
            currencies: effects
                .iter()
                .filter_map(|e| {
                    if let ActionUiEffect::Money { currency_ref } = e {
                        Some(currency_ref.clone())
                    } else {
                        None
                    }
                })
                .collect(),
            effects,
        })
    }

    fn check_transition_condition(
        &self,
        root: &ActionRoot,
        ux: &WidgetUx,
        binding_id: &str,
        authored: Option<&WidgetCondition>,
        record: Option<&WidgetDataBinding>,
        site: &EffectRenderSite,
    ) {
        let Some(ActionEffectProgram::FireTransition {
            object_id_field, ..
        }) = root.effect_program.as_ref()
        else {
            return;
        };
        let ab = ux
            .action_bindings
            .iter()
            .find(|b| b.binding_id == binding_id);
        let Some(binding) = ab
            .and_then(|b| b.inputs.record_binding_id.as_deref())
            .and_then(|id| ux.data_bindings.iter().find(|b| b.binding_id == id))
        else {
            self.error(
                &site.pointer,
                "UI law: lifecycle transition requires an explicit record binding at its invocation",
            );
            return;
        };
        if record != Some(binding) {
            self.error(
                &site.pointer,
                "UI law: lifecycle transition record binding must match the actual record surface",
            );
            return;
        }
        let Some(Ok(object)) = self.catalog.object_type(&binding.object.id) else {
            self.error(
                &site.pointer,
                "UI law: lifecycle transition record object is unavailable",
            );
            return;
        };
        match generated_transition_enabled_when(root, object, &binding.binding_id) {
            Ok(Some(generated))
                if authored.is_some_and(|c| {
                    c.expression != generated.expression || c.inputs != generated.inputs
                }) =>
            {
                self.error(
                    &site.pointer,
                    "UI law: phase 1 lifecycle enabledWhen must exactly match generated source condition and inputs; extra predicates are unsupported",
                );
            }
            Err(e) => self.error(
                &site.pointer,
                format!("UI law: cannot generate lifecycle enabledWhen: {e}"),
            ),
            Ok(Some(_) | None) => {}
        }
        let mapping = ab.and_then(|b| b.input_mapping.get(object_id_field));
        if mapping.is_some_and(|e| norn_ir::direct_input_column(e) == Some("recordKey")) {
            return;
        }
        if mapping.is_some_and(|e| {
            matches!(
                crate::ui_core::direct_input_path(e).as_deref(),
                Some(["context", ..])
            )
        }) {
            self.error(
                &site.pointer,
                "UI law: runtime-key context parameters are not supported for transitions yet",
            );
        } else {
            self.error(
                &site.pointer,
                "UI law: lifecycle transition objectIdField must map directly from input.recordKey",
            );
        }
    }

    pub(super) fn check_generated_transition_condition(&self, binding_id: &str, path: &str) {
        let Some(root) = self.effect_action(self.owner, self.ux, binding_id, path) else {
            return;
        };
        let Some(ActionEffectProgram::FireTransition { .. }) = root.effect_program else {
            return;
        };
        let Some(rid) = self
            .action_bindings
            .get(binding_id)
            .and_then(|b| b.inputs.record_binding_id.as_deref())
        else {
            return;
        };
        let Some(Ok(object)) = self
            .bindings
            .get(rid)
            .and_then(|d| self.catalog.object_type(&d.object.id))
        else {
            return;
        };
        match generated_transition_enabled_when(&root, object, rid) {
            Ok(Some(cond)) => self.check_condition(&cond, path),
            Err(e) => self.error(
                path,
                format!("UI law: cannot generate lifecycle enabledWhen: {e}"),
            ),
            Ok(None) => {}
        }
    }
}
