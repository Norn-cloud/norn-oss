//! # Offline completeness v1
//!
//! From the repository root, run the checker example against a reviewed projection.
//!
//! ```sh
//! cargo build --locked -p norn-checker --example completeness
//! bin=target/debug/examples/completeness
//! dir=fixtures/completeness
//! "$bin" < "$dir/commerce.json" > "$dir/commerce.report.json"
//! "$bin" probe-schema > "$dir/probe.schema.json"
//! "$bin" report-schema > "$dir/report.schema.json"
//! cargo test --locked -p norn-checker --test suites completeness::
//! ```
//!
//! The example is a stdin adapter to `norn_checker::completeness::compare`.
//! The schemas derive from `norn_ir::completeness`. The shipped probe describes
//! synthetic, sampled observations at fixed commit positions. Confirmation,
//! reservation, cancellation and release refer to the same owned line, quantity
//! and unit. Two reports both require a hold. Only one has an independent
//! settlement and a balance observation. No conclusion about a live system or
//! a client follows.
//!
//! ## Adapter responsibilities
//!
//! - Supply the reviewed profile and admitted binding under the envelope pins.
//!   Use versioned action IDs and existing opaque path, policy and guard refs.
//!   A binding's `closedTransitionRef` must cite a checked, complete transition
//!   set ruling out this specific pair at the pinned revision. Never infer it
//!   from an absent binding. Only applicable assertions count once each.
//! - Supply only authorized evidence under its original pins. The comparator
//!   cannot authenticate a file, check admission, or grant access. Omit restricted
//!   observations and any witness dependent on them. Never put personal data,
//!   display text or raw records in references, keys, or remediation.
//! - A trigger is an `original` for the reviewed trigger action. Reuse its
//!   opaque `instanceRef` across retries, distinct per triggering version and
//!   obligation. Only a causal link supplies an effect's `triggerRef`. An effect
//!   must follow its trigger at a strictly later, distinct commit. Preserve
//!   the original `commitRef`, `commitSeq` and authorized `versionRefs` for
//!   all required objects and links. Mark unavailable roles in `missingBindings`.
//!   Normalize each named key before comparison, including exact quantity and
//!   unit. Never use free text or time proximity to establish a link.
//! - Project an independently authenticated action as `original`, a reviewed
//!   decision as `decision`, and an observed outcome as `point`. For a refusal
//!   require the expected guard and unchanged state before projecting the
//!   reviewed decision. A collector report cannot substitute for a receipt.
//!   An `outstanding` observation under the compensation effect action means
//!   the linked obligation was still open after its deadline.
//! - Bounds are inclusive commit positions, never wall time. Supply a window
//!   only when the reviewed source types, including required links, are covered
//!   under the same pins. `windowRef` names that witness. The sample uses
//!   synthetic source names. Real adapters must map them to concrete sources.
//!   Each coverage entry must bind the requirement, assertion, effect kind,
//!   exact source set and complete causal links. Use an empty coverage array
//!   for a mutation-only window. Leave ambiguous candidates unlinked. Preserve
//!   their true trigger for unrelated observations with known causality.
//!   A point can satisfy an at-least-one measurement. Intervals and exactly-one
//!   assertions also require gap-free coverage through the deadline. Without
//!   that witness, a single match retains its citations and stays incomplete.
//!   Two distinct original commits already contradict exactly-one.
//!   Retries of one decision receipt for a trigger must agree on position,
//!   versions, keys and grade. A conflicting retry across the deadline also
//!   prevents that decision from authorizing the effect.
//!
//! The output is ordered by requirement, assertion, then opaque trigger identity.
//! A structural capability gap is a separate finding. Missing or unknown
//! applicability, unresolved bindings and incomplete observations earn no success.
//!
//! `completeness clients` reads a JSON object with a reviewed `probe` and an
//! `exercises` array. Provide one exercise per tested surface (cli, hosted,
//! web, native), with `expectedAccess` from the reviewed policy (allowed or
//! denied) and `outcome` from an authorized adapter. Examples of outcomes are
//! `{"projection": REPORT}` and `{"deniedRead":{"citation": CITATION,"pins": PINS}}`.
//! For independent replay use `{"evidence":[BATCH,...]}` with the authorized
//! batches from that client. The checker uses the reviewed bindings and policy,
//! compares facts and coverage windows ignoring exact duplicates and order, and rejects
//! foreign pins. Empty input stays unknown. This does not authenticate a client.
//! Include the reviewed `policy` when independent actors or prior decisions
//! are required (see `fixtures/completeness/publication.policy.json`).
//! Decisions and effects must share a trigger and an exactly-one window.
//! Only a strictly earlier decision with the required keys qualifies. Use
//! stable, authorized principal references in one namespace across both steps.
//! Each rule binds one assertion. A bare probe checks correlation only.
//! Missing surfaces remain unknown. Matching a synthetic report establishes
//! projection agreement only. Authenticate and redact evidence before export.
use norn_ir::completeness::{decode_evidence, probe_schema, report_schema};
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::stdout().lock();
    match std::env::args().nth(1).as_deref() {
        Some("probe-schema") => serde_json::to_writer_pretty(&mut out, &probe_schema())?,
        Some("report-schema") => serde_json::to_writer_pretty(&mut out, &report_schema())?,
        None => {
            let probe = decode_evidence(&io::read_to_string(io::stdin().lock())?)?;
            serde_json::to_writer_pretty(&mut out, &norn_checker::completeness::compare(&probe)?)?;
        }
        Some("clients") => {
            let input = decode_evidence(&io::read_to_string(io::stdin().lock())?)?;
            serde_json::to_writer_pretty(
                &mut out,
                &norn_checker::completeness::compare_clients(&input)?.clients,
            )?;
        }
        Some(_) => return Err("expected clients, probe-schema, report-schema or stdin".into()),
    }
    writeln!(out)?;
    Ok(())
}
