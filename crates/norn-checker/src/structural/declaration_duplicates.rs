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
        ArtifactKind::Entity
        | ArtifactKind::Relation
        | ArtifactKind::Connector
        | ArtifactKind::Widget
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Policy
        | ArtifactKind::Derived
        | ArtifactKind::SourceSchema
        | ArtifactKind::Mapping
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model => None,
    }
}

fn waivers(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BTreeMap<(IrSurface, String, String), String> {
    let mut waivers = BTreeMap::new();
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
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|v| v.get("norn.structural/1"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|v| v.get("distinctFrom"))
            .and_then(norn_ir::JsonValue::as_array)
        else {
            continue;
        };
        let reviewed = artifact.kind() == ArtifactKind::Setting
            && root
                .get("review")
                .and_then(norn_ir::JsonValue::as_object)
                .is_some_and(|r| {
                    matches!(
                        r.get("state").and_then(norn_ir::JsonValue::as_string),
                        Some("approved" | "active")
                    ) && r
                        .get("reviewedBy")
                        .and_then(norn_ir::JsonValue::as_string)
                        .is_some_and(|s| !s.trim().is_empty())
                });
        let attached = unit(artifact);
        let pinned = |id: &str| {
            let item = *by_id.get(id)?;
            (item.scope == artifact.scope
                && artifact.dependencies.iter().any(|d| {
                    d.required
                        && d.artifact_id == id
                        && d.kind == item.kind()
                        && d.version.as_deref() == Some(item.version.as_str())
                }))
            .then(|| unit(item))
            .flatten()
        };
        for row in rows.iter().filter_map(norn_ir::JsonValue::as_object) {
            let field = |key| row.get(key).and_then(norn_ir::JsonValue::as_string);
            let Some(reason) = field("reason").map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(target) = field("target") else {
                continue;
            };
            let pair = if reviewed {
                field("owner")
                    .and_then(pinned)
                    .zip(pinned(target))
                    .filter(|((left, _), (right, _))| left == right)
                    .map(|((surface, owner), (_, other))| (surface, owner, other))
            } else {
                attached
                    .clone()
                    .map(|(surface, owner)| (surface, owner, target.to_owned()))
            };
            if let Some((surface, owner, other)) = pair
                && owner != other
            {
                waivers.insert((surface, owner, other), reason.to_owned());
            }
        }
    }
    waivers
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
