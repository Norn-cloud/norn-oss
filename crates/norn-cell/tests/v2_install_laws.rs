//! HOST-INSTALL-LIVE-V2-1: an install adding a `norn.v2/1.0.0` law a
//! live row breaks is refused, naming the row and the law, and installs
//! nothing; once the row conforms the same install is admitted.

use norn_cell::{CellError, HostStore, Model};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

use crate::builders::{install_input, put_row, writes_batch};
use crate::query_support::governed::GovernedCommit as _;

#[test]
fn an_install_adding_a_v2_law_a_live_row_breaks_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(6),
        &("bin-[a-z]{1,16}"),
        |bin_id| {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
                let mut entities: Vec<Value> = serde_json::from_str(text)?;
                entities.retain(|doc| doc["kind"] == "entity");
                for doc in &mut entities {
                    doc["scope"] = json!({});
                }
                let [bin, location] = entities.as_mut_slice() else {
                    return Err("expected stock.Bin and inventory.Location".into());
                };
                let mut rule = bin["payload"]["objectType"]["invariants"][0]["rule"].take();
                bin["payload"]["objectType"]["invariants"] = json!([]);
                rule["ruleId"] = json!("stock.bin.reserved_within_on_hand");
                let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
                defs.push(from_value(bin["payload"]["objectType"].clone())?);
                let interface = from_value(location["payload"]["interface"].clone())?;
                let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
                let mut store = HostStore::open_in_memory(model.clone())?;
                let laws = json!([rule]);
                let mut set = |rules: &Value, at: u64| {
                    bin["payload"]["extensions"]["norn.v2/1.0.0"]["laws"] = rules.clone();
                    let canonical = String::from_utf8(
                        RuntimeValue::from_json(json!([bin, location]))?.canonical_json()?,
                    )?;
                    Ok::<_, Box<dyn std::error::Error>>(install_input(
                        canonical,
                        format!("v2-laws-{at}"),
                        json!({}),
                        at,
                    ))
                };
                store.install_definitions(
                    model.clone(),
                    set(&json!([]), 1)?,
                    Some(0),
                    "example/dev",
                )?;
                for (at, on_hand, reserved, refused) in
                    [(2, 1, 5, Some(bin_id.as_str())), (4, 5, 1, None)]
                {
                    let row = from_value(
                        json!({"on_hand": on_hand, "reserved": reserved, "blocked": false}),
                    )?;
                    store.commit(&writes_batch(
                        "example/dev",
                        at,
                        vec![put_row("stock.Bin", bin_id.as_str(), row)],
                    ))?;
                    let outcome = store.install_definitions(
                        model.clone(),
                        set(&laws, at + 1)?,
                        Some(1),
                        "example/dev",
                    );
                    match (outcome, refused) {
                        (
                            Err(CellError::DefinitionLawRefused {
                                findings,
                                checked: 1,
                            }),
                            Some(id),
                        ) => {
                            let named: Vec<_> = findings
                                .iter()
                                .map(|f| (f.id.as_str(), f.law.as_deref(), f.unchecked))
                                .collect();
                            assert_eq!(
                                named,
                                [(id, Some("stock.bin.reserved_within_on_hand"), false)]
                            );
                        }
                        (Ok(_), None) => {}
                        (outcome, _) => {
                            return Err(format!("row ({on_hand}, {reserved}): {outcome:?}").into());
                        }
                    }
                }
                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}
