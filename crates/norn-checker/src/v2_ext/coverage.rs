//! Source assertions for universal write laws. Every mapping must cover the
//! observed type. A missing assertion leaves it open, even beside a closed one.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::closure::Watermark;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value;

use super::{EXT, Site, World, array, at, decode, each_op, laws, payload_json};
use crate::consistency::lcwa::{
    ClosureMode, CompletenessEnvelope, ConnectorCoverage, LcwaCheckInput, LcwaConsumer,
    LcwaConsumerKind, LcwaQueryOp, LcwaRead, MISSING_ENVELOPE, ZERO_MAX_LAG, check_lcwa,
};

/// All mappings for a type must agree on completeness.
pub type Sources = BTreeMap<String, Vec<Option<Watermark>>>;

/// Decode mapped sources, preserving missing evidence.
///
/// # Errors
/// Returns the connector and mapping pointer for an invalid assertion.
pub fn sources<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> Result<Sources, (&'a str, String, &'static str)> {
    let mut sources = Sources::new();
    for artifact in artifacts
        .into_iter()
        .filter(|a| a.kind() == ArtifactKind::Connector)
    {
        let payload = payload_json(artifact);
        for (index, mapping) in array(at(&payload, "/mappings")).iter().enumerate() {
            let Some(target) = mapping.get("targetObjectKind").and_then(Value::as_str) else {
                continue;
            };
            let invalid = |code| {
                (
                    artifact.artifact_id.as_str(),
                    format!("/payload/mappings/{index}"),
                    code,
                )
            };
            let watermark = match (mapping.get("coverage"), mapping.get("completeFor")) {
                (None, None) => None,
                (Some(Value::String(mode)), None) if mode == "partial" => None,
                (None, Some(raw)) => {
                    let envelope: Watermark = serde_json::from_value(raw.clone())
                        .map_err(|_error| invalid(MISSING_ENVELOPE))?;
                    if envelope.max_lag_ms == 0 {
                        return Err(invalid(ZERO_MAX_LAG));
                    }
                    Some(envelope)
                }
                _ => return Err(invalid(MISSING_ENVELOPE)),
            };
            sources
                .entry(target.to_owned())
                .or_default()
                .push(watermark);
        }
    }
    Ok(sources)
}

/// Connector-only overlays can open installed laws. Keep policies local to
/// their declarations even when two artifacts use the same rule id.
pub(super) fn check(
    declared: &[(&ArtifactEnvelope, Value)],
    world: &World,
    out: &mut Vec<crate::Diagnostic>,
) {
    let sources = match sources(declared.iter().map(|(artifact, _)| *artifact)) {
        Ok(sources) if sources.is_empty() => return,
        Ok(sources) => sources,
        Err((artifact, pointer, code)) => {
            Site { artifact, out }.push(
                code,
                &pointer,
                "Declare partial coverage or completeFor with asOf and a positive maxLagMs".into(),
            );
            return;
        }
    };
    let mut input = LcwaCheckInput::default();
    for (object_type, mappings) in sources {
        for (index, watermark) in mappings.into_iter().enumerate() {
            input.policy.connectors.push(ConnectorCoverage {
                connector_id: index.to_string(),
                object_type: object_type.clone(),
                mode: if watermark.is_some() {
                    ClosureMode::Closed
                } else {
                    ClosureMode::Partial
                },
                envelope: watermark.map(|w| CompletenessEnvelope {
                    filter_expr: None,
                    max_lag_ms: w.max_lag_ms,
                }),
            });
        }
    }
    for (artifact, payload) in declared {
        for (pointer, raw) in laws(at(payload, EXT)) {
            let Ok(rule) = decode(&raw) else { continue };
            let aliases: BTreeMap<_, _> = rule
                .slice
                .iter()
                .map(|s| (s.name.as_str(), s.object_type.as_str()))
                .collect();
            let mut types: BTreeSet<_> = aliases.values().copied().collect();
            if let Some(core) = &rule.program {
                each_op(core, &mut |op| {
                    let (super::Op::Read { path } | super::Op::Exists { path }) = op else {
                        return;
                    };
                    let Some(mut ty) = aliases.get(path.alias.as_str()).copied() else {
                        return;
                    };
                    for hop in &path.hops {
                        let Some(target) = world
                            .objects
                            .get(ty)
                            .and_then(|o| o.get("links"))
                            .and_then(|links| links.get(hop.as_str()))
                            .and_then(|link| link.get("target"))
                            .and_then(Value::as_str)
                        else {
                            break;
                        };
                        types.insert(target);
                        ty = target;
                    }
                });
            }
            input.policy.law_policies.clear();
            if let norn_ir::v2::closure::LawPolicy::Explicit(policy) = rule.on_unknown {
                input
                    .policy
                    .law_policies
                    .insert(rule.rule_id.clone(), policy);
            }
            input.consumers = vec![LcwaConsumer {
                id: rule.rule_id,
                kind: LcwaConsumerKind::WriteLaw,
                reads: types
                    .into_iter()
                    .map(|ty| LcwaRead {
                        op: LcwaQueryOp::ForAll,
                        object_type: ty.to_owned(),
                        property: None,
                    })
                    .collect(),
            }];
            for finding in check_lcwa(&input) {
                let message = format!(
                    "{} reads incomplete {} rows. Declare onUnknown as refuse or require_approval",
                    finding.subject, finding.object_type
                );
                Site {
                    artifact: &artifact.artifact_id,
                    out,
                }
                .push(finding.code, &pointer, message);
            }
        }
    }
}
