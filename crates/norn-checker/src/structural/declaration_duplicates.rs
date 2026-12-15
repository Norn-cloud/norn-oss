//! Declaration-level duplicates across actions, rules and laws.

use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue};

use super::duplicates::NON_TRIVIAL_NEAR_DUPLICATE_BPS;
use super::{
    BaseMatch, IrSurface, NearDuplicateMatch, NonTrivialDuplicate, NonTrivialDuplicateKind as Kind,
    StructuralCluster,
};

const fn included(surface: IrSurface) -> bool {
    matches!(
        surface,
        IrSurface::Action | IrSurface::Decision | IrSurface::Law
    )
}

fn unit(artifact: &ArtifactEnvelope) -> Option<(IrSurface, String)> {
    if artifact.kind() == ArtifactKind::Action {
        Some((
            IrSurface::Action,
            crate::core_preservation::decode_action(artifact)?.action_id,
        ))
    } else if artifact.kind() == ArtifactKind::Rule {
        Some((IrSurface::Decision, artifact.artifact_id.clone()))
    } else if artifact.kind() == ArtifactKind::Law {
        Some((
            IrSurface::Law,
            crate::core_preservation::decode_law(artifact)?.id,
        ))
    } else {
        None
    }
}

fn has_pinned_dep(artifact: &ArtifactEnvelope, item: &ArtifactEnvelope, id: &str) -> bool {
    artifact.dependencies.iter().any(|d| {
        d.required
            && d.artifact_id == id
            && d.kind == item.kind()
            && d.version.as_deref() == Some(item.version.as_str())
    })
}

fn waivers(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BTreeMap<(IrSurface, String, String), String> {
    let mut out = BTreeMap::new();
    let by_id: BTreeMap<_, _> = base
        .iter()
        .chain(artifacts)
        .map(|a| (a.artifact_id.as_str(), a))
        .collect();
    for artifact in by_id.values().copied() {
        let payload = artifact.payload.to_json_value();
        let Some(root) = payload.as_object() else {
            continue;
        };
        let Some(rows) = root
            .get("extensions")
            .and_then(JsonValue::as_object)
            .and_then(|v| v.get("norn.structural/1"))
            .and_then(JsonValue::as_object)
            .and_then(|v| v.get("distinctFrom"))
            .and_then(JsonValue::as_array)
        else {
            continue;
        };
        let reviewed = artifact.kind() == ArtifactKind::Setting
            && root
                .get("review")
                .and_then(JsonValue::as_object)
                .is_some_and(|r| {
                    matches!(
                        r.get("state").and_then(JsonValue::as_string),
                        Some("approved" | "active")
                    ) && r
                        .get("reviewedBy")
                        .and_then(JsonValue::as_string)
                        .is_some_and(|s| !s.trim().is_empty())
                });
        let attached = unit(artifact);
        let pinned = |id: &str| {
            let item = *by_id.get(id)?;
            (item.scope == artifact.scope && has_pinned_dep(artifact, item, id))
                .then(|| unit(item))
                .flatten()
        };
        for row in rows.iter().filter_map(JsonValue::as_object) {
            let field = |k| row.get(k).and_then(JsonValue::as_string);
            let (Some(reason), Some(target)) = (
                field("reason").map(str::trim).filter(|s| !s.is_empty()),
                field("target"),
            ) else {
                continue;
            };
            let pair = if reviewed {
                field("owner")
                    .and_then(pinned)
                    .zip(pinned(target))
                    .filter(|((l, _), (r, _))| l == r)
                    .map(|((surface, owner), (_, other))| (surface, owner, other))
            } else {
                attached
                    .clone()
                    .map(|(surface, owner)| (surface, owner, target.to_owned()))
            };
            if let Some((surface, owner, other)) = pair
                && owner != other
            {
                out.insert((surface, owner, other), reason.to_owned());
            }
        }
    }
    out
}

pub(super) fn findings(
    artifacts: &[ArtifactEnvelope],
    base_artifacts: &[ArtifactEnvelope],
    clusters: &[StructuralCluster],
    near: &[NearDuplicateMatch],
    base: &[BaseMatch],
) -> Vec<NonTrivialDuplicate> {
    let waivers = waivers(artifacts, base_artifacts);
    let mut out = Vec::new();
    let mut add = |surface: IrSurface, kind: Kind, left: &str, right: &str, score| {
        let reason = waivers
            .get(&(surface, left.into(), right.into()))
            .or_else(|| {
                (kind != Kind::BaseDuplicate)
                    .then(|| waivers.get(&(surface, right.into(), left.into())))
                    .flatten()
            })
            .cloned();
        out.push(NonTrivialDuplicate::new(
            kind,
            left,
            right,
            score,
            reason,
            format!(
                "Compare {} declarations {left} and {right} for consolidation.",
                surface.as_str()
            ),
        ));
    };
    for cluster in clusters.iter().filter(|c| included(c.surface)) {
        if let Some((rep, others)) = cluster.members.split_first() {
            for other in others {
                add(cluster.surface, Kind::CandidateExact, rep, other, 10_000);
            }
        }
    }
    for m in near
        .iter()
        .filter(|m| included(m.surface) && m.similarity_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS)
    {
        add(
            m.surface,
            Kind::CandidateNear,
            &m.left_id,
            &m.right_id,
            m.similarity_bps,
        );
    }
    for m in base.iter().filter(|m| {
        included(m.surface)
            && m.candidate_id != m.base_id
            && m.similarity_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
            && m.base_coverage_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
    }) {
        add(
            m.surface,
            Kind::BaseDuplicate,
            &m.candidate_id,
            &m.base_id,
            m.similarity_bps,
        );
    }
    out
}
