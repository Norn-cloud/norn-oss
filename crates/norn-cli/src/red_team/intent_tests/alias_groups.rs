use super::{Result, preservation::check_row};

const DIRECT: &str = "bnd.band.ordered";
const LAWS: [&str; 2] = ["bnd.active_depot", DIRECT];
const WRITERS: [&str; 2] = ["bnd.create", "bnd.update"];

const SAME_LO_INPUT: &str = "x: Band.properties.lo, y: Band.properties.lo";
const SAME_LO_WRITE: &str = "a: { lo: ctx.input.x }, b: { lo: ctx.input.y }";
const SPLIT_INPUT: &str = "x: Band.properties.lo, y: Band.properties.hi";
const SPLIT_WRITE: &str = "a: { lo: ctx.input.x }, b: { hi: ctx.input.y }";

const GUARD_A_LO: &str = "Norn.refuseIf(ctx.input.x > ctx.a.hi, invalidBand)";
const GUARD_B_LO: &str = "Norn.refuseIf(ctx.input.y > ctx.b.hi, invalidBand)";
const GUARD_B_HI: &str = "Norn.refuseIf(ctx.b.lo > ctx.input.y, invalidBand)";
const GUARD_ORDER: &str = "Norn.refuseIf(ctx.input.x > ctx.input.y, invalidBand)";

fn band_source(input: &str, guards: &[&str], write: &str) -> String {
    let refuse = guards.join(", ");
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const bnd = Norn.domain({{ namespace: "bnd", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "bnd.access" }})
export const Depot = Norn.object(bnd, {{ name: "Depot", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Band = Norn.object(bnd, {{
  name: "Band", implements: ["core.Process"],
  properties: {{
    lo: T.int({{ lo: 0, hi: 100 }}),
    hi: T.int({{ lo: 0, hi: 100 }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  links: {{ depot: T.link(Depot, "one") }},
  invariants: {{ ordered: (b) => b.lo <= b.hi }},
}})
export const activeDepot = Norn.law(bnd, {{ id: "active_depot", on: Band, invariant: (b) => b.depot.active }})
export const invalidBand = Norn.refusal(bnd, {{ code: "invalid_band", status: "precondition" }})
export const create = Norn.action(bnd, {{
  id: "create", pins: {{ depot: Depot }}, produces: {{ band: Band }}, refusal: [invalidBand],
  input: {{ lo: Band.properties.lo, hi: Band.properties.hi, note: Band.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.input.lo > ctx.input.hi, invalidBand)],
    write: {{ band: {{ lo: ctx.input.lo, hi: ctx.input.hi, note: ctx.input.note, depot: ctx.depot }} }},
  }}),
}})
export const update = Norn.action(bnd, {{
  id: "update", pins: {{ a: Band, b: Band }}, refusal: [invalidBand],
  input: {{ {input} }},
  decide: (ctx) => ({{ refuse: [{refuse}], write: {{ {write} }} }}),
}})
export const access = Norn.access(bnd, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update] }} }})"#
    )
}

fn check_band(source: &str, proved: bool) -> Result<Option<String>> {
    check_row(source, "bnd.Band", &LAWS, &WRITERS, DIRECT, proved)
}

#[test]
fn same_property_conflict_proves_when_both_pins_guarded_and_drops_when_either_omitted() -> Result<()>
{
    let guarded = band_source(SAME_LO_INPUT, &[GUARD_A_LO, GUARD_B_LO], SAME_LO_WRITE);
    assert!(check_band(&guarded, true)?.is_some());
    for guards in [[GUARD_A_LO], [GUARD_B_LO]] {
        let partial = band_source(SAME_LO_INPUT, &guards, SAME_LO_WRITE);
        assert!(check_band(&partial, false)?.is_none());
    }
    Ok(())
}

#[test]
fn disjoint_writes_require_coalesced_alias_guard_to_prove() -> Result<()> {
    let separate = band_source(SPLIT_INPUT, &[GUARD_A_LO, GUARD_B_HI], SPLIT_WRITE);
    assert!(check_band(&separate, false)?.is_none());
    let coalesced = band_source(
        SPLIT_INPUT,
        &[GUARD_A_LO, GUARD_B_HI, GUARD_ORDER],
        SPLIT_WRITE,
    );
    assert!(check_band(&coalesced, true)?.is_some());
    Ok(())
}

#[test]
fn metadata_change_updates_alias_group_preservation_digest() -> Result<()> {
    for base in [
        band_source(SAME_LO_INPUT, &[GUARD_A_LO, GUARD_B_LO], SAME_LO_WRITE),
        band_source(
            SPLIT_INPUT,
            &[GUARD_A_LO, GUARD_B_HI, GUARD_ORDER],
            SPLIT_WRITE,
        ),
    ] {
        let altered = base.replace("maxBytes: 48", "maxBytes: 45");
        assert_ne!(base, altered);
        let first = check_band(&base, true)?.ok_or("first digest")?;
        let second = check_band(&altered, true)?.ok_or("second digest")?;
        assert_ne!(first, second);
    }
    Ok(())
}
