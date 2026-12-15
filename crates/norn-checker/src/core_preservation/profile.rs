//! PROFILE-PIN-1: protection by pinned profile (`norn-checker-wasm::pin_envelope`).

use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

/// The `business_pack` extension slot that makes a composition a profile pin.
pub const PROFILE_SLOT: &str = "norn.profile/1.0.0";

/// One pinned member: artifact id, version and exact envelope digest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PinnedMember {
    pub artifact_id: String,
    pub version: String,
    pub digest: String,
}

/// Exact digest recorded for one member envelope.
#[must_use]
pub fn member_digest(artifact: &ArtifactEnvelope) -> Option<String> {
    crate::obligations::exact_artifact_digest(artifact).ok()
}

/// Length-framed commitment to profile id, version, sorted members and sorted laws.
#[must_use]
pub fn profile_digest(
    profile_id: &str,
    version: &str,
    members: &[PinnedMember],
    laws: &[String],
) -> Option<String> {
    let mut members = members.to_vec();
    members.sort();
    let mut laws = laws.to_vec();
    laws.sort();
    let mut parts: Vec<Vec<u8>> = vec![profile_id.as_bytes().to_vec(), version.as_bytes().to_vec()];
    for member in &members {
        parts.push(
            format!(
                "member\0{}\0{}\0{}",
                member.artifact_id, member.version, member.digest
            )
            .into_bytes(),
        );
    }
    for law in &laws {
        parts.push(format!("law\0{law}").into_bytes());
    }
    let slices: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    crate::obligations::exact_commitment(b"norn.profile-pin/1", &slices).ok()
}

/// What names a profile pin: its envelope identity, the profile it pins and its anchor.
#[derive(Debug, Clone, Copy)]
pub struct PinSpec<'a> {
    pub artifact_id: &'a str,
    pub namespace: &'a str,
    pub name: &'a str,
    pub profile_id: &'a str,
    pub version: &'a str,
    pub anchor: &'a str,
    pub source_path: &'a str,
}

/// Builds the `norn.profile/1.0.0` pin envelope over `members`.
#[must_use]
pub fn pin_envelope(spec: &PinSpec<'_>, members: &[ArtifactEnvelope]) -> Option<Value> {
    let mut pinned = members
        .iter()
        .map(|artifact| {
            Some(PinnedMember {
                artifact_id: artifact.artifact_id.clone(),
                version: artifact.version.clone(),
                digest: member_digest(artifact)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    pinned.sort();
    let mut kinds: BTreeMap<&str, Value> = BTreeMap::new();
    for artifact in members {
        let kind = serde_json::to_value(artifact.kind()).ok()?;
        if kinds.insert(artifact.artifact_id.as_str(), kind).is_some() {
            return None;
        }
    }
    let mut laws: Vec<String> = members
        .iter()
        .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Law)
        .filter_map(|artifact| {
            serde_json::to_value(artifact.payload.to_json_value())
                .ok()?
                .get("id")?
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    laws.sort();
    let digest = profile_digest(spec.profile_id, spec.version, &pinned, &laws)?;
    let mut anchors = Vec::new();
    let mut dependencies = Vec::new();
    for member in &pinned {
        let kind = kinds.get(member.artifact_id.as_str())?;
        if member.artifact_id == spec.anchor {
            anchors.push(json!({
                "artifactId": member.artifact_id,
                "kind": kind,
                "version": member.version,
            }));
        } else {
            dependencies.push(json!({
                "artifactId": member.artifact_id,
                "kind": kind,
                "version": member.version,
                "required": false,
            }));
        }
    }
    if anchors.len() != 1 {
        return None;
    }
    let members: Vec<Value> = pinned
        .iter()
        .map(|member| {
            json!({
                "artifactId": member.artifact_id,
                "version": member.version,
                "digest": member.digest,
            })
        })
        .collect();
    Some(json!({
        "irVersion": "0.1",
        "artifactId": spec.artifact_id,
        "kind": "business_pack",
        "namespace": spec.namespace,
        "name": spec.name,
        "version": spec.version,
        "lifecycle": "active",
        "scope": {},
        "dependencies": dependencies,
        "provenance": {
            "source": "system",
            "sourcePath": spec.source_path
        },
        "payload": {
            "packId": spec.profile_id,
            "packVersion": spec.version,
            "packKind": "composition",
            "artifacts": anchors,
            "extensions": {
                PROFILE_SLOT: { "members": members, "laws": laws, "digest": digest }
            }
        }
    }))
}
