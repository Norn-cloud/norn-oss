use hegel::TestCase;

use super::{PackDstStep, TargetSpec};
use crate::draw;

pub(super) fn dst_sequence(
    tc: &TestCase,
    targets: &[TargetSpec<'_>],
    entities_per_type: u8,
    max_steps: usize,
) -> Vec<PackDstStep> {
    let type_count = targets.len();
    let max_transitions = targets
        .iter()
        .map(|spec| spec.lifecycle.transitions.len())
        .max()
        .unwrap_or(1)
        .max(1);
    let slots = entities_per_type.max(1);
    let last_slot = slots.saturating_sub(1);
    let entity = |tc: &TestCase| (draw::below(tc, type_count), draw::int(tc, 0, last_slot));
    let nonce = |tc: &TestCase| draw::int(tc, 1_u64, 9_999);
    draw::many(tc, 1, max_steps.max(1), |tc| {
        match draw::pick(tc, &[3, 5, 3, 1, 1]) {
            0 => {
                let (type_idx, slot) = entity(tc);
                PackDstStep::Create {
                    type_idx,
                    slot,
                    nonce: nonce(tc),
                }
            }
            1 => {
                let (type_idx, slot) = entity(tc);
                PackDstStep::FireTransition {
                    type_idx,
                    slot,
                    transition_idx: draw::below(tc, max_transitions),
                    nonce: nonce(tc),
                }
            }
            2 => {
                let (type_idx, slot) = entity(tc);
                PackDstStep::MutateNonLifecycle {
                    type_idx,
                    slot,
                    nonce: nonce(tc),
                }
            }
            3 => PackDstStep::AdvanceClock {
                delta_millis: draw::int(tc, 1_000_u64, 86_399_999),
            },
            _ => PackDstStep::CleanReopen,
        }
    })
}
