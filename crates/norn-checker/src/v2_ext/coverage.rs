use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::entity_v2::object::ObjectTypeName;
use norn_ir::v2::closure::Watermark;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value;

use super::{Site, World, array, at, decode, laws, payload_json};

const MISSING_ENVELOPE: &str = "lcwa.connector.missing_envelope";
const ZERO_MAX_LAG: &str = "lcwa.connector.zero_max_lag";
const UNHANDLED_UNKNOWN: &str = "lcwa.law.unhandled_unknown";

pub type Sources = BTreeMap<String, Vec<Option<Watermark>>>;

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
                .map(|s| {
                    (
                        s.name.as_str(),
                        ObjectTypeName(s.object_type.as_str().to_owned()),
                    )
                })
                .keyed();
            let mut types: BTreeSet<_> = aliases.values().cloned().collect();
            rule.program.each_op(&mut |op| {
                let (super::Op::Read { path } | super::Op::Exists { path }) = op else {
                    return;
                };
                let Some(start) = aliases.get(path.alias.as_str()) else {
                    return;
                };
                for hops in 1..=path.hops.len() {
                    let mut path = path.clone();
                    path.hops.truncate(hops);
                    let Some(stages) = world.stages(start, &path, &world.types) else {
                        break;
                    };
                    types.extend(stages.into_iter().flatten());
                }
            });
            for ty in types.iter().map(ObjectTypeName::as_str) {
                if !open_types.contains(ty) {
                    continue;
                }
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
