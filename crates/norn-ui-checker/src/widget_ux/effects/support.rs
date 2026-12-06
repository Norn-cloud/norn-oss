//! Support types and pure handler-subtraction helpers for widget UI effect laws.

use std::collections::BTreeSet;

use norn_ir::{ActionUiEffect, WidgetActionConfirmation, WidgetEffectHandler, WidgetOutcomeState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExternalCoverage {
    Internal,
    Uncovered,
    Covered,
}

/// Requirements and provenance of one actual invocation, never of a form opener.
pub(super) struct EffectInvocation {
    pub(super) action_id: String,
    pub(super) action_version: String,
    pub(super) binding_id: String,
    pub(super) path: String,
    pub(super) pointer: String,
    pub(super) owner_id: String,
    pub(super) owner_version: String,
    pub(super) effects: BTreeSet<ActionUiEffect>,
    pub(super) external_coverage: ExternalCoverage,
    pub(super) currencies: BTreeSet<String>,
}

impl EffectInvocation {
    pub(super) fn mark_unknown_covered(&mut self, handlers: &[WidgetEffectHandler]) {
        if self.external_coverage == ExternalCoverage::Uncovered
            && complete_unknown_surface(handlers, &self.currencies)
        {
            self.external_coverage = ExternalCoverage::Covered;
        }
    }
}

pub(super) fn valid_effect_ref(reference: &str) -> bool {
    !reference.is_empty()
        && !reference.chars().any(|character| {
            character.is_whitespace() || character.is_control() || matches!(character, '*' | '?')
        })
}

fn valid_typed_confirmation(confirmation: &WidgetActionConfirmation) -> bool {
    confirmation.strength == norn_ir::WidgetConfirmationStrength::Typed
        && confirmation
            .phrase
            .as_ref()
            .is_some_and(|phrase| !phrase.is_blank())
}

pub(super) fn subtract_confirmation(
    effects: &mut BTreeSet<ActionUiEffect>,
    confirmation: &WidgetActionConfirmation,
) {
    if valid_typed_confirmation(confirmation) {
        effects.remove(&ActionUiEffect::Irreversible);
        effects.remove(&ActionUiEffect::Destructive);
    } else if confirmation.strength == norn_ir::WidgetConfirmationStrength::Click {
        effects.remove(&ActionUiEffect::Destructive);
    }
}

pub(super) fn complete_unknown_surface(
    handlers: &[WidgetEffectHandler],
    currencies: &BTreeSet<String>,
) -> bool {
    handlers.iter().any(|handler| {
        matches!(handler, WidgetEffectHandler::OutcomeSurface { states, currency_refs } if complete_outcome_states(states) && currencies.iter().all(|currency| currency_refs.contains(currency)))
    })
}

pub(super) fn complete_outcome_states(states: &[WidgetOutcomeState]) -> bool {
    [
        WidgetOutcomeState::Success,
        WidgetOutcomeState::Failure,
        WidgetOutcomeState::UnknownOutcome,
    ]
    .iter()
    .all(|state| states.contains(state))
}

pub(super) fn subtract_handlers(
    invocation: &mut EffectInvocation,
    handlers: &[WidgetEffectHandler],
    shell: bool,
) {
    let effects = &mut invocation.effects;
    for handler in handlers {
        match handler {
            WidgetEffectHandler::ConfirmGuard { confirmation } if !shell => {
                subtract_confirmation(effects, confirmation);
            }
            WidgetEffectHandler::OutcomeSurface {
                states,
                currency_refs,
            } if !shell => {
                let complete = complete_outcome_states(states);
                let covers_currencies = invocation
                    .currencies
                    .iter()
                    .all(|currency| currency_refs.contains(currency));
                if complete && covers_currencies {
                    effects.remove(&ActionUiEffect::External);
                }
                if states.contains(&WidgetOutcomeState::Pending) {
                    effects.remove(&ActionUiEffect::Async);
                }
                if states.contains(&WidgetOutcomeState::UnknownOutcome) {
                    effects.remove(&ActionUiEffect::Error {
                        code: "OutcomeUnknown".to_owned(),
                    });
                }
                if covers_currencies
                    && (invocation.external_coverage == ExternalCoverage::Internal || complete)
                {
                    for currency_ref in &invocation.currencies {
                        effects.remove(&ActionUiEffect::Money {
                            currency_ref: currency_ref.clone(),
                        });
                    }
                }
            }
            WidgetEffectHandler::ErrorBanner { codes } => {
                for code in codes.iter().filter(|code| valid_effect_ref(code)) {
                    effects.remove(&ActionUiEffect::Error { code: code.clone() });
                }
            }
            WidgetEffectHandler::ResultSurface { codes } => {
                for code in codes.iter().filter(|code| valid_effect_ref(code)) {
                    effects.remove(&ActionUiEffect::Result { code: code.clone() });
                }
            }
            WidgetEffectHandler::ConfirmGuard { .. }
            | WidgetEffectHandler::OutcomeSurface { .. } => {}
        }
    }
}

pub(super) fn effect_label(effect: &ActionUiEffect) -> String {
    match effect {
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

pub(super) struct EffectRenderSite {
    pub(super) path: String,
    pub(super) pointer: String,
}

impl EffectRenderSite {
    pub(super) fn child(&self, index: usize) -> Self {
        Self {
            path: format!("{}/children/{index}", self.path),
            pointer: self.member(&format!("children/{index}")),
        }
    }

    pub(super) fn composed(&self, page: &str) -> Self {
        Self {
            path: format!("{}/composed/{page}/root", self.path),
            pointer: self.pointer.clone(),
        }
    }

    pub(super) fn member(&self, member: &str) -> String {
        if self.path == self.pointer {
            format!("{}/{member}", self.pointer)
        } else {
            self.pointer.clone()
        }
    }
}
