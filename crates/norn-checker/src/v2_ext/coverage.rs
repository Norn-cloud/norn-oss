#![doc = " Source assertions for universal write laws. Every mapping must cover the"]
#![doc = " observed type. A missing assertion leaves it open, even beside a closed one."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::closure::Watermark;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value;

use super::{Site, World, array, at, decode, each_op, laws, payload_json};

const MISSING_ENVELOPE: &str = "lcwa.connector.missing_envelope";
const ZERO_MAX_LAG: &str = "lcwa.connector.zero_max_lag";
const UNHANDLED_UNKNOWN: &str = "lcwa.law.unhandled_unknown";

#[doc = " All mappings for a type must agree on completeness."]
pub type Sources = BTreeMap<String, Vec<Option<Watermark>>>;

#[doc = " Decode mapped sources, preserving missing evidence."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns the connector and mapping pointer for an invalid assertion."]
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

#[doc = " Connector-only overlays can open installed laws. Keep policies local to"]
#[doc = " their declarations even when two artifacts use the same rule id."]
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
    let open_types: BTreeSet<&str> = sources
        .iter()
        .filter(|(_, watermarks)| {
            watermarks
                .iter()
                .any(|w| w.as_ref().is_none_or(|env| env.max_lag_ms == 0))
        })
        .map(|(ty, _)| ty.as_str())
        .collect();
    if open_types.is_empty() {
        return;
    }
    for (artifact, payload) in declared {
        for (pointer, raw) in laws(payload) {
            let Ok(rule) = decode(&raw) else { continue };
            if matches!(
                rule.on_unknown,
                norn_ir::v2::closure::LawPolicy::Explicit(_)
            ) {
                continue;
            }
            let aliases: BTreeMap<_, _> = rule
                .slice
                .iter()
                .map(|s| (s.name.as_str(), s.object_type.as_str()))
                .collect();
            let mut types: BTreeSet<_> = aliases.values().copied().collect();
            each_op(&rule.program, &mut |op| {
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
            for ty in types.into_iter().filter(|ty| open_types.contains(ty)) {
                Site {
                    artifact: &artifact.artifact_id,
                    out,
                }
                .push(
                    UNHANDLED_UNKNOWN,
                    &pointer,
                    format!(
                        "{} reads incomplete {ty} rows. Declare onUnknown as refuse or require_approval",
                        rule.rule_id
                    ),
                );
            }
        }
    }
}
