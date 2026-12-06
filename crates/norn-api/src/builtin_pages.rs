//! Studio's built-in page documents: the lowered pages of `registry/studio/artifacts`, compiled
//! into every host and served on `GET /v1/definitions` (`builtins`) to each workspace that has not
//! installed a definition with the same id.
//!
//! Studio draws its record page from a definition the cell serves. A workspace that
//! never installed one (a pack project, any `norn init` template, a hosted cell) still has records
//! to open, so the host serves the page itself. The workspace's own definition wins: a workspace
//! that installed `norn.studio.record.widget` is served that, and no built-in beside it.
//!
//! A built-in is not part of the workspace's definitions: it is in no revision, no receipt and no
//! definition history (`GET /v1/definitions/{id}` and `:list` read only installed ones). Its
//! identity is its id and the sha256 of the bytes this host embeds, which is the
//! `registry/studio/artifacts/<id>.json` provenance record's own digest. Both checker rings
//! (Ring-0 and the UI laws) admit every built-in alone against an empty base: the
//! `builtins_are_admitted` test holds that, so a page that stops admitting fails the build's tests,
//! never a reader.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

/// Studio's record page: one page for every object type, its record a context read.
pub const RECORD_PAGE_ID: &str = "norn.studio.record.widget";

/// Every built-in page, by id, as the exact bytes this host embeds.
pub const PAGES: &[(&str, &str)] = &[(
    RECORD_PAGE_ID,
    include_str!("../../../registry/studio/artifacts/norn.studio.record.widget.json"),
)];

/// One built-in page as `GET /v1/definitions` serves it.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = NornBuiltinDefinition)]
pub struct BuiltinDefinition {
    /// The page's artifact envelope, as `artifacts` carries an installed one.
    #[schema(schema_with = artifact_schema)]
    pub artifact: Box<RawValue>,
    /// The sha256 (lowercase hex) of the bytes this host embeds for the page.
    pub sha256: String,
}

fn artifact_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "One built-in artifact envelope, admitted by both checker rings when this host was built.",
        false,
    )
}

/// Each page's sha256, computed once.
fn digests() -> &'static [String] {
    static DIGESTS: OnceLock<Vec<String>> = OnceLock::new();
    DIGESTS.get_or_init(|| {
        PAGES
            .iter()
            .map(|(_, bytes)| crate::uploads::sha256_hex(bytes.as_bytes()))
            .collect()
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identified<'a> {
    #[serde(borrow)]
    artifact_id: Option<std::borrow::Cow<'a, str>>,
}

/// The built-in pages served beside `installed`: each one whose id no installed artifact has.
///
/// # Errors
/// An installed artifact that is not a JSON object, or an embedded page that is not JSON (the
/// tests decode every one, so a built host has none).
pub fn served(installed: &[Box<RawValue>]) -> Result<Vec<BuiltinDefinition>, serde_json::Error> {
    let mut ids = BTreeSet::new();
    for artifact in installed {
        if let Some(id) = serde_json::from_str::<Identified<'_>>(artifact.get())?.artifact_id {
            ids.insert(id.into_owned());
        }
    }
    PAGES
        .iter()
        .zip(digests())
        .filter(|((id, _), _)| !ids.contains(*id))
        .map(|((_, bytes), sha256)| {
            Ok(BuiltinDefinition {
                artifact: RawValue::from_string((*bytes).to_owned())?,
                sha256: sha256.clone(),
            })
        })
        .collect()
}
