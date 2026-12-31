use hegel::generators as gs;
use norn_api::cell_restore::restore_cell;
use norn_api::local_cell::LocalCell;
use norn_api::runtime::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, Model, StoreOptions};
use serde_json::json;

use crate::cell_fixture::{demo_scope, retained};

type Store = HostStore<NativeEngine>;

fn opens(path: &std::path::Path) -> Result<(), String> {
    LocalCell::open_file(
        path,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks::default(),
    )
    .map(drop)
    .map_err(|refusal| refusal.explanation)
}

fn law(source: &str, bound: bool) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let original = dir.path().join("original.db");
    let mut input = retained("[]".to_owned(), "1".repeat(64), DEFAULT_LOCAL_CLOCK_MS);
    if bound {
        input.diff = json!({
            (Store::SOURCE_BINDING): source,
            "packSealPolicy": Store::enterprise_pack_seal(source)?,
        });
    }
    drop(Store::provision_definitions(
        NativeEngine::open(&original, StoreOptions::default())?,
        Model::from_definitions(&[], &[])?,
        &input,
        &demo_scope().key(),
    )?);
    let restored = dir.path().join("restored.db");
    restore_cell(
        &original,
        &restored,
        &dir.path().join("staging"),
        None,
        false,
    )?;
    for path in [original, restored] {
        let told = opens(&path);
        if bound {
            assert!(
                told.as_ref()
                    .is_err_and(|text| text.contains("norn serve drive")),
                "{told:?}"
            );
        } else {
            assert_eq!(told, Ok(()));
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(8))]
fn a_store_of_the_removed_drive_server_never_opens_as_an_ordinary_one(tc: hegel::TestCase) {
    let source = (0..64)
        .map(|_| {
            tc.draw(gs::sampled_from(
                "0123456789abcdef".chars().collect::<Vec<_>>(),
            ))
        })
        .collect::<String>();
    for bound in [true, false] {
        law(&source, bound).unwrap_or_else(|error| std::panic::panic_any(error.to_string()));
    }
}
