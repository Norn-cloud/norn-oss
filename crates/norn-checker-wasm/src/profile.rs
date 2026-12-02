//! JSON ABI entry point for `PROFILE-PIN-1`: build a profile pin over its
//! member envelopes, so authoring tools never re-derive the pin digests.

use crate::checker::{AbiError, envelopes_or_invalid, parse_array};
use norn_checker::core_preservation::profile::{PinSpec, pin_envelope};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpecInput {
    artifact_id: String,
    namespace: String,
    name: String,
    profile_id: String,
    version: String,
    anchor: String,
    source_path: String,
}

/// PROFILE-PIN-1: the `norn.profile/1.0.0` pin envelope over `members_json`
/// (a JSON array of artifact envelopes). `spec_json` is an object with
/// `artifactId`, `namespace`, `name`, `profileId`, `version`, `anchor` (the
/// one required member) and `sourcePath`.
///
/// # Errors
///
/// Invalid JSON, undecodable envelopes, a member without an exact digest, a
/// repeated member id, or an anchor that is not exactly one member.
pub fn profile_pin_json(spec_json: &str, members_json: &str) -> Result<String, AbiError> {
    let spec: SpecInput =
        serde_json::from_str(spec_json).map_err(|error| AbiError::InvalidInput {
            argument: "spec",
            detail: error.to_string(),
        })?;
    let members = parse_array("members", members_json)?;
    let members = envelopes_or_invalid("members", &members)?;
    let pin = pin_envelope(
        &PinSpec {
            artifact_id: &spec.artifact_id,
            namespace: &spec.namespace,
            name: &spec.name,
            profile_id: &spec.profile_id,
            version: &spec.version,
            anchor: &spec.anchor,
            source_path: &spec.source_path,
        },
        &members,
    )
    .ok_or_else(|| AbiError::InvalidInput {
        argument: "members",
        detail:
            "a member has no exact digest, repeats an id, or the anchor is not exactly one member"
                .to_owned(),
    })?;
    serde_json::to_string(&pin).map_err(|error| AbiError::Receipt(error.to_string()))
}
