use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

#[hegel::test(cases(6))]
fn an_install_adding_a_v2_law_a_live_row_breaks_is_refused(tc: TestCase) {
    let bin_id = draw(&tc, "bin-[a-z]{1,16}");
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
        store.install_definitions(model.clone(), set(&json!([]), 1)?, Some(0), "example/dev")?;
        for (at, on_hand, reserved, refused) in [(2, 1, 5, Some(bin_id.as_str())), (4, 5, 1, None)]
        {
            let row =
                from_value(json!({"on_hand": on_hand, "reserved": reserved, "blocked": false}))?;
            store.commit(&writes_batch(
                "example/dev",
                at,
                vec![put_row("stock.Bin", bin_id.as_str(), row)],
            ))?;
            let outcome = store.install_definitions(
                model.clone(),
                set(&laws, at.saturating_add(1))?,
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
        assert_review_fence(store, model, &set(&laws, 7)?, &bin_id)
    };
    let result = run();
    result.unwrap_or_else(|error| panic!("{error}"));
}

fn assert_review_fence(
    mut store: HostStore,
    model: Model,
    change: &InstalledDefinitionInput,
    id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "example/dev";
    let expected = Some(2);
    store.receipt_handle_key(|bytes| {
        bytes.fill(1);
        Ok(())
    })?;
    let pin = store.definition_snapshot("review")?;
    store.check_definitions_in_scope(&model, change, expected, scope)?;
    assert_eq!(store.definition_snapshot("review")?, pin);
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": true}))?;
    store.commit(&writes_batch(scope, 6, vec![put_row("stock.Bin", id, row)]))?;
    let mut cell = SqliteCell::<(), (), ()>::new(store, scope, |_| ())?;
    let current = cell.owner().definition_snapshot("review")?;
    assert_ne!(current, pin);
    assert!(matches!(
        cell.install_reviewed_definitions(model.clone(), change, expected, &pin),
        Err(CellError::DefinitionSnapshotConflict)
    ));
    assert_eq!(cell.owner().definition_snapshot("review")?, current);
    let installed = cell.install_reviewed_definitions(model, change, expected, &current)?;
    assert_eq!(installed.version, 3);
    Ok(())
}
