//! PROFILE-PIN-1 (decision 2026-11-29; #56): protection by pinned profile.
//!
//! A protected profile is a composition `business_pack` whose
//! `extensions["norn.profile/1.0.0"]` carries `{ "members", "laws", "digest" }`:
//!
//! - `packId` / `packVersion` name the profile;
//! - every `members[]` entry pins `artifactId`, `version` and the member's
//!   exact envelope `digest` ([`member_digest`]). The pin lists its required
//!   members in `payload.artifacts` and every other member as an optional
//!   (`required: false`) envelope dependency, so the artifact-set resolver
//!   refuses a present member at another version or kind while a profile may
//!   be installed in part;
//! - `laws` are the exported (protected) law and rule ids;
//! - `digest` commits to the id, version, members and laws ([`profile_digest`]).
//!
//! What a verified pin's installed members declare (interfaces, object types)
//! and the laws it exports are protected; nothing is protected by its name.
//! An installed artifact that carries a member's id but not its pinned version
//! and digest, or a pin whose digest does not recompute, is refused
//! ([`super::codes::CONSTITUTIONAL_DEFEAT`]); the pin still protects what it
//! names, so a broken pin can never unprotect a law. A member that is not
//! installed contributes nothing.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, EntityRoot};
use serde_json::{Value, json};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::{Diagnostic, DiagnosticWitness};

use super::{codes, finding};

/// The `business_pack` extension slot that makes a composition a profile pin.
pub const PROFILE_SLOT: &str = "norn.profile/1.0.0";

/// One pinned member: artifact id, version and exact envelope digest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PinnedMember {
    /// The member's artifact id.
    pub artifact_id: String,
    /// The member's exact version.
    pub version: String,
    /// [`member_digest`] of the member's envelope.
    pub digest: String,
}

/// The exact digest a pin records for one member envelope, or `None` when
/// the envelope cannot be serialized canonically.
///
/// Normalizes Rule v2.0 envelopes through [`crate::layout::normalize_artifact`]
/// before hashing so direct `check_artifact_set`, `ReceiptSources::new`, and
/// `pin_envelope` all commit to the same semantic envelope digest regardless
/// of inline editor-only graph fields.
#[must_use]
pub fn member_digest(artifact: &ArtifactEnvelope) -> Option<String> {
    if matches!(artifact.payload, ArtifactPayload::Rule(_))
        && let Ok((normalized, _)) = crate::layout::normalize_artifact(artifact)
    {
        crate::obligations::exact_artifact_digest(&normalized).ok()
    } else {
        crate::obligations::exact_artifact_digest(artifact).ok()
    }
}

/// The digest a pin records for itself: a length-framed commitment to the
/// profile id, version, sorted members and sorted exported laws.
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

/// What names a profile pin: its envelope identity, the profile it pins and
/// the one member its composition requires.
#[derive(Debug, Clone, Copy)]
pub struct PinSpec<'a> {
    /// The pin envelope's artifact id, such as `rea.profile`.
    pub artifact_id: &'a str,
    /// The pin envelope's namespace.
    pub namespace: &'a str,
    /// The pin envelope's display name.
    pub name: &'a str,
    /// The profile id the pin commits to (`packId`).
    pub profile_id: &'a str,
    /// The profile version the pin commits to (`packVersion`).
    pub version: &'a str,
    /// The member listed in `payload.artifacts`; every other member is an
    /// optional dependency.
    pub anchor: &'a str,
    /// The pin envelope's `provenance.sourcePath`.
    pub source_path: &'a str,
}

/// Builds the `norn.profile/1.0.0` pin envelope over `members`: each member
/// pinned at its version and [`member_digest`], every member law's id
/// exported, and the [`profile_digest`] over both. `None` when a member has
/// no exact digest, the anchor is not exactly one member, or a member id
/// repeats.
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

/// A parsed profile pin.
struct Pin<'a> {
    artifact: &'a ArtifactEnvelope,
    profile_id: String,
    version: String,
    members: Vec<PinnedMember>,
    laws: Vec<String>,
    digest: String,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn parse_pin(artifact: &ArtifactEnvelope) -> Option<Pin<'_>> {
    if !matches!(artifact.payload, ArtifactPayload::BusinessPack(_)) {
        return None;
    }
    let payload = serde_json::to_value(artifact.payload.to_json_value()).ok()?;
    let slot = payload.get("extensions")?.get(PROFILE_SLOT)?;
    let members = slot
        .get("members")?
        .as_array()?
        .iter()
        .map(|member| {
            Some(PinnedMember {
                artifact_id: text(member, "artifactId")?,
                version: text(member, "version")?,
                digest: text(member, "digest").unwrap_or_default(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let laws = slot
        .get("laws")?
        .as_array()?
        .iter()
        .map(|law| law.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    Some(Pin {
        artifact,
        profile_id: text(&payload, "packId")?,
        version: text(&payload, "packVersion")?,
        members,
        laws,
        digest: text(slot, "digest").unwrap_or_default(),
    })
}

/// What verified profile pins protect in one artifact set.
#[derive(Debug, Default)]
pub(crate) struct Protection {
    laws: BTreeSet<String>,
    names: BTreeSet<String>,
    members: BTreeSet<String>,
    legacy_core: bool,
}

/// The prefix that protected definitions before profile pins: a base that
/// still holds an unpinned artifact under it keeps that rule.
const LEGACY_CORE_PREFIX: &str = "core.";

impl Protection {
    fn legacy(&self, name: &str) -> bool {
        self.legacy_core && name.starts_with(LEGACY_CORE_PREFIX)
    }

    /// A law or normative rule id exported by a pinned profile, or a
    /// `core.` law under the legacy rule.
    pub(crate) fn law(&self, id: &str) -> bool {
        self.laws.contains(id) || self.legacy(id)
    }

    /// An interface or object type declared by an installed pinned member,
    /// or a `core.` name under the legacy rule.
    pub(crate) fn name(&self, name: &str) -> bool {
        self.names.contains(name) || self.legacy(name)
    }

    /// An installed artifact that is a pinned member (it may declare the
    /// profile's protected laws), or a `core.` artifact under the legacy
    /// rule.
    pub(crate) fn member(&self, artifact_id: &str) -> bool {
        self.members.contains(artifact_id) || self.legacy(artifact_id)
    }
}

/// Fast O(N) gate: whether `base` or `candidates` can produce any protected
/// profile pin or legacy `core.` protection. When `false`, every protection
/// predicate is guaranteed false and no pin defeat can be emitted.
pub(crate) fn has_protection_candidates(
    base: &[ArtifactEnvelope],
    candidates: &[ArtifactEnvelope],
) -> bool {
    base.iter()
        .any(|artifact| artifact.artifact_id.starts_with(LEGACY_CORE_PREFIX))
        || base.iter().chain(candidates).any(|artifact| {
            matches!(
                &artifact.payload,
                ArtifactPayload::BusinessPack(pack)
                    if pack
                        .extensions
                        .as_ref()
                        .is_some_and(|extensions| extensions.contains_key(PROFILE_SLOT))
            )
        })
}

/// Receipt-versioned admission: an installed base that predates profile pins
/// (it holds a `core.` artifact that no base pin lists) keeps the rule it was
/// admitted under, where every `core.` name and law is protected. Candidates
/// cannot change this: only the base decides it.
fn legacy_core(base: &[ArtifactEnvelope]) -> bool {
    let pinned: BTreeSet<String> = base
        .iter()
        .filter_map(parse_pin)
        .flat_map(|pin| pin.members.into_iter().map(|member| member.artifact_id))
        .collect();
    base.iter().any(|artifact| {
        artifact.artifact_id.starts_with(LEGACY_CORE_PREFIX)
            && parse_pin(artifact).is_none()
            && !pinned.contains(&artifact.artifact_id)
    })
}

fn declared_name(artifact: &ArtifactEnvelope) -> Option<String> {
    match decode_v2(artifact) {
        Decoded::Root(root) => match *root {
            EntityRoot::V2Interface(iface) => Some(iface.interface.name.as_str().to_owned()),
            EntityRoot::V2(object) => Some(object.object_type.name.as_str().to_owned()),
            EntityRoot::V2Extension(_)
            | EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Markings(_)
            | EntityRoot::V1(_) => None,
        },
        Decoded::NotV2 | Decoded::Invalid => None,
    }
}

fn pin_defeat(artifact: &ArtifactEnvelope, profile_id: &str, reason: String) -> Diagnostic {
    finding(
        codes::CONSTITUTIONAL_DEFEAT,
        artifact,
        "/payload",
        reason.clone(),
        Some(DiagnosticWitness::core_law_weakening(
            artifact.artifact_id.as_str(),
            artifact.artifact_id.as_str(),
            profile_id,
            reason,
        )),
    )
}

/// Collect and verify every profile pin installed in `base` or `candidates`.
pub(crate) fn protection(
    base: &[ArtifactEnvelope],
    candidates: &[ArtifactEnvelope],
    findings: &mut Vec<Diagnostic>,
) -> Protection {
    let mut installed: BTreeMap<&str, Vec<&ArtifactEnvelope>> = BTreeMap::new();
    for artifact in base.iter().chain(candidates) {
        installed
            .entry(artifact.artifact_id.as_str())
            .or_default()
            .push(artifact);
    }
    let mut protection = Protection {
        legacy_core: legacy_core(base),
        ..Protection::default()
    };
    for pin in base.iter().chain(candidates).filter_map(parse_pin) {
        let recomputed = profile_digest(&pin.profile_id, &pin.version, &pin.members, &pin.laws);
        if recomputed.as_deref() != Some(pin.digest.as_str()) {
            findings.push(pin_defeat(
                pin.artifact,
                &pin.profile_id,
                format!(
                    "profile pin {:?} does not match its digest; its members and laws stay protected",
                    pin.profile_id
                ),
            ));
        }
        protection.laws.extend(pin.laws);
        for member in &pin.members {
            protection.members.insert(member.artifact_id.clone());
            for artifact in installed
                .get(member.artifact_id.as_str())
                .into_iter()
                .flatten()
            {
                if artifact.version != member.version
                    || member_digest(artifact).as_deref() != Some(member.digest.as_str())
                {
                    findings.push(pin_defeat(
                        artifact,
                        &pin.profile_id,
                        format!(
                            "{:?} is pinned by profile {:?} at version {} and a fixed digest; an artifact with that id and other content cannot be installed",
                            member.artifact_id, pin.profile_id, member.version
                        ),
                    ));
                }
                if let Some(name) = declared_name(artifact) {
                    protection.names.insert(name);
                }
            }
        }
    }
    protection
}

/// Every law, invariant and normative rule id `artifact` declares exactly:
/// a law artifact's id, `<type>.<invariant>` for an interface's or object
/// type's invariants, and the law id of each `norn.normative/` norm.
fn declared_law_ids(artifact: &ArtifactEnvelope) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return ids;
    };
    if artifact.kind() == norn_ir::ArtifactKind::Law {
        ids.extend(text(&payload, "id"));
        return ids;
    }
    for key in ["interface", "objectType"] {
        let Some(declared) = payload.get(key) else {
            continue;
        };
        let Some(name) = text(declared, "name") else {
            continue;
        };
        for invariant in declared
            .get("invariants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = text(invariant, "id") {
                ids.insert(format!("{name}.{id}"));
            }
        }
    }
    for (slot, norms) in payload
        .get("extensions")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if !slot.starts_with("norn.normative/") {
            continue;
        }
        for norm in norms.as_array().into_iter().flatten() {
            if let Some(id) = norm.get("law").and_then(|law| text(law, "id")) {
                ids.insert(id);
            }
        }
    }
    ids
}

/// A composition that carries the profile slot but does not parse as a pin.
fn malformed_pin(artifact: &ArtifactEnvelope) -> bool {
    matches!(artifact.payload, ArtifactPayload::BusinessPack(_))
        && parse_pin(artifact).is_none()
        && serde_json::to_value(artifact.payload.to_json_value()).is_ok_and(|payload| {
            payload
                .get("extensions")
                .and_then(|extensions| extensions.get(PROFILE_SLOT))
                .is_some()
        })
}

/// What verified pins protect, for a caller that reports rather than
/// refuses (GRADE-1): a pin whose digest does not recompute contributes
/// nothing, only installed members at their pinned version and digest are
/// protected, and an exported law counts only when a verified member declares
/// exactly that law, invariant or norm. A malformed profile slot, a failed
/// verification and, once every member is installed and verified, an export
/// no member declares are each pushed to `findings` as a constitutional
/// defeat; with members missing, an export they may declare is just not
/// protected.
pub(crate) fn verified_protection(
    artifacts: &[ArtifactEnvelope],
    findings: &mut Vec<Diagnostic>,
) -> Protection {
    let mut installed: BTreeMap<&str, Vec<&ArtifactEnvelope>> = BTreeMap::new();
    for artifact in artifacts {
        installed
            .entry(artifact.artifact_id.as_str())
            .or_default()
            .push(artifact);
    }
    let mut protection = Protection::default();
    for artifact in artifacts.iter().filter(|artifact| malformed_pin(artifact)) {
        findings.push(pin_defeat(
            artifact,
            artifact.artifact_id.as_str(),
            format!(
                "{:?} carries a malformed {PROFILE_SLOT} slot; it protects nothing here",
                artifact.artifact_id
            ),
        ));
    }
    for pin in artifacts.iter().filter_map(parse_pin) {
        let recomputed = profile_digest(&pin.profile_id, &pin.version, &pin.members, &pin.laws);
        if recomputed.as_deref() != Some(pin.digest.as_str()) {
            findings.push(pin_defeat(
                pin.artifact,
                &pin.profile_id,
                format!(
                    "profile pin {:?} does not match its digest; it protects nothing here",
                    pin.profile_id
                ),
            ));
            continue;
        }
        let mut declared_laws: BTreeSet<String> = BTreeSet::new();
        let mut declared_names: BTreeSet<String> = BTreeSet::new();
        let mut verified_members = 0_usize;
        for member in &pin.members {
            for artifact in installed
                .get(member.artifact_id.as_str())
                .into_iter()
                .flatten()
            {
                if artifact.version != member.version
                    || member_digest(artifact).as_deref() != Some(member.digest.as_str())
                {
                    findings.push(pin_defeat(
                        artifact,
                        &pin.profile_id,
                        format!(
                            "{:?} does not match its pin in profile {:?} (version {} and a fixed digest); it is not protected",
                            member.artifact_id, pin.profile_id, member.version
                        ),
                    ));
                    continue;
                }
                protection.members.insert(member.artifact_id.clone());
                verified_members = verified_members.saturating_add(1);
                if let Some(name) = declared_name(artifact) {
                    declared_names.insert(name);
                }
                declared_laws.extend(declared_law_ids(artifact));
            }
        }
        let complete = verified_members == pin.members.len();
        for law in &pin.laws {
            if declared_laws.contains(law) {
                protection.laws.insert(law.clone());
            } else if complete {
                findings.push(pin_defeat(
                    pin.artifact,
                    &pin.profile_id,
                    format!(
                        "profile pin {:?} exports {law:?}, which no verified member declares; it is not protected",
                        pin.profile_id
                    ),
                ));
            }
        }
        protection.names.extend(declared_names);
    }
    protection
}
