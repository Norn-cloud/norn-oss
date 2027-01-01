use std::collections::BTreeMap;

use crate::explore::Compiled;
use crate::model::FieldValue;
use crate::state::{McState, law_violation};
use crate::trace::{Property, StepLabel};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedStep {
    pub label: StepLabel,
    pub input: BTreeMap<String, FieldValue>,
    pub observed_after: Option<McState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConformanceVerdict {
    Conforming,
    UnknownStep {
        step_index: usize,
        label: StepLabel,
    },
    UnsupportedInput {
        step_index: usize,
        label: StepLabel,
    },
    StepDisabled {
        step_index: usize,
        label: StepLabel,
    },
    StepFault {
        step_index: usize,
        label: StepLabel,
        property: Property,
    },
    LawViolated {
        step_index: usize,
        property: Property,
    },
    MissingObservedState {
        step_index: usize,
        label: StepLabel,
    },
    StateDiverged {
        step_index: usize,
        label: StepLabel,
    },
    LayoutViolation {
        step_index: usize,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceReport {
    pub steps_checked: usize,
    pub verdict: ConformanceVerdict,
}

fn apply_observed_step(
    compiled: &Compiled<'_>,
    state: &McState,
    event: &ObservedStep,
    step_index: usize,
    require_observed_after: bool,
    scratch: &mut Vec<FieldValue>,
) -> Result<McState, Box<ConformanceReport>> {
    if !event.input.is_empty() {
        return Err(Box::new(ConformanceReport {
            steps_checked: step_index,
            verdict: ConformanceVerdict::UnsupportedInput {
                step_index,
                label: event.label.clone(),
            },
        }));
    }
    let Some(step_id) = compiled.step_id(&event.label) else {
        return Err(Box::new(ConformanceReport {
            steps_checked: step_index,
            verdict: ConformanceVerdict::UnknownStep {
                step_index,
                label: event.label.clone(),
            },
        }));
    };
    let enabled = compiled.enabled(state, step_id).map_err(|property| {
        Box::new(ConformanceReport {
            steps_checked: step_index,
            verdict: ConformanceVerdict::StepFault {
                step_index,
                label: event.label.clone(),
                property,
            },
        })
    })?;
    if !enabled {
        return Err(Box::new(ConformanceReport {
            steps_checked: step_index,
            verdict: ConformanceVerdict::StepDisabled {
                step_index,
                label: event.label.clone(),
            },
        }));
    }
    let next = compiled
        .fire_with_scratch(state, step_id, scratch)
        .map_err(|property| {
            Box::new(ConformanceReport {
                steps_checked: step_index,
                verdict: ConformanceVerdict::StepFault {
                    step_index,
                    label: event.label.clone(),
                    property,
                },
            })
        })?;
    let checked = step_index.saturating_add(1);
    if let Err(err) = compiled.layout.encode(&next) {
        return Err(Box::new(ConformanceReport {
            steps_checked: checked,
            verdict: ConformanceVerdict::LayoutViolation {
                step_index: checked,
                detail: err.to_string(),
            },
        }));
    }
    if let Some(property) = law_violation(&compiled.laws, &next) {
        return Err(Box::new(ConformanceReport {
            steps_checked: checked,
            verdict: ConformanceVerdict::LawViolated {
                step_index: checked,
                property,
            },
        }));
    }
    match &event.observed_after {
        Some(expected) if *expected != next => Err(Box::new(ConformanceReport {
            steps_checked: checked,
            verdict: ConformanceVerdict::StateDiverged {
                step_index,
                label: event.label.clone(),
            },
        })),
        None if require_observed_after => Err(Box::new(ConformanceReport {
            steps_checked: checked,
            verdict: ConformanceVerdict::MissingObservedState {
                step_index,
                label: event.label.clone(),
            },
        })),
        Some(_) | None => Ok(next),
    }
}

pub(crate) fn check_production_trace(
    compiled: &Compiled<'_>,
    initial: McState,
    events: &[ObservedStep],
    require_observed_after: bool,
) -> ConformanceReport {
    if let Err(err) = compiled.layout.encode(&initial) {
        return ConformanceReport {
            steps_checked: 0,
            verdict: ConformanceVerdict::LayoutViolation {
                step_index: 0,
                detail: err.to_string(),
            },
        };
    }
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
    let mut scratch = Vec::new();
    for (step_index, event) in events.iter().enumerate() {
        match apply_observed_step(
            compiled,
            &state,
            event,
            step_index,
            require_observed_after,
            &mut scratch,
        ) {
            Ok(next) => state = next,
            Err(report) => return *report,
        }
    }
    ConformanceReport {
        steps_checked: events.len(),
        verdict: ConformanceVerdict::Conforming,
    }
}
