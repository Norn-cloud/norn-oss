#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-kernel/src/limits_core.rs"]
mod limits_core;
#[path = "../../crates/norn-core/src/scaled_quotient.rs"]
mod scaled_quotient;

use limits_core::{
    EngineWindow, ReleaseAdmission, ReleaseRejection, SliceMeterCore, StoredStamp,
    admit_engine_release, admit_release_spec, check_envelope_bound, envelope_bound_admits,
};
use scaled_quotient::{
    QuotientRefusal, Rounding, project, quantize, quantize_exact_integral, rounded_quotient,
    rounds_to,
};
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ExecutionBounds {
    pub(crate) fuel_limit: u64,
    pub(crate) max_slice_records: u32,
    pub(crate) max_slice_bytes: u64,
    pub(crate) max_slice_depth: u32,
    pub(crate) max_output_bytes: u64,
    pub(crate) max_events: u32,
    pub(crate) max_commands: u32,
    pub(crate) max_timers: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum BoundsRejection {
    InvalidEngineWindow,
    IncompatibleEngine(ReleaseRejection),
    LoosenedFuelLimit { runtime: u64, admitted: u64 },
    LoosenedSliceRecords { runtime: u32, admitted: u32 },
    LoosenedSliceBytes { runtime: u64, admitted: u64 },
    LoosenedSliceDepth { runtime: u32, admitted: u32 },
    LoosenedOutputBytes { runtime: u64, admitted: u64 },
    LoosenedMaxEvents { runtime: u32, admitted: u32 },
    LoosenedMaxCommands { runtime: u32, admitted: u32 },
    LoosenedMaxTimers { runtime: u32, admitted: u32 },
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EnvelopeCountKind {
    Events,
    Commands,
    Timers,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EnvelopeCountCaps {
    pub(crate) max_events: u32,
    pub(crate) max_commands: u32,
    pub(crate) max_timers: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EnvelopeCounts {
    pub(crate) events: u32,
    pub(crate) commands: u32,
    pub(crate) timers: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EnvelopeCountRefusal {
    pub(crate) kind: EnvelopeCountKind,
    pub(crate) limit: u32,
    pub(crate) actual: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ExecutionStep {
    AdmitSlice {
        canonical_bytes: u64,
        depth: u32,
    },
    ExactQuotient {
        fuel_cost: u64,
        rounding: Rounding,
        numerator: i128,
        denominator: i128,
    },
    EmitEnvelope {
        serialized_bytes: u64,
        counts: EnvelopeCounts,
    },
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum StepOutcome {
    SliceAdmitted,
    Quotient(i128),
    EnvelopeEmitted,
    Refused,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ExecutionTurnState {
    admission: ReleaseAdmission,
    admitted_bounds: ExecutionBounds,
    runtime_bounds: ExecutionBounds,
    slice: SliceMeterCore,
    fuel_spent: u64,
    exhausted: bool,
    completed: bool,
}

verus! {
    spec fn bounds_no_looser_spec(
        runtime: ExecutionBounds,
        admitted: ExecutionBounds,
    ) -> bool {
        runtime.fuel_limit <= admitted.fuel_limit
            && runtime.max_slice_records <= admitted.max_slice_records
            && runtime.max_slice_bytes <= admitted.max_slice_bytes
            && runtime.max_slice_depth <= admitted.max_slice_depth
            && runtime.max_output_bytes <= admitted.max_output_bytes
            && runtime.max_events <= admitted.max_events
            && runtime.max_commands <= admitted.max_commands
            && runtime.max_timers <= admitted.max_timers
    }

    spec fn envelope_counts_admit(
        caps: EnvelopeCountCaps,
        counts: EnvelopeCounts,
    ) -> bool {
        counts.events <= caps.max_events
            && counts.commands <= caps.max_commands
            && counts.timers <= caps.max_timers
    }

    #[verifier::verify]
    fn check_bounds_not_loosened(
        runtime: ExecutionBounds,
        admitted: ExecutionBounds,
    ) -> (r: Result<(), BoundsRejection>)
        ensures
            (r is Ok) == bounds_no_looser_spec(runtime, admitted),
    {
        if runtime.fuel_limit > admitted.fuel_limit {
            return Err(BoundsRejection::LoosenedFuelLimit {
                runtime: runtime.fuel_limit,
                admitted: admitted.fuel_limit,
            });
        }
        if runtime.max_slice_records > admitted.max_slice_records {
            return Err(BoundsRejection::LoosenedSliceRecords {
                runtime: runtime.max_slice_records,
                admitted: admitted.max_slice_records,
            });
        }
        if runtime.max_slice_bytes > admitted.max_slice_bytes {
            return Err(BoundsRejection::LoosenedSliceBytes {
                runtime: runtime.max_slice_bytes,
                admitted: admitted.max_slice_bytes,
            });
        }
        if runtime.max_slice_depth > admitted.max_slice_depth {
            return Err(BoundsRejection::LoosenedSliceDepth {
                runtime: runtime.max_slice_depth,
                admitted: admitted.max_slice_depth,
            });
        }
        if runtime.max_output_bytes > admitted.max_output_bytes {
            return Err(BoundsRejection::LoosenedOutputBytes {
                runtime: runtime.max_output_bytes,
                admitted: admitted.max_output_bytes,
            });
        }
        if runtime.max_events > admitted.max_events {
            return Err(BoundsRejection::LoosenedMaxEvents {
                runtime: runtime.max_events,
                admitted: admitted.max_events,
            });
        }
        if runtime.max_commands > admitted.max_commands {
            return Err(BoundsRejection::LoosenedMaxCommands {
                runtime: runtime.max_commands,
                admitted: admitted.max_commands,
            });
        }
        if runtime.max_timers > admitted.max_timers {
            return Err(BoundsRejection::LoosenedMaxTimers {
                runtime: runtime.max_timers,
                admitted: admitted.max_timers,
            });
        }
        Ok(())
    }

    #[verifier::verify]
    fn admit_execution_bounds(
        stored: StoredStamp<'_>,
        engine: EngineWindow,
        runtime: ExecutionBounds,
        admitted: ExecutionBounds,
    ) -> (r: Result<ReleaseAdmission, BoundsRejection>)
        ensures
            (r is Ok) == ((admit_release_spec(stored, engine) is Ok)
                && bounds_no_looser_spec(runtime, admitted)),
            r matches Ok(admission) ==> Ok(admission) == admit_release_spec(stored, engine),
    {
        if engine.upgrades_from == 0_u32
            || engine.upgrades_from > engine.storage
            || engine.storage > engine.reads_through
        {
            return Err(BoundsRejection::InvalidEngineWindow);
        }
        let admission = match admit_engine_release(stored, engine) {
            Ok(admission) => admission,
            Err(reason) => return Err(BoundsRejection::IncompatibleEngine(reason)),
        };
        match check_bounds_not_loosened(runtime, admitted) {
            Ok(()) => Ok(admission),
            Err(reason) => Err(reason),
        }
    }

    #[verifier::verify]
    fn check_envelope_counts(
        caps: EnvelopeCountCaps,
        counts: EnvelopeCounts,
    ) -> (r: Result<(), EnvelopeCountRefusal>)
        ensures
            (r is Ok) == envelope_counts_admit(caps, counts),
            r matches Err(refused) ==> refused.actual > refused.limit,
    {
        if counts.events > caps.max_events {
            return Err(EnvelopeCountRefusal {
                kind: EnvelopeCountKind::Events,
                limit: caps.max_events,
                actual: counts.events,
            });
        }
        if counts.commands > caps.max_commands {
            return Err(EnvelopeCountRefusal {
                kind: EnvelopeCountKind::Commands,
                limit: caps.max_commands,
                actual: counts.commands,
            });
        }
        if counts.timers > caps.max_timers {
            return Err(EnvelopeCountRefusal {
                kind: EnvelopeCountKind::Timers,
                limit: caps.max_timers,
                actual: counts.timers,
            });
        }
        Ok(())
    }

    struct TurnProjection {
        records: u32,
        bytes: u64,
        fuel_spent: u64,
        exhausted: bool,
        completed: bool,
    }

    spec fn project_turn(state: ExecutionTurnState) -> TurnProjection {
        TurnProjection {
            records: state.slice.records,
            bytes: state.slice.bytes,
            fuel_spent: state.fuel_spent,
            exhausted: state.exhausted,
            completed: state.completed,
        }
    }

    spec fn turn_within_admitted_bounds(state: ExecutionTurnState) -> bool {
        &&& bounds_no_looser_spec(state.runtime_bounds, state.admitted_bounds)
        &&& state.slice.wf()
        &&& state.slice.max_records == state.runtime_bounds.max_slice_records
        &&& state.slice.max_bytes == state.runtime_bounds.max_slice_bytes
        &&& state.slice.max_depth == state.runtime_bounds.max_slice_depth
        &&& state.fuel_spent <= state.runtime_bounds.fuel_limit
        &&& (state.slice.refused is Some ==> state.exhausted)
        &&& !(state.exhausted && state.completed)
        &&& state.slice.records <= state.admitted_bounds.max_slice_records
        &&& state.slice.bytes <= state.admitted_bounds.max_slice_bytes
        &&& state.fuel_spent <= state.admitted_bounds.fuel_limit
    }

    spec fn runtime_envelope_caps(bounds: ExecutionBounds) -> EnvelopeCountCaps {
        EnvelopeCountCaps {
            max_events: bounds.max_events,
            max_commands: bounds.max_commands,
            max_timers: bounds.max_timers,
        }
    }

    spec fn step_permitted(state: ExecutionTurnState, step: ExecutionStep) -> bool {
        !state.exhausted && !state.completed && match step {
            ExecutionStep::AdmitSlice {
                canonical_bytes,
                depth,
            } => state.slice.admits(canonical_bytes, depth),
            ExecutionStep::ExactQuotient {
                fuel_cost,
                rounding,
                numerator,
                denominator,
            } => {
                fuel_cost > 0_u64
                    && state.fuel_spent as int + fuel_cost as int
                        <= state.runtime_bounds.fuel_limit as int
                    && quantize(rounding, numerator as int, denominator as int) is Some
            }
            ExecutionStep::EmitEnvelope {
                serialized_bytes,
                counts,
            } => {
                envelope_bound_admits(state.runtime_bounds.max_output_bytes, serialized_bytes)
                    && envelope_counts_admit(runtime_envelope_caps(state.runtime_bounds), counts)
            }
        }
    }

    spec fn step_respects_admitted_caps(state: ExecutionTurnState, step: ExecutionStep) -> bool {
        match step {
            ExecutionStep::AdmitSlice {
                canonical_bytes,
                depth,
            } => {
                depth <= state.admitted_bounds.max_slice_depth
                    && state.slice.records as int + 1
                        <= state.admitted_bounds.max_slice_records as int
                    && state.slice.bytes as int + canonical_bytes as int
                        <= state.admitted_bounds.max_slice_bytes as int
            }
            ExecutionStep::ExactQuotient {
                fuel_cost,
                rounding,
                numerator,
                denominator,
            } => {
                fuel_cost > 0_u64
                    && state.fuel_spent as int + fuel_cost as int
                        <= state.admitted_bounds.fuel_limit as int
                    && quantize(rounding, numerator as int, denominator as int) is Some
            }
            ExecutionStep::EmitEnvelope {
                serialized_bytes,
                counts,
            } => {
                serialized_bytes <= state.admitted_bounds.max_output_bytes
                    && counts.events <= state.admitted_bounds.max_events
                    && counts.commands <= state.admitted_bounds.max_commands
                    && counts.timers <= state.admitted_bounds.max_timers
            }
        }
    }

    spec fn step_projection(
        bounds: ExecutionBounds,
        proj: TurnProjection,
        step: ExecutionStep,
    ) -> (TurnProjection, StepOutcome) {
        if proj.exhausted || proj.completed {
            (proj, StepOutcome::Refused)
        } else {
            match step {
                ExecutionStep::AdmitSlice {
                    canonical_bytes,
                    depth,
                } => {
                    if depth <= bounds.max_slice_depth
                        && proj.records as int + 1 <= bounds.max_slice_records as int
                        && proj.bytes as int + canonical_bytes as int
                            <= bounds.max_slice_bytes as int
                    {
                        (
                            TurnProjection {
                                records: (proj.records as int + 1) as u32,
                                bytes: (proj.bytes as int + canonical_bytes as int) as u64,
                                ..proj
                            },
                            StepOutcome::SliceAdmitted,
                        )
                    } else {
                        (TurnProjection { exhausted: true, ..proj }, StepOutcome::Refused)
                    }
                }
                ExecutionStep::ExactQuotient {
                    fuel_cost,
                    rounding,
                    numerator,
                    denominator,
                } => {
                    if fuel_cost == 0_u64 {
                        (TurnProjection { exhausted: true, ..proj }, StepOutcome::Refused)
                    } else if proj.fuel_spent as int + fuel_cost as int > bounds.fuel_limit as int {
                        (
                            TurnProjection {
                                fuel_spent: bounds.fuel_limit,
                                exhausted: true,
                                ..proj
                            },
                            StepOutcome::Refused,
                        )
                    } else {
                        let charged = (proj.fuel_spent as int + fuel_cost as int) as u64;
                        match quantize(rounding, numerator as int, denominator as int) {
                            Some(q) => (
                                TurnProjection {
                                    fuel_spent: charged,
                                    ..proj
                                },
                                StepOutcome::Quotient(q as i128),
                            ),
                            None => (
                                TurnProjection {
                                    fuel_spent: charged,
                                    exhausted: true,
                                    ..proj
                                },
                                StepOutcome::Refused,
                            ),
                        }
                    }
                }
                ExecutionStep::EmitEnvelope {
                    serialized_bytes,
                    counts,
                } => {
                    if envelope_bound_admits(bounds.max_output_bytes, serialized_bytes)
                        && envelope_counts_admit(runtime_envelope_caps(bounds), counts)
                    {
                        (
                            TurnProjection { completed: true, ..proj },
                            StepOutcome::EnvelopeEmitted,
                        )
                    } else {
                        (TurnProjection { exhausted: true, ..proj }, StepOutcome::Refused)
                    }
                }
            }
        }
    }

    spec fn trace_projection(
        bounds: ExecutionBounds,
        initial: TurnProjection,
        steps: Seq<ExecutionStep>,
    ) -> (TurnProjection, nat)
        decreases steps.len(),
    {
        if steps.len() == 0 {
            (initial, 0nat)
        } else {
            let (prior, count) = trace_projection(bounds, initial, steps.drop_last());
            let (next, outcome) = step_projection(bounds, prior, steps.last());
            let next_count = if outcome != StepOutcome::Refused {
                count + 1nat
            } else {
                count
            };
            (next, next_count)
        }
    }

    spec fn opened_turn(
        admission: ReleaseAdmission,
        runtime: ExecutionBounds,
        admitted: ExecutionBounds,
    ) -> ExecutionTurnState {
        ExecutionTurnState {
            admission,
            admitted_bounds: admitted,
            runtime_bounds: runtime,
            slice: SliceMeterCore {
                max_records: runtime.max_slice_records,
                max_bytes: runtime.max_slice_bytes,
                max_depth: runtime.max_slice_depth,
                records: 0_u32,
                bytes: 0_u64,
                refused: None,
            },
            fuel_spent: 0_u64,
            exhausted: false,
            completed: false,
        }
    }

    #[verifier::verify]
    fn open_execution_turn(
        stored: StoredStamp<'_>,
        engine: EngineWindow,
        runtime: ExecutionBounds,
        admitted: ExecutionBounds,
    ) -> (result: Option<ExecutionTurnState>)
        ensures
            result.is_some() == ((admit_release_spec(stored, engine) is Ok)
                && bounds_no_looser_spec(runtime, admitted)),
            result matches Some(turn) ==> (
                turn_within_admitted_bounds(turn)
                    && !turn.exhausted
                    && !turn.completed
                    && turn.fuel_spent == 0_u64
                    && turn.slice.records == 0_u32
                    && turn.slice.bytes == 0_u64
                    && turn.runtime_bounds == runtime
                    && turn.admitted_bounds == admitted
                    && Ok(turn.admission) == admit_release_spec(stored, engine)
            ),
    {
        let admission = match admit_execution_bounds(stored, engine, runtime, admitted) {
            Ok(admission) => admission,
            Err(_) => return None,
        };
        let slice = SliceMeterCore::new(
            runtime.max_slice_records,
            runtime.max_slice_bytes,
            runtime.max_slice_depth,
        );
        Some(ExecutionTurnState {
            admission,
            admitted_bounds: admitted,
            runtime_bounds: runtime,
            slice,
            fuel_spent: 0_u64,
            exhausted: false,
            completed: false,
        })
    }

    #[verifier::verify]
    fn execute_turn_step(
        turn: &mut ExecutionTurnState,
        step: ExecutionStep,
    ) -> (outcome: StepOutcome)
        requires
            turn_within_admitted_bounds(*old(turn)),
        ensures
            turn_within_admitted_bounds(*final(turn)),
            final(turn).admission == old(turn).admission,
            final(turn).admitted_bounds == old(turn).admitted_bounds,
            final(turn).runtime_bounds == old(turn).runtime_bounds,
            (project_turn(*final(turn)), outcome)
                == step_projection(old(turn).runtime_bounds, project_turn(*old(turn)), step),
            (outcome != StepOutcome::Refused) == step_permitted(*old(turn), step),
            (outcome != StepOutcome::Refused) ==> step_respects_admitted_caps(*old(turn), step),
            (old(turn).exhausted || old(turn).completed) ==> (
                outcome == StepOutcome::Refused
                    && *final(turn) == *old(turn)
            ),
            (!old(turn).completed && outcome == StepOutcome::Refused) ==> final(turn).exhausted,
            old(turn).fuel_spent <= final(turn).fuel_spent,
            old(turn).slice.records <= final(turn).slice.records,
            old(turn).slice.bytes <= final(turn).slice.bytes,
            match step {
                ExecutionStep::ExactQuotient {
                    fuel_cost,
                    rounding,
                    numerator,
                    denominator,
                } => match outcome {
                    StepOutcome::Quotient(q) => {
                        fuel_cost > 0_u64
                            && rounds_to(rounding, numerator as int, denominator as int, q as int)
                            && Some(q as int)
                                == quantize(rounding, numerator as int, denominator as int)
                            && final(turn).fuel_spent as int
                                == old(turn).fuel_spent as int + fuel_cost as int
                    }
                    StepOutcome::Refused => true,
                    StepOutcome::SliceAdmitted | StepOutcome::EnvelopeEmitted => false,
                },
                ExecutionStep::AdmitSlice { .. } => {
                    outcome == StepOutcome::SliceAdmitted || outcome == StepOutcome::Refused
                }
                ExecutionStep::EmitEnvelope { .. } => {
                    (outcome == StepOutcome::EnvelopeEmitted && final(turn).completed)
                        || outcome == StepOutcome::Refused
                }
            },
    {
        if turn.exhausted || turn.completed {
            return StepOutcome::Refused;
        }
        match step {
            ExecutionStep::AdmitSlice {
                canonical_bytes,
                depth,
            } => match turn.slice.admit_record(canonical_bytes, depth) {
                Ok(()) => StepOutcome::SliceAdmitted,
                Err(_) => {
                    turn.exhausted = true;
                    StepOutcome::Refused
                }
            },
            ExecutionStep::ExactQuotient {
                fuel_cost,
                rounding,
                numerator,
                denominator,
            } => {
                if fuel_cost == 0_u64 {
                    turn.exhausted = true;
                    return StepOutcome::Refused;
                }
                let next_fuel = match turn.fuel_spent.checked_add(fuel_cost) {
                    Some(spent) if spent <= turn.runtime_bounds.fuel_limit => spent,
                    _ => {
                        turn.exhausted = true;
                        turn.fuel_spent = turn.runtime_bounds.fuel_limit;
                        return StepOutcome::Refused;
                    }
                };
                turn.fuel_spent = next_fuel;
                match rounded_quotient(rounding, numerator, denominator) {
                    Ok(value) => StepOutcome::Quotient(value),
                    Err(QuotientRefusal::ZeroDivisor)
                    | Err(QuotientRefusal::Overflow)
                    | Err(QuotientRefusal::Inexact) => {
                        turn.exhausted = true;
                        StepOutcome::Refused
                    }
                }
            }
            ExecutionStep::EmitEnvelope {
                serialized_bytes,
                counts,
            } => {
                match check_envelope_bound(turn.runtime_bounds.max_output_bytes, serialized_bytes) {
                    Ok(()) => {}
                    Err(_) => {
                        turn.exhausted = true;
                        return StepOutcome::Refused;
                    }
                }
                let caps = EnvelopeCountCaps {
                    max_events: turn.runtime_bounds.max_events,
                    max_commands: turn.runtime_bounds.max_commands,
                    max_timers: turn.runtime_bounds.max_timers,
                };
                match check_envelope_counts(caps, counts) {
                    Ok(()) => {}
                    Err(_) => {
                        turn.exhausted = true;
                        return StepOutcome::Refused;
                    }
                }
                turn.completed = true;
                StepOutcome::EnvelopeEmitted
            }
        }
    }

    #[verifier::verify]
    fn run_execution_trace(
        initial: ExecutionTurnState,
        steps: &[ExecutionStep],
    ) -> (result: (ExecutionTurnState, usize))
        requires
            turn_within_admitted_bounds(initial),
        ensures
            turn_within_admitted_bounds(result.0),
            result.0.admitted_bounds == initial.admitted_bounds,
            result.0.runtime_bounds == initial.runtime_bounds,
            (project_turn(result.0), result.1 as nat)
                == trace_projection(initial.runtime_bounds, project_turn(initial), steps@),
            result.0.fuel_spent <= initial.admitted_bounds.fuel_limit,
            result.0.slice.records <= initial.admitted_bounds.max_slice_records,
            result.0.slice.bytes <= initial.admitted_bounds.max_slice_bytes,
            result.1 <= steps@.len(),
            (initial.exhausted || initial.completed) ==> (
                result.1 == 0_usize
                    && result.0 == initial
            ),
    {
        if steps.len() == 0_usize {
            return (initial, 0_usize);
        }
        let mut current = initial;
        let mut i: usize = 0_usize;
        let mut admitted_steps: usize = 0_usize;
        proof {
            assert(steps@.take(0int).len() == 0);
        }
        while i < steps.len()
            invariant
                i <= steps@.len(),
                admitted_steps <= i,
                turn_within_admitted_bounds(current),
                current.admitted_bounds == initial.admitted_bounds,
                current.runtime_bounds == initial.runtime_bounds,
                (project_turn(current), admitted_steps as nat)
                    == trace_projection(
                        initial.runtime_bounds,
                        project_turn(initial),
                        steps@.take(i as int),
                    ),
                (initial.exhausted || initial.completed) ==> (
                    admitted_steps == 0_usize
                        && current == initial
                ),
            decreases steps@.len() - i,
        {
            let outcome = execute_turn_step(&mut current, steps[i]);
            match outcome {
                StepOutcome::Refused => {}
                StepOutcome::SliceAdmitted
                | StepOutcome::Quotient(_)
                | StepOutcome::EnvelopeEmitted => {
                    admitted_steps = admitted_steps + 1_usize;
                }
            }
            proof {
                let next_prefix = steps@.take(i as int + 1);
                assert(next_prefix.len() == i as int + 1);
                assert(next_prefix.drop_last() =~= steps@.take(i as int));
                assert(next_prefix.last() == steps@[i as int]);
            }
            i = i + 1_usize;
        }
        proof {
            assert(steps@.take(steps@.len() as int) =~= steps@);
        }
        (current, admitted_steps)
    }

    #[verifier::verify]
    proof fn tighter_runtime_refines_admitted_caps(
        state: ExecutionTurnState,
        step: ExecutionStep,
    )
        requires
            turn_within_admitted_bounds(state),
            step_permitted(state, step),
        ensures
            step_respects_admitted_caps(state, step),
    {
    }

    #[verifier::verify]
    proof fn exhaustion_is_sticky_across_all_steps(
        state: ExecutionTurnState,
        step: ExecutionStep,
    )
        requires
            state.exhausted || state.completed,
        ensures
            !step_permitted(state, step),
            step_projection(state.runtime_bounds, project_turn(state), step)
                == (project_turn(state), StepOutcome::Refused),
    {
    }

    #[verifier::verify]
    proof fn incompatible_release_never_opens_turn(
        stored: StoredStamp,
        engine: EngineWindow,
    )
        requires
            match stored {
                StoredStamp::Fresh => engine.upgrades_from == 0_u32
                    || engine.upgrades_from > engine.storage
                    || engine.storage > engine.reads_through,
                StoredStamp::Unstamped => engine.upgrades_from > 1_u32,
                StoredStamp::Stamped { format, storage } => format@ != "norn.cell.engine/1"@
                    || storage == 0_u32
                    || storage > engine.reads_through
                    || storage < engine.upgrades_from,
            },
        ensures
            admit_release_spec(stored, engine) is Err,
    {
    }

    spec fn v1_bounds() -> ExecutionBounds {
        ExecutionBounds {
            fuel_limit: 5_000_000_u64,
            max_slice_records: 1_000_u32,
            max_slice_bytes: 262_144_u64,
            max_slice_depth: 3_u32,
            max_output_bytes: 32_768_u64,
            max_events: 32_u32,
            max_commands: 32_u32,
            max_timers: 32_u32,
        }
    }

    spec fn tightened_bounds() -> ExecutionBounds {
        ExecutionBounds {
            fuel_limit: 100_u64,
            max_slice_records: 2_u32,
            max_slice_bytes: 512_u64,
            max_slice_depth: 1_u32,
            max_output_bytes: 1_024_u64,
            max_events: 4_u32,
            max_commands: 2_u32,
            max_timers: 1_u32,
        }
    }

    #[verifier::verify]
    proof fn witness_nominal_v14_turn(stamp_format: &str)
        requires
            stamp_format@ == "norn.cell.engine/1"@,
        ensures
            ({
                let engine = EngineWindow {
                    storage: 14_u32,
                    reads_through: 18_u32,
                    upgrades_from: 14_u32,
                };
                let stored = StoredStamp::Stamped {
                    format: stamp_format,
                    storage: 14_u32,
                };
                let bounds = v1_bounds();
                let turn = opened_turn(ReleaseAdmission::Current, bounds, bounds);
                let slice_step = ExecutionStep::AdmitSlice {
                    canonical_bytes: 256_u64,
                    depth: 2_u32,
                };
                let quotient_step = ExecutionStep::ExactQuotient {
                    fuel_cost: 50_u64,
                    rounding: Rounding::Refuse,
                    numerator: 10_i128,
                    denominator: 2_i128,
                };
                let env_step = ExecutionStep::EmitEnvelope {
                    serialized_bytes: 128_u64,
                    counts: EnvelopeCounts {
                        events: 2_u32,
                        commands: 1_u32,
                        timers: 0_u32,
                    },
                };
                let trace = seq![slice_step, quotient_step, env_step];
                let over_trace = seq![slice_step, quotient_step, env_step, env_step];
                let expected_done = TurnProjection {
                    records: 1_u32,
                    bytes: 256_u64,
                    fuel_spent: 50_u64,
                    exhausted: false,
                    completed: true,
                };
                &&& admit_release_spec(stored, engine) == Ok(ReleaseAdmission::Current)
                &&& bounds_no_looser_spec(bounds, bounds)
                &&& turn_within_admitted_bounds(turn)
                &&& step_permitted(turn, slice_step)
                &&& step_respects_admitted_caps(turn, slice_step)
                &&& trace_projection(bounds, project_turn(turn), trace) == (expected_done, 3nat)
                &&& trace_projection(bounds, project_turn(turn), over_trace)
                    == (expected_done, 3nat)
            }),
    {
        reveal_with_fuel(trace_projection, 5);
        quantize_exact_integral(Rounding::Refuse, 10int, 2int, 5int);
        let bounds = v1_bounds();
        let turn = opened_turn(ReleaseAdmission::Current, bounds, bounds);
        let p0 = project_turn(turn);
        let slice_step = ExecutionStep::AdmitSlice {
            canonical_bytes: 256_u64,
            depth: 2_u32,
        };
        let quotient_step = ExecutionStep::ExactQuotient {
            fuel_cost: 50_u64,
            rounding: Rounding::Refuse,
            numerator: 10_i128,
            denominator: 2_i128,
        };
        let env_step = ExecutionStep::EmitEnvelope {
            serialized_bytes: 128_u64,
            counts: EnvelopeCounts {
                events: 2_u32,
                commands: 1_u32,
                timers: 0_u32,
            },
        };
        let p1 = TurnProjection {
            records: 1_u32,
            bytes: 256_u64,
            fuel_spent: 0_u64,
            exhausted: false,
            completed: false,
        };
        let p2 = TurnProjection {
            records: 1_u32,
            bytes: 256_u64,
            fuel_spent: 50_u64,
            exhausted: false,
            completed: false,
        };
        let p3 = TurnProjection {
            records: 1_u32,
            bytes: 256_u64,
            fuel_spent: 50_u64,
            exhausted: false,
            completed: true,
        };
        let s1 = seq![slice_step];
        let s2 = seq![slice_step, quotient_step];
        let s3 = seq![slice_step, quotient_step, env_step];
        let s4 = seq![slice_step, quotient_step, env_step, env_step];
        assert(s1.drop_last() =~= Seq::empty());
        assert(s2.drop_last() =~= s1);
        assert(s3.drop_last() =~= s2);
        assert(s4.drop_last() =~= s3);
        assert(trace_projection(bounds, p0, Seq::empty()) == (p0, 0nat));
        assert(trace_projection(bounds, p0, s1) == (p1, 1nat));
        assert(trace_projection(bounds, p0, s2) == (p2, 2nat));
        assert(trace_projection(bounds, p0, s3) == (p3, 3nat));
        assert(trace_projection(bounds, p0, s4) == (p3, 3nat));
    }

    #[verifier::verify]
    proof fn witness_tightened_caps_and_exhaustion_refusal(stamp_format: &str)
        requires
            stamp_format@ == "norn.cell.engine/1"@,
        ensures
            ({
                let engine = EngineWindow {
                    storage: 14_u32,
                    reads_through: 18_u32,
                    upgrades_from: 14_u32,
                };
                let stored = StoredStamp::Stamped {
                    format: stamp_format,
                    storage: 14_u32,
                };
                let admitted = v1_bounds();
                let runtime = tightened_bounds();
                let turn = opened_turn(ReleaseAdmission::Current, runtime, admitted);
                let valid_slice = ExecutionStep::AdmitSlice {
                    canonical_bytes: 128_u64,
                    depth: 1_u32,
                };
                let over_fuel = ExecutionStep::ExactQuotient {
                    fuel_cost: 101_u64,
                    rounding: Rounding::TowardZero,
                    numerator: 7_i128,
                    denominator: 2_i128,
                };
                let trace = seq![valid_slice, over_fuel, valid_slice];
                let expected_refused = TurnProjection {
                    records: 1_u32,
                    bytes: 128_u64,
                    fuel_spent: 100_u64,
                    exhausted: true,
                    completed: false,
                };
                &&& admit_release_spec(stored, engine) == Ok(ReleaseAdmission::Current)
                &&& bounds_no_looser_spec(runtime, admitted)
                &&& turn_within_admitted_bounds(turn)
                &&& step_permitted(turn, valid_slice)
                &&& !step_permitted(turn, over_fuel)
                &&& trace_projection(runtime, project_turn(turn), trace)
                    == (expected_refused, 1nat)
            }),
    {
        reveal_with_fuel(trace_projection, 4);
        let admitted = v1_bounds();
        let runtime = tightened_bounds();
        let turn = opened_turn(ReleaseAdmission::Current, runtime, admitted);
        let p0 = project_turn(turn);
        let valid_slice = ExecutionStep::AdmitSlice {
            canonical_bytes: 128_u64,
            depth: 1_u32,
        };
        let over_fuel = ExecutionStep::ExactQuotient {
            fuel_cost: 101_u64,
            rounding: Rounding::TowardZero,
            numerator: 7_i128,
            denominator: 2_i128,
        };
        let p1 = TurnProjection {
            records: 1_u32,
            bytes: 128_u64,
            fuel_spent: 0_u64,
            exhausted: false,
            completed: false,
        };
        let p2 = TurnProjection {
            records: 1_u32,
            bytes: 128_u64,
            fuel_spent: 100_u64,
            exhausted: true,
            completed: false,
        };
        let s1 = seq![valid_slice];
        let s2 = seq![valid_slice, over_fuel];
        let s3 = seq![valid_slice, over_fuel, valid_slice];
        assert(s1.drop_last() =~= Seq::empty());
        assert(s2.drop_last() =~= s1);
        assert(s3.drop_last() =~= s2);
        assert(trace_projection(runtime, p0, Seq::empty()) == (p0, 0nat));
        assert(trace_projection(runtime, p0, s1) == (p1, 1nat));
        assert(trace_projection(runtime, p0, s2) == (p2, 1nat));
        assert(trace_projection(runtime, p0, s3) == (p2, 1nat));
    }

    #[verifier::verify]
    proof fn witness_compatible_upgrade_and_overflow_refusal(stamp_format: &str)
        requires
            stamp_format@ == "norn.cell.engine/1"@,
        ensures
            ({
                let engine = EngineWindow {
                    storage: 15_u32,
                    reads_through: 18_u32,
                    upgrades_from: 14_u32,
                };
                let stored = StoredStamp::Stamped {
                    format: stamp_format,
                    storage: 14_u32,
                };
                let max_fuel_bounds = ExecutionBounds {
                    fuel_limit: u64::MAX,
                    ..v1_bounds()
                };
                let base_turn = opened_turn(
                    ReleaseAdmission::Upgrade { from: 14_u32 },
                    max_fuel_bounds,
                    max_fuel_bounds,
                );
                let partial_turn = ExecutionTurnState {
                    fuel_spent: 10_u64,
                    ..base_turn
                };
                let overflow_fuel = ExecutionStep::ExactQuotient {
                    fuel_cost: u64::MAX,
                    rounding: Rounding::TowardZero,
                    numerator: 9_i128,
                    denominator: 3_i128,
                };
                let div_zero = ExecutionStep::ExactQuotient {
                    fuel_cost: 1_u64,
                    rounding: Rounding::TowardZero,
                    numerator: 9_i128,
                    denominator: 0_i128,
                };
                let zero_cost = ExecutionStep::ExactQuotient {
                    fuel_cost: 0_u64,
                    rounding: Rounding::TowardZero,
                    numerator: 9_i128,
                    denominator: 3_i128,
                };
                let zero_div_project = project(Err(QuotientRefusal::ZeroDivisor));
                &&& admit_release_spec(stored, engine)
                    == Ok(ReleaseAdmission::Upgrade { from: 14_u32 })
                &&& turn_within_admitted_bounds(partial_turn)
                &&& !step_permitted(partial_turn, overflow_fuel)
                &&& step_projection(max_fuel_bounds, project_turn(partial_turn), overflow_fuel)
                    == (
                        TurnProjection {
                            records: 0_u32,
                            bytes: 0_u64,
                            fuel_spent: u64::MAX,
                            exhausted: true,
                            completed: false,
                        },
                        StepOutcome::Refused,
                    )
                &&& !step_permitted(partial_turn, div_zero)
                &&& step_projection(max_fuel_bounds, project_turn(partial_turn), div_zero)
                    == (
                        TurnProjection {
                            records: 0_u32,
                            bytes: 0_u64,
                            fuel_spent: 11_u64,
                            exhausted: true,
                            completed: false,
                        },
                        StepOutcome::Refused,
                    )
                &&& !step_permitted(partial_turn, zero_cost)
                &&& step_projection(max_fuel_bounds, project_turn(partial_turn), zero_cost)
                    == (
                        TurnProjection {
                            records: 0_u32,
                            bytes: 0_u64,
                            fuel_spent: 10_u64,
                            exhausted: true,
                            completed: false,
                        },
                        StepOutcome::Refused,
                    )
                &&& zero_div_project is None
            }),
    {
    }
}
