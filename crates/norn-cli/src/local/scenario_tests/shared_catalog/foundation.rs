mod proof;
mod resource_induction;
mod runtime;

use std::error::Error;

use serde_json::Value;

use super::customization::{assert_not_full_grade, check_report, object_preservation};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ACTOR_WRITERS: [&str; 3] = [
    "synth.annotate_actor",
    "synth.create_actor",
    "synth.relabel_actor",
];
const ASSET_WRITERS: [&str; 3] = [
    "synth.annotate_asset",
    "synth.create_asset",
    "synth.relabel_asset",
];

fn guard_parts(guarded: bool) -> (&'static str, &'static str) {
    if guarded {
        (
            " refusal: [BlankLabel],",
            " refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel)],",
        )
    } else {
        ("", "")
    }
}

fn foundation_source(actor_guarded: bool, asset_guarded: bool) -> String {
    let (ar, af) = guard_parts(actor_guarded);
    let (sr, sf) = guard_parts(asset_guarded);
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const synth = Norn.domain({{ namespace: "synth", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "synth.editor" }})
export const Cohort = Norn.object(synth, {{ name: "Cohort", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Actor = Norn.object(synth, {{ name: "Actor", implements: ["core.Agent"], properties: {{ display_name: T.named("core.display_name", T.text({{ maxBytes: 96 }})), kind: T.enum(["person", "organization", "system"]), label: T.text({{ maxBytes: 96 }}), active: T.bool(), note: T.option(T.text({{ maxBytes: 48 }})) }}, links: {{ cohort: T.link(Cohort, "one") }}, invariants: {{ label_present: (a) => E.len(E.trim(a.label)) > 0 }} }})
export const activeCohort = Norn.law(synth, {{ id: "active_cohort", on: Actor, invariant: (a) => a.cohort.active }})
export const Asset = Norn.object(synth, {{ name: "Asset", implements: ["core.Resource"], properties: {{ resource_code: T.named("core.code", T.text({{ maxBytes: 36 }})), quantity: T.named("core.quantity", T.decimal({{ scale: 6, lo: "0.000000", hi: "100.000000", additivity: {{ kind: "semi_additive" }} }})), unit: T.option(T.named("ucum.unit_code", T.text({{ maxBytes: 16 }}))), currency: T.option(T.named("core.code", T.currency())), valuation_method: T.option(T.enum(["fifo", "moving_average"])), label: T.text({{ maxBytes: 96 }}), active: T.bool(), note: T.option(T.text({{ maxBytes: 48 }})) }}, links: {{ owner: T.link(Actor, "one") }}, invariants: {{ label_present: (r) => E.len(E.trim(r.label)) > 0 }} }})
export const activeOwner = Norn.law(synth, {{ id: "active_owner", on: Asset, invariant: (r) => r.owner.active }})
export const BlankLabel = Norn.refusal(synth, {{ code: "blank_label", status: "precondition" }})
export const createCohort = Norn.action(synth, {{ id: "create_cohort", produces: {{ cohort: Cohort }}, decide: (ctx) => ({{ write: {{ cohort: {{ active: true }} }} }}) }})
export const createActor = Norn.action(synth, {{ id: "create_actor", pins: {{ cohort: Cohort }}, produces: {{ principal: Actor }}, refusal: [BlankLabel], input: {{ display_name: Actor.properties.display_name, kind: Actor.properties.kind, label: Actor.properties.label, active: Actor.properties.active, note: Actor.properties.note }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel)], write: {{ principal: {{ display_name: ctx.input.display_name, kind: ctx.input.kind, label: ctx.input.label, active: ctx.input.active, note: ctx.input.note, cohort: ctx.cohort }} }} }}) }})
export const relabelActor = Norn.action(synth, {{ id: "relabel_actor", pins: {{ principal: Actor }},{ar} input: {{ label: Actor.properties.label, note: Actor.properties.note }}, decide: (ctx) => ({{{af} write: {{ principal: {{ label: ctx.input.label, note: ctx.input.note }} }} }}) }})
export const annotateActor = Norn.action(synth, {{ id: "annotate_actor", pins: {{ principal: Actor }}, input: {{ note: Actor.properties.note }}, decide: (ctx) => ({{ write: {{ principal: {{ note: ctx.input.note }} }} }}) }})
export const createAsset = Norn.action(synth, {{ id: "create_asset", pins: {{ owner: Actor }}, produces: {{ asset: Asset }}, refusal: [BlankLabel], input: {{ resource_code: Asset.properties.resource_code, quantity: Asset.properties.quantity, valuation_method: Asset.properties.valuation_method, label: Asset.properties.label, active: Asset.properties.active, note: Asset.properties.note }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel)], write: {{ asset: {{ resource_code: ctx.input.resource_code, quantity: ctx.input.quantity, unit: "g", currency: null, valuation_method: ctx.input.valuation_method, label: ctx.input.label, active: ctx.input.active, note: ctx.input.note, owner: ctx.owner }} }} }}) }})
export const relabelAsset = Norn.action(synth, {{ id: "relabel_asset", pins: {{ asset: Asset }},{sr} input: {{ label: Asset.properties.label, note: Asset.properties.note }}, decide: (ctx) => ({{{sf} write: {{ asset: {{ label: ctx.input.label, note: ctx.input.note }} }} }}) }})
export const annotateAsset = Norn.action(synth, {{ id: "annotate_asset", pins: {{ asset: Asset }}, input: {{ active: Asset.properties.active, note: Asset.properties.note, valuation_method: Asset.properties.valuation_method }}, decide: (ctx) => ({{ write: {{ asset: {{ active: ctx.input.active, note: ctx.input.note, valuation_method: ctx.input.valuation_method }} }} }}) }})
export const editor = Norn.access(synth, {{ id: "editor", roles: ["editor"], grants: {{ editor: [createCohort, createActor, relabelActor, annotateActor, createAsset, relabelAsset, annotateAsset] }} }})"#
    )
}

fn verify_family(
    report: &Value,
    object: &str,
    direct: &str,
    linked: &str,
    writers: &[&str],
    proved: bool,
) -> Result<Option<String>> {
    let rules = object_preservation(report, object)?;
    let map = rules.as_object().ok_or("missing preservation map")?;
    assert_eq!(map.len(), 2, "{rules}");
    let digest = check_entry(map.get(direct).ok_or(direct)?, writers, proved)?;
    assert!(check_entry(map.get(linked).ok_or(linked)?, writers, false)?.is_none());
    assert_not_full_grade(report, direct)?;
    assert_not_full_grade(report, linked)?;
    Ok(digest)
}

fn verify_families(
    source: &str,
    actor_ok: bool,
    asset_ok: bool,
) -> Result<(Option<String>, Option<String>)> {
    let report = check_report(source)?;
    let actor = verify_family(
        &report,
        "synth.Actor",
        "synth.actor.label_present",
        "synth.active_cohort",
        &ACTOR_WRITERS,
        actor_ok,
    )?;
    let asset = verify_family(
        &report,
        "synth.Asset",
        "synth.asset.label_present",
        "synth.active_owner",
        &ASSET_WRITERS,
        asset_ok,
    )?;
    Ok((actor, asset))
}

#[test]
fn foundation_interface_families_prove_direct_label_preservation_with_unknown_grade() -> Result<()>
{
    let base = foundation_source(true, true);
    let (actor, asset) = verify_families(&base, true, true)?;
    assert!(actor.is_some() && asset.is_some() && actor != asset);
    let altered = base.replace("maxBytes: 48", "maxBytes: 44");
    assert_ne!(base, altered);
    let (actor_alt, asset_alt) = verify_families(&altered, true, true)?;
    assert!(actor_alt.is_some() && actor_alt != actor);
    assert!(asset_alt.is_some() && asset_alt != asset);
    Ok(())
}

#[test]
fn dropping_custom_update_guard_invalidates_only_affected_foundation_proposal() -> Result<()> {
    for (actor_ok, asset_ok) in [(false, true), (true, false)] {
        let (actor, asset) =
            verify_families(&foundation_source(actor_ok, asset_ok), actor_ok, asset_ok)?;
        assert_eq!(actor.is_some(), actor_ok);
        assert_eq!(asset.is_some(), asset_ok);
    }
    Ok(())
}
