//! Confined upload fixtures for scenario steps.
use super::{Bindings, Scenario, UploadFixture, UploadStep, step_scope_query};
use crate::local::scenario_assert::check_upload_result;
use base64::Engine as _;
use norn_api::local_cell::ScenarioCell;
use norn_api::refusal::Refusal;
use norn_api::uploads::{MAX_OBJECT_BYTES, check_upload_size};
use norn_ir::RuntimeValue;
use serde_json::Value;
use std::path::{Component, Path};
pub(super) fn run_upload_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: &UploadStep,
    bindings: &mut Bindings,
) -> Result<(), String> {
    let scope = step_scope_query(scenario, &step.scope);
    let result = cell
        .retain_fixture_upload(
            &scope,
            step.actor.as_ref(),
            (&step.file_name, &step.content_type, &step.sha256),
            || read_upload_fixture(&step.fixture, &scenario.source.path),
        )
        .and_then(|kept| match &step.ingest {
            None => Ok(norn_ir::runtime_object! {
                "uploadId" => kept.upload_id,
                "sha256" => kept.sha256,
                "size" => kept.size,
            }),
            Some(request) => {
                let receipt = cell.ingest_fixture_upload(
                    &scope,
                    step.actor.as_ref(),
                    &kept.upload_id,
                    request,
                )?;
                let mut wire = receipt.to_json();
                if let Some(obj) = wire.as_object_mut() {
                    obj.insert("size".to_owned(), Value::from(kept.size));
                }
                RuntimeValue::from_json_text(wire.to_string()).map_err(Refusal::host)
            }
        });
    check_upload_result(result.as_ref(), &step.expect)?;
    if let (Ok(metadata), Some(name)) = (result, &step.bind) {
        bindings.uploads.insert(name.clone(), metadata);
    }
    Ok(())
}

fn read_upload_fixture(fixture: &UploadFixture, scenario_path: &Path) -> Result<Vec<u8>, Refusal> {
    match fixture {
        UploadFixture::Text(text) => {
            check_upload_size(u64::try_from(text.len()).unwrap_or(u64::MAX))?;
            Ok(text.as_bytes().to_vec())
        }
        UploadFixture::Base64(text) => {
            let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
            let max_encoded = MAX_OBJECT_BYTES.div_ceil(3).saturating_mul(4);
            if len > max_encoded {
                check_upload_size(len)?;
            }
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|error| Refusal::invalid(format!("invalid fixture base64: {error}")))
        }
        UploadFixture::File(path) => {
            if path.file_name().is_none()
                || path
                    .components()
                    .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
            {
                return Err(Refusal::invalid(
                    "fixture path must stay relative to the scenario directory",
                ));
            }
            let base = scenario_path.parent().unwrap_or_else(|| Path::new("."));
            read_upload_file(&base.join(path))
        }
    }
}

#[cfg(unix)]
fn read_upload_file(path: &Path) -> Result<Vec<u8>, Refusal> {
    use crate::authoring::PinnedSourceTarget;
    use std::io::Read as _;

    match crate::authoring::open_source_target_pinned(path).map_err(Refusal::invalid)? {
        PinnedSourceTarget::File { opened, .. } => {
            check_upload_size(opened.metadata().map_err(Refusal::host)?.len())?;
            let mut bytes = Vec::new();
            opened
                .take(MAX_OBJECT_BYTES.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(Refusal::host)?;
            Ok(bytes)
        }
        PinnedSourceTarget::Directory(_) => {
            Err(Refusal::invalid("the fixture must be a regular file"))
        }
    }
}

#[cfg(not(unix))]
fn read_upload_file(_path: &Path) -> Result<Vec<u8>, Refusal> {
    Err(Refusal::invalid(
        "file fixtures need no-follow opens; use inline text or base64",
    ))
}
