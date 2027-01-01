use crate::explore::Compiled;
use crate::explore::Step;
use crate::state::{McState, action_enabled, fire_action, law_violation};
use crate::trace::Property;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedStep {
    pub action: String,
    pub observed_after: Option<McState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConformanceVerdict {
    Conforming,
    UnknownAction {
        step_index: usize,
        action: String,
    },
    ActionDisabled {
        step_index: usize,
        action: String,
    },
    StepFault {
        step_index: usize,
        action: String,
        property: Property,
    },
    LawViolated {
        step_index: usize,
        property: Property,
    },
    StateDiverged {
        step_index: usize,
        action: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceReport {
    pub steps_checked: usize,
    pub verdict: ConformanceVerdict,
}

pub(crate) fn check_production_trace(
    compiled: &Compiled<'_>,
    initial: McState,
    events: &[ObservedStep],
) -> ConformanceReport {
    if let Some(property) = law_violation(&compiled.laws, &initial) {
        return ConformanceReport {
            steps_checked: 0,
            verdict: ConformanceVerdict::LawViolated {
                step_index: 0,
                property,
            },
        };
    }
    let mut state = initial;
    let mut values = Vec::new();
    for (step_index, event) in events.iter().enumerate() {
        let Some(action) = compiled.steps.iter().find_map(|step| match step {
            Step::Action(act) if act.action.name == event.action => Some(act),
            Step::Action(_) | Step::Tick(_) | Step::Timer(_) => None,
        }) else {
            return ConformanceReport {
                steps_checked: step_index,
                verdict: ConformanceVerdict::UnknownAction {
                    step_index,
                    action: event.action.clone(),
                },
            };
        };
        let enabled = match action_enabled(action, &state) {
            Ok(flag) => flag,
            Err(property) => {
                return ConformanceReport {
                    steps_checked: step_index,
                    verdict: ConformanceVerdict::StepFault {
                        step_index,
                        action: event.action.clone(),
                        property,
                    },
                };
            }
        };
        if !enabled {
            return ConformanceReport {
                steps_checked: step_index,
                verdict: ConformanceVerdict::ActionDisabled {
                    step_index,
                    action: event.action.clone(),
                },
            };
        }
        let next = match fire_action(action, &state, &mut values) {
            Ok(after) => after,
            Err(property) => {
                return ConformanceReport {
                    steps_checked: step_index,
                    verdict: ConformanceVerdict::StepFault {
                        step_index,
                        action: event.action.clone(),
                        property,
                    },
                };
            }
        };
        if let Some(property) = law_violation(&compiled.laws, &next) {
            return ConformanceReport {
                steps_checked: step_index.saturating_add(1),
                verdict: ConformanceVerdict::LawViolated {
                    step_index: step_index.saturating_add(1),
                    property,
                },
            };
        }
        if let Some(expected) = &event.observed_after
            && *expected != next
        {
            return ConformanceReport {
                steps_checked: step_index.saturating_add(1),
                verdict: ConformanceVerdict::StateDiverged {
                    step_index,
                    action: event.action.clone(),
                },
            };
        }
        state = next;
    }
    ConformanceReport {
        steps_checked: events.len(),
        verdict: ConformanceVerdict::Conforming,
    }
}
