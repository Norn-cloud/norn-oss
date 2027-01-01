use std::path::Path;

use super::super::{fail, parse};
use super::{imports_shipped_module, required_imports, same_block, sources, top_fn};
use crate::Violation;

const RESOLVE: &str = "crates/norn-kernel/src/action_commit/resolve.rs";
const V2_EXEC: &str = "crates/norn-kernel/src/action_commit/v2_exec.rs";

const IMPORTS: &[(&str, &[&str])] = &[
    (
        "CallRequest",
        &["super", "super", "v2_commit", "replay_core", "CallRequest"],
    ),
    (
        "GeneratedCall",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "GeneratedCall",
        ],
    ),
    (
        "NamedCall",
        &["super", "super", "v2_commit", "replay_core", "NamedCall"],
    ),
    (
        "ReplaySlot",
        &["super", "super", "v2_commit", "replay_core", "ReplaySlot"],
    ),
    (
        "StoredCall",
        &["super", "super", "v2_commit", "replay_core", "StoredCall"],
    ),
    (
        "V2ReplayDecision",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "V2ReplayDecision",
        ],
    ),
    (
        "classify_replay_slot",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "classify_replay_slot",
        ],
    ),
    (
        "decide_v2_replay",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "decide_v2_replay",
        ],
    ),
    ("V2Stop", &["super", "super", "v2_commit", "V2Stop"]),
    (
        "call_identity",
        &["super", "super", "v2_commit", "call_identity"],
    ),
    (
        "delta_claim",
        &["super", "super", "v2_commit", "delta_claim"],
    ),
    (
        "trace_identity",
        &["super", "super", "v2_commit", "trace_identity"],
    ),
    (
        "claim_delta_digest",
        &["super", "super", "v2_claims", "claim_delta_digest"],
    ),
    (
        "ActionCallRecord",
        &["super", "super", "types", "ActionCallRecord"],
    ),
    (
        "ACTION_CALL_TYPE",
        &["super", "super", "types", "ACTION_CALL_TYPE"],
    ),
    ("FactVersion", &["crate", "cell_host", "FactVersion"]),
];

const FUNCTIONS: &[(&str, &[&str], &str)] = &[
    (
        "recorded_call",
        &["state"],
        r"{
    match classify_replay_slot(state.version.0, state.exists()) {
        ReplaySlot::Empty => Recorded::Empty,
        ReplaySlot::Unreadable => Recorded::Unreadable,
        ReplaySlot::Present => state
            .values
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map_or(Recorded::Unreadable, |record| {
                Recorded::Record(Box::new(record))
            }),
    }
}",
    ),
    (
        "exact_text",
        &["input"],
        r"{
    let bytes = norn_ir::canonical::canonical_json_exact_of(input).ok()?;
    String::from_utf8(bytes).ok()
}",
    ),
    (
        "decide",
        &["state", "asked"],
        r"{
    let recorded = recorded_call(state);
    let texts;
    let stored = match &recorded {
        Recorded::Empty => StoredCall::Empty,
        Recorded::Unreadable => StoredCall::Unreadable,
        Recorded::Record(record) => {
            texts = (exact_text(&record.input), exact_text(asked.input()));
            match &texts {
                (Some(kept), Some(incoming)) => StoredCall::Present {
                    record: record.as_ref(),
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
            let (computed, delta) = delta_claim(delta, digest.as_ref());
            CallRequest::Named(NamedCall {
                identity: call_identity(record),
                computed,
                delta,
                earlier: earlier.map(norn_ir::function::Digest::as_str),
            })
        }
        Asked::Generated {
            action_id,
            trigger_type,
            fixed_trigger,
            actor,
            trace,
            ..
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
}",
    ),
];

const METHODS: &[(&str, &str, &str, &str)] = &[
    (
        "CallSlot",
        "of",
        "action_id: &str, idempotency_key: &str",
        r#"{
    Self {
        action_id: action_id.to_owned(),
        key: FactKey::new(ACTION_CALL_TYPE, format!("{action_id}/{idempotency_key}")),
    }
}"#,
    ),
    (
        "CallSlot",
        "read",
        "&self, attempt: Attempt<'id>, host: &H",
        r"{
    let state = host.load(&self.key).map_err(V2Stop::Host)?;
    if matches!(recorded_call(&state), Recorded::Unreadable) {
        return Err(V2Stop::ReplayMismatch);
    }
    Ok(ReadSlot {
        slot: self,
        state,
        attempt,
    })
}",
    ),
    (
        "ReadSlot",
        "resolve",
        "self, host: &H, record: &ActionCallRecord, delta: &ClaimDelta",
        r"{
    if !host.supports_v2_commit() {
        return Err(V2Stop::Unwired);
    }
    let asked = Asked::Named {
        record,
        delta,
        earlier: None,
    };
    match decide(&self.state, &asked) {
        V2ReplayDecision::Fresh => Ok(self.slot.vacant(self.attempt, Form::Named)),
        V2ReplayDecision::Replayed(_) => Err(V2Stop::Replayed),
        V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),
        V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
    }
}",
    ),
    (
        "VacantSlot",
        "first_write",
        "&self, record: &ActionCallRecord",
        r"{
    FactWrite {
        key: self.slot.key.clone(),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: record.to_values(),
        },
    }
}",
    ),
];

fn valid_resolver(file: &syn::File) -> bool {
    required_imports(file, IMPORTS)
        && FUNCTIONS.iter().all(|&(name, params, body)| {
            top_fn(file, name, params).is_some_and(|block| same_block(block, body))
        })
        && METHODS.iter().all(|&(owner, name, params, body)| {
            sources::method(file, owner, None, name, params)
                .is_some_and(|block| same_block(block, body))
        })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    if !imports_shipped_module(&parse(root, V2_EXEC)?, "resolve", "resolve.rs")
        || !valid_resolver(&parse(root, RESOLVE)?)
    {
        fail(
            findings,
            "v2 call resolver",
            "resolve.rs must classify the slot, extract the stored and the incoming identity, input text and effect kind into v2_replay_core, map every decision without failing open, and publish only into a slot that was never used",
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn guards_the_resolver_adapter() {
    let parsed = super::super::parsed;
    let source =
        include_str!("../../../../../../../crates/norn-kernel/src/action_commit/resolve.rs");
    assert!(valid_resolver(&parsed(source)));
    for (old, new) in [
        (
            "identity: call_identity(record),\n                    effect_kind",
            "identity: other,\n                    effect_kind",
        ),
        ("effect_kind: record.effect_kind(),", "effect_kind: None,"),
        ("payloads: (kept, incoming),", "payloads: (kept, kept),"),
        (
            "payloads: (kept, incoming),",
            "payloads: (incoming, incoming),",
        ),
        (
            "exact_text(&record.input), exact_text(asked.input())",
            "exact_text(&record.input), exact_text(&record.input)",
        ),
        (
            "(None, _) | (_, None) => StoredCall::Unreadable",
            "(None, _) | (_, None) => StoredCall::Empty",
        ),
        (
            "Recorded::Unreadable => StoredCall::Unreadable",
            "Recorded::Unreadable => StoredCall::Empty",
        ),
        ("digest = claim_delta_digest(delta).ok();", "digest = None;"),
        (
            "earlier: earlier.map(norn_ir::function::Digest::as_str),",
            "earlier: None,",
        ),
        (
            "fixed_object: fixed_trigger.map(|key| (key.object_type.as_str(), key.key.as_str())),",
            "fixed_object: None,",
        ),
        ("trace: trace.map(trace_identity),", "trace: None,"),
        (
            "V2ReplayDecision::ReplayMismatch => V2ReplayDecision::ReplayMismatch,",
            "V2ReplayDecision::ReplayMismatch => V2ReplayDecision::Fresh,",
        ),
        (
            "V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),",
            "V2ReplayDecision::DeltaDigestUnbound => Ok(self.slot.vacant(self.attempt, Form::Named)),",
        ),
        (
            "ReplaySlot::Unreadable => Recorded::Unreadable",
            "ReplaySlot::Unreadable => Recorded::Empty",
        ),
        (
            "map_or(Recorded::Unreadable, |record|",
            "map_or(Recorded::Empty, |record|",
        ),
        (
            "classify_replay_slot(state.version.0, state.exists())",
            "classify_replay_slot(0, false)",
        ),
        ("canonical_json_exact_of(input)", "canonical_json_of(input)"),
        (
            "expected: FactVersion::ABSENT,",
            "expected: FactVersion(1),",
        ),
        (
            "format!(\"{action_id}/{idempotency_key}\")",
            "format!(\"{action_id}/\")",
        ),
    ] {
        let mutant = source.replacen(old, new, 1);
        assert!(
            mutant != source && !valid_resolver(&parsed(&mutant)),
            "{old}"
        );
    }
}
