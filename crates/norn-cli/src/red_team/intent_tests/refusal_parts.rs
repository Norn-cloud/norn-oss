use super::Result;
use super::preservation::{assert_no_proof_policy_grant as assert_no_grade, check_row};

const DIRECT: &str = "inv.bin.non_negative";
const LAWS: [&str; 2] = ["inv.active_depot", DIRECT];
const WRITERS: [&str; 2] = ["inv.create", "inv.update"];
const DISJUNCTION: &str = "ctx.input.stock < 0 || E.abs(ctx.input.stock) > 40";
const NESTED_DISJUNCTION: &str =
    "(E.len(E.trim(ctx.input.note)) === 0 || ctx.input.stock < 0) || E.abs(ctx.input.stock) > 40";
const CONJUNCTION: &str = "E.len(E.trim(ctx.input.note)) === 0 && ctx.input.stock < 0";

fn bin_source(create_guard: &str, update_guard: &str) -> String {
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const inv = Norn.domain({{ namespace: "inv", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "inv.access" }})
export const Depot = Norn.object(inv, {{ name: "Depot", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Bin = Norn.object(inv, {{
  name: "Bin", implements: ["core.Process"],
  properties: {{ stock: T.int({{ lo: -50, hi: 50 }}), note: T.text({{ maxBytes: 48 }}) }},
  links: {{ depot: T.link(Depot, "one") }},
  invariants: {{ non_negative: (b) => b.stock >= 0 }},
}})
export const activeDepot = Norn.law(inv, {{ id: "active_depot", on: Bin, invariant: (b) => b.depot.active }})
export const negative = Norn.refusal(inv, {{ code: "negative_stock", status: "precondition" }})
export const create = Norn.action(inv, {{
  id: "create", pins: {{ depot: Depot }}, produces: {{ bin: Bin }}, refusal: [negative],
  input: {{ stock: Bin.properties.stock, note: Bin.properties.note }},
  decide: (ctx) => ({{ refuse: [Norn.refuseIf({create_guard}, negative)], write: {{ bin: {{ stock: ctx.input.stock, note: ctx.input.note, depot: ctx.depot }} }} }}),
}})
export const update = Norn.action(inv, {{
  id: "update", pins: {{ bin: Bin }}, refusal: [negative],
  input: {{ stock: Bin.properties.stock, note: Bin.properties.note }},
  decide: (ctx) => ({{ refuse: [Norn.refuseIf({update_guard}, negative)], write: {{ bin: {{ stock: ctx.input.stock, note: ctx.input.note }} }} }}),
}})
export const access = Norn.access(inv, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update] }} }})"#
    )
}

#[test]
fn top_level_and_nested_disjunctive_refusal_parts_prove_direct_preservation_without_grade()
-> Result<()> {
    let direct = bin_source(DISJUNCTION, DISJUNCTION);
    let direct_digest =
        check_row(&direct, "inv.Bin", &LAWS, &WRITERS, DIRECT, true)?.ok_or("direct digest")?;
    assert_no_grade(&direct)?;

    let nested = bin_source(NESTED_DISJUNCTION, NESTED_DISJUNCTION);
    let nested_digest =
        check_row(&nested, "inv.Bin", &LAWS, &WRITERS, DIRECT, true)?.ok_or("nested digest")?;
    assert_ne!(direct_digest, nested_digest);
    assert_no_grade(&nested)
}

#[test]
fn conjunctive_nested_under_conjunction_and_negated_disjunctions_receive_no_credit() -> Result<()> {
    let unsafe_guards = [
        CONJUNCTION,
        "E.abs(ctx.input.stock) > 40 && ctx.input.stock < 0",
        "E.len(ctx.input.note) > 40 && (ctx.input.stock < 0 || E.len(E.trim(ctx.input.note)) === 0)",
        "(ctx.input.stock < 0 || E.len(E.trim(ctx.input.note)) === 0) && ctx.input.stock > -10",
        "!(ctx.input.stock >= 0 || E.len(E.trim(ctx.input.note)) === 0)",
        "!(ctx.input.stock < 0 || E.len(E.trim(ctx.input.note)) === 0)",
    ];
    for guard in unsafe_guards {
        let source = bin_source(guard, guard);
        assert_eq!(
            check_row(&source, "inv.Bin", &LAWS, &WRITERS, DIRECT, false)?,
            None,
            "{guard}"
        );
        assert_no_grade(&source)?;
    }
    let mixed = bin_source(DISJUNCTION, CONJUNCTION);
    assert_eq!(
        check_row(&mixed, "inv.Bin", &LAWS, &WRITERS, DIRECT, false)?,
        None
    );
    assert_no_grade(&mixed)
}
