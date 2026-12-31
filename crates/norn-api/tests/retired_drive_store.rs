use hegel::generators as gs;
use norn_api::cell_restore::restore_cell;
use norn_api::local_cell::LocalCell;
use norn_api::runtime::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
use norn_cell::engine::NativeEngine;
use norn_cell::{CellError, HostStore, Model, StoreOptions};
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
    if bound {
        let mut input = retained("[]".to_owned(), "1".repeat(64), DEFAULT_LOCAL_CLOCK_MS);
        input.diff = json!({
            (Store::SOURCE_BINDING): source,
            "packSealPolicy": Store::enterprise_pack_seal(source)?,
        });
        drop(Store::provision_definitions(
            NativeEngine::open(&original, StoreOptions::default())?,
            Model::from_definitions(&[], &[])?,
            &input,
            &demo_scope().key(),
        )?);
    } else {
        opens(&original)?;
    }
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

fn drawn_source(tc: &hegel::TestCase) -> String {
    (0..64)
        .map(|_| {
            tc.draw(gs::sampled_from(
                "0123456789abcdef".chars().collect::<Vec<_>>(),
            ))
        })
        .collect()
}

#[hegel::test(crate::hegel_cases(8))]
fn a_half_written_drive_mark_is_refused_when_written_and_when_read(tc: hegel::TestCase) {
    half_marked(&drawn_source(&tc))
        .unwrap_or_else(|error| std::panic::panic_any(error.to_string()));
}

#[hegel::test(crate::hegel_cases(8))]
fn a_store_of_the_removed_drive_server_never_opens_as_an_ordinary_one(tc: hegel::TestCase) {
    let source = drawn_source(&tc);
    for bound in [true, false] {
        law(&source, bound).unwrap_or_else(|error| std::panic::panic_any(error.to_string()));
    }
}

fn half_marked(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let model = Model::from_definitions(&[], &[])?;
    let input = retained("[]".to_owned(), "1".repeat(64), DEFAULT_LOCAL_CLOCK_MS);
    let scope = demo_scope().key();
    for diff in [
        json!({(Store::SOURCE_BINDING): source}),
        json!({(Store::SOURCE_BINDING): source, "packSealPolicy": source}),
    ] {
        let mut unsealed = input.clone();
        unsealed.diff = diff;
        let engine = NativeEngine::open_in_memory()?;
        assert!(matches!(
            Store::provision_definitions(engine, model.clone(), &unsealed, &scope),
            Err(CellError::DefinitionMigrationRefused(reason))
                if reason.contains("dedicated pack seal")
        ));
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("marked.db");
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    let mut ordinary = Store::provision_definitions(engine, model, &input, &scope)?;
    ordinary.bind(Store::SOURCE_BINDING, source)?;
    drop(ordinary);
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    let active = Store::read_active_definitions(&engine)?.ok_or("no active definitions")?;
    assert!(matches!(
        Store::read_pack_seal(&engine, &active),
        Err(CellError::LedgerCorrupt { reason, .. }) if reason.contains("enterprise source")
    ));
    drop(engine);
    assert!(opens(&path).is_err_and(|text| text.contains("norn serve drive")));
    Ok(())
}
