use norn_ir::v2::claims::ClaimDelta;
use norn_ir::{ObjectTypeName, TraceContext};

use super::types::ActionCallRecord;
use super::v2_claims::claim_delta_digest;
use super::v2_commit::replay_core::{
    CallRequest, ClaimDeltaShape, ComputedDigest, GeneratedCall, NamedCall, ReplaySlot, StoredCall,
    V2ReplayDecision, classify_replay_slot, decide_v2_replay,
};
use super::v2_commit::{call_identity, trace_identity};
use crate::cell_host::{FactKey, FactState, JsonObject};

pub(super) enum Recorded {
    Empty,
    Unreadable,
    Record(ActionCallRecord),
}

pub(super) fn recorded_call(state: &FactState) -> Recorded {
    match classify_replay_slot(state.version.0, state.exists()) {
        ReplaySlot::Empty => Recorded::Empty,
        ReplaySlot::Unreadable => Recorded::Unreadable,
        ReplaySlot::Present => state
            .values
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map_or(Recorded::Unreadable, Recorded::Record),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Asked<'a> {
    Named {
        record: &'a ActionCallRecord,
        delta: &'a ClaimDelta,
        earlier: Option<&'a norn_ir::function::Digest>,
    },
    Generated {
        action_id: &'a str,
        trigger_type: &'a ObjectTypeName,
        fixed_trigger: Option<&'a FactKey>,
        actor: &'a str,
        trace: Option<&'a TraceContext>,
        input: &'a JsonObject,
    },
}

impl Asked<'_> {
    const fn input(&self) -> &JsonObject {
        match self {
            Self::Named { record, .. } => &record.input,
            Self::Generated { input, .. } => input,
        }
    }
}

fn exact_text(input: &JsonObject) -> Option<String> {
    let bytes = norn_ir::canonical::canonical_json_exact_of(input).ok()?;
    String::from_utf8(bytes).ok()
}

pub(super) fn decide(state: &FactState, asked: &Asked<'_>) -> V2ReplayDecision<ActionCallRecord> {
    let recorded = recorded_call(state);
    let texts;
    let stored = match &recorded {
        Recorded::Empty => StoredCall::Empty,
        Recorded::Unreadable => StoredCall::Unreadable,
        Recorded::Record(record) => {
            texts = (exact_text(&record.input), exact_text(asked.input()));
            match &texts {
                (Some(kept), Some(incoming)) => StoredCall::Present {
                    record,
                    identity: call_identity(record),
                    effect_kind: record.effect_kind(),
                    payloads: (kept, incoming),
                },
                (None, _) | (_, None) => StoredCall::Unreadable,
            }
        }
    };
    let digest;
    let request = match *asked {
        Asked::Named {
            record,
            delta,
            earlier,
        } => {
            digest = claim_delta_digest(delta).ok();
            CallRequest::Named(NamedCall {
                identity: call_identity(record),
                computed: match &digest {
                    Some(digest) => ComputedDigest::Digest(digest.as_str()),
                    None => ComputedDigest::Unavailable,
                },
                delta: ClaimDeltaShape {
                    consume: delta.consume.len(),
                    produce: delta.produce.len(),
                    pin: delta.pin.len(),
                },
                earlier: earlier.map(norn_ir::function::Digest::as_str),
            })
        }
        Asked::Generated {
            action_id,
            trigger_type,
            fixed_trigger,
            actor,
            trace,
            input: _,
        } => CallRequest::Generated(GeneratedCall {
            action_id,
            object_type: trigger_type.as_str(),
            fixed_object: fixed_trigger.map(|key| (key.object_type.as_str(), key.key.as_str())),
            actor,
            trace: trace.map(trace_identity),
        }),
    };
    match decide_v2_replay(&request, stored) {
        V2ReplayDecision::Fresh => V2ReplayDecision::Fresh,
        V2ReplayDecision::Replayed(record) => V2ReplayDecision::Replayed(record.clone()),
        V2ReplayDecision::ReplayMismatch => V2ReplayDecision::ReplayMismatch,
        V2ReplayDecision::DeltaDigestUnbound => V2ReplayDecision::DeltaDigestUnbound,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use norn_ir::RuntimeValue;
    use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
    use norn_testkit::assert_hegel;
    use norn_testkit::hegel::{TestCase, generators as gs};

    use super::{Asked, V2ReplayDecision, claim_delta_digest, decide, exact_text};
    use crate::action_commit::recorded_call;
    use crate::action_commit::types::{
        ActionCallRecord, CONFIDENTIAL_REFUSED_EFFECT, ClaimBinding, trace_identity,
    };
    use crate::cell_host::{FactKey, FactState, FactVersion, JsonObject};
    use crate::replay_decision::{
        GeneratedTarget, Recorded, ReplayDecision, decide_generated_replay, decide_replay,
    };

    fn pick<T: Clone + Send + Sync + std::fmt::Debug>(tc: &TestCase, choices: &[T]) -> T {
        tc.draw(gs::sampled_from(choices.to_vec()))
    }

    fn value(tc: &TestCase, depth: usize) -> RuntimeValue {
        let shape = tc.draw(gs::integers::<u8>().max_value(if depth == 0 { 3 } else { 5 }));
        match shape {
            0 => RuntimeValue::Null,
            1 => RuntimeValue::Bool(tc.draw(gs::booleans())),
            2 => {
                let number = pick(
                    tc,
                    &[
                        "0",
                        "-0",
                        "0.0",
                        "-0.00",
                        "1",
                        "1.0",
                        "1.00",
                        "10",
                        "0.1",
                        "0.10",
                        "-1",
                        "-1.0",
                        "79228162514264337593543950335",
                        "0.0000000000000000000000000001",
                    ],
                );
                RuntimeValue::from_json_text(number).unwrap()
            }
            3 => RuntimeValue::String(text(tc)),
            4 => {
                let count = tc.draw(gs::integers::<usize>().max_value(2));
                RuntimeValue::Array((0..count).map(|_| value(tc, depth - 1)).collect())
            }
            _ => RuntimeValue::Object(object(tc, depth - 1)),
        }
    }

    fn text(tc: &TestCase) -> String {
        pick(
            tc,
            &[
                "",
                "a",
                "b",
                "1",
                "\u{e9}",
                "e\u{301}",
                "\u{1f600}",
                "\"\\\n",
                "\u{212b}",
                "\u{c5}",
            ],
        )
        .to_owned()
    }

    fn object(tc: &TestCase, depth: usize) -> JsonObject {
        let count = tc.draw(gs::integers::<usize>().max_value(2));
        (0..count).map(|_| (text(tc), value(tc, depth))).collect()
    }

    fn delta(tc: &TestCase) -> ClaimDelta {
        let refs = |tc: &TestCase| -> BTreeSet<ClaimRef> {
            let count = tc.draw(gs::integers::<usize>().max_value(1));
            (0..count)
                .map(|_| ClaimRef {
                    object_type: norn_ir::ObjectTypeName(pick(tc, &["t.A", "t.B"]).to_owned()),
                    object_id: pick(tc, &["x", "y"]).to_owned(),
                })
                .collect()
        };
        ClaimDelta {
            consume: refs(tc),
            produce: refs(tc),
            pin: refs(tc),
        }
    }

    fn binding(delta: &ClaimDelta) -> ClaimBinding {
        if *delta == ClaimDelta::default() {
            ClaimBinding::Unclaimed
        } else {
            ClaimBinding::Delta(claim_delta_digest(delta).unwrap())
        }
    }

    fn record(tc: &TestCase, delta: &ClaimDelta) -> ActionCallRecord {
        let mut record: ActionCallRecord = serde_json::from_str(
            r#"{"actionId":"t.pay","object":{"objectType":"t.A","key":"x"},"input":{},
            "actor":"one","turn":"turn","transition":"pay","from":"","to":""}"#,
        )
        .unwrap();
        record.input = object(tc, 2);
        record.claim_binding = binding(delta);
        record.attribution.effect_kind = Some("v2".to_owned());
        change(tc, &mut record);
        record
    }

    fn change(tc: &TestCase, record: &mut ActionCallRecord) {
        match tc.draw(gs::integers::<u8>().max_value(16)) {
            0 => record.action_id = "t.refund".to_owned(),
            1 => record.object = FactKey::new("t.B", "x"),
            2 => record.object = FactKey::new("t.A", "y"),
            3 => record.actor = "two".to_owned(),
            4 => record.attribution.rule_binding = Some(text(tc)),
            5 => {
                record.trace = Some(norn_ir::TraceContext {
                    trace_id: serde_json::from_value(serde_json::json!(pick(
                        tc,
                        &[
                            "4bf92f3577b34da6a3ce929d0e0e4736",
                            "0af7651916cd43dd8448eb211c80319c"
                        ]
                    )))
                    .unwrap(),
                    intent_ref: tc.draw(gs::optional(gs::sampled_from(vec![
                        "i".to_owned(),
                        "j".to_owned(),
                    ]))),
                    session_digest: tc
                        .draw(gs::booleans())
                        .then(|| claim_delta_digest(&delta(tc)).unwrap()),
                });
            }
            6 => record.input = object(tc, 2),
            7 => record.claim_binding = binding(&delta(tc)),
            8 => {
                record.attribution.effect_kind = pick(
                    tc,
                    &[
                        None,
                        Some("v2".to_owned()),
                        Some(CONFIDENTIAL_REFUSED_EFFECT.to_owned()),
                    ],
                );
            }
            9 => record.turn = "later".to_owned(),
            10 => record.transition = "refused:t.no".to_owned(),
            11 => record.effective_input = Some(object(tc, 1)),
            12 => record.from = "open".to_owned(),
            _ => {}
        }
    }

    fn slot(tc: &TestCase, record: &ActionCallRecord) -> FactState {
        let version = FactVersion(tc.draw(gs::integers::<u64>().max_value(2)));
        let mut values = record.to_values();
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0 => {
                return FactState {
                    version,
                    values: None,
                };
            }
            1 => return FactState::default(),
            2 => {
                values.remove("object");
            }
            _ => {}
        }
        FactState {
            version,
            values: Some(values),
        }
    }

    fn agrees(
        old: &ReplayDecision<&ActionCallRecord>,
        new: &V2ReplayDecision<ActionCallRecord>,
    ) -> bool {
        match (old, new) {
            (ReplayDecision::Fresh, V2ReplayDecision::Fresh)
            | (ReplayDecision::Conflict, V2ReplayDecision::ReplayMismatch) => true,
            (ReplayDecision::Replay(kept), V2ReplayDecision::Replayed(found)) => *kept == found,
            _ => false,
        }
    }

    #[test]
    fn the_checked_decision_answers_a_named_call_as_before() {
        assert_hegel(4096, |tc| {
            let current = delta(&tc);
            let kept = record(&tc, &current);
            let state = slot(&tc, &kept);
            let mut asked = kept.clone();
            asked.claim_binding = binding(&current);
            change(&tc, &mut asked);
            asked.claim_binding = binding(&current);
            let earlier = tc
                .draw(gs::booleans())
                .then(|| claim_delta_digest(&delta(&tc)).unwrap());
            let stored = recorded_call(&state);
            let candidate = match &stored {
                Recorded::Empty => Recorded::Empty,
                Recorded::Unreadable => Recorded::Unreadable,
                Recorded::Record(found) => {
                    Recorded::Record((found, found.call_identity(), found.input == asked.input))
                }
            };
            let old = decide_replay(
                candidate,
                &asked.call_identity(),
                earlier.as_ref().map(norn_ir::function::Digest::as_str),
            );
            let new = decide(
                &state,
                &Asked::Named {
                    record: &asked,
                    delta: &current,
                    earlier: earlier.as_ref(),
                },
            );
            assert!(agrees(&old, &new), "{kept:?} {asked:?} {new:?}");
        });
    }

    #[test]
    fn the_checked_decision_answers_a_generated_call_as_before() {
        assert_hegel(4096, |tc| {
            let kept = record(&tc, &delta(&tc));
            let state = slot(&tc, &kept);
            let mut asked = kept.clone();
            change(&tc, &mut asked);
            let fixed = tc.draw(gs::booleans()).then(|| asked.object.clone());
            let stored = recorded_call(&state);
            let candidate = match &stored {
                Recorded::Empty => Recorded::Empty,
                Recorded::Unreadable => Recorded::Unreadable,
                Recorded::Record(found) => {
                    Recorded::Record((found, found.generated_call(), found.input == asked.input))
                }
            };
            let old = decide_generated_replay(
                candidate,
                &GeneratedTarget {
                    action: &asked.action_id,
                    trigger_type: asked.object.object_type.as_str(),
                    fixed_trigger: fixed
                        .as_ref()
                        .map(|key| (key.object_type.as_str(), key.key.as_str())),
                    actor: &asked.actor,
                    trace: trace_identity(asked.trace.as_ref()),
                },
            );
            let new = decide(
                &state,
                &Asked::Generated {
                    action_id: &asked.action_id,
                    trigger_type: &asked.object.object_type,
                    fixed_trigger: fixed.as_ref(),
                    actor: &asked.actor,
                    trace: asked.trace.as_ref(),
                    input: &asked.input,
                },
            );
            assert!(agrees(&old, &new), "{kept:?} {asked:?} {new:?}");
        });
    }

    #[test]
    fn equal_inputs_are_exactly_the_inputs_with_equal_text() {
        assert_hegel(8192, |tc| {
            let left = object(&tc, 3);
            let right = if tc.draw(gs::booleans()) {
                object(&tc, 3)
            } else {
                left.clone()
            };
            let (a, b) = (exact_text(&left).unwrap(), exact_text(&right).unwrap());
            assert_eq!(left == right, a == b, "{a} {b}");
        });
    }
}
