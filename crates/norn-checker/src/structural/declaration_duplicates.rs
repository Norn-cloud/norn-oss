//! Declaration-level duplicates across actions, rules and laws.
use super::duplicates::NON_TRIVIAL_NEAR_DUPLICATE_BPS;
use super::{
    BaseMatch, IrSurface, NearDuplicateMatch, NonTrivialDuplicate, NonTrivialDuplicateKind as Kind,
    StructuralCluster,
};
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use std::collections::BTreeMap;

fn included(surface: IrSurface) -> bool {
    matches!(
        surface,
        IrSurface::Action | IrSurface::Decision | IrSurface::Law
    )
}

fn unit(artifact: &ArtifactEnvelope) -> Option<(IrSurface, String)> {
    match artifact.kind() {
        ArtifactKind::Action => Some((
            IrSurface::Action,
            crate::core_preservation::decode_action(artifact)?.action_id,
        )),
        ArtifactKind::Rule => Some((IrSurface::Decision, artifact.artifact_id.clone())),
        ArtifactKind::Law => Some((
            IrSurface::Law,
            crate::core_preservation::decode_law(artifact)?.id,
        )),
        _ => None,
    }
}

fn waivers(artifacts: &[ArtifactEnvelope]) -> BTreeMap<(IrSurface, String, String), String> {
    let mut waivers = BTreeMap::new();
    for artifact in artifacts {
        let Some((surface, owner)) = unit(artifact) else {
            continue;
        };
        let payload = artifact.payload.to_json_value();
        let Some(rows) = payload
            .as_object()
            .and_then(|v| v.get("extensions"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|v| v.get("norn.structural/1"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|v| v.get("distinctFrom"))
            .and_then(norn_ir::JsonValue::as_array)
        else {
            continue;
        };
        for row in rows.iter().filter_map(norn_ir::JsonValue::as_object) {
            if let (Some(target), Some(reason)) = (
                row.get("target").and_then(norn_ir::JsonValue::as_string),
                row.get("reason").and_then(norn_ir::JsonValue::as_string),
            ) {
                if target != owner && !reason.trim().is_empty() {
                    waivers.insert(
                        (surface, owner.clone(), target.into()),
                        reason.trim().into(),
                    );
                }
            }
        }
    }
    waivers
}

pub(super) fn findings(
    artifacts: &[ArtifactEnvelope],
    clusters: &[StructuralCluster],
    near: &[NearDuplicateMatch],
    base: &[BaseMatch],
) -> Vec<NonTrivialDuplicate> {
    let waivers = waivers(artifacts);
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
        out.push(NonTrivialDuplicate {
            kind,
            left_id: left.into(),
            right_id: right.into(),
            similarity_bps: score,
            waived: reason.is_some(),
            waiver_reason: reason,
            suggestion: format!(
                "Compare {} declarations {left} and {right} for consolidation.",
                surface.as_str()
            ),
        });
    };
    for cluster in clusters.iter().filter(|c| included(c.surface)) {
        if let Some((representative, others)) = cluster.members.split_first() {
            for other in others {
                add(
                    cluster.surface,
                    Kind::CandidateExact,
                    representative,
                    other,
                    10_000,
                );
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
            && m.base_coverage_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
    }) {
        add(
            m.surface,
            Kind::BaseDuplicate,
            &m.candidate_id,
            &m.base_id,
            m.base_coverage_bps,
        );
    }
    out
}
