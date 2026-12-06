use norn_api::question_routes::{TraceBucket, TraceQuery, TraceReplay, TraceScope};
use norn_api::refusal::Refusal;

use super::parse;

/// What `/v1/transforms/{transform}/…` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransformLeaf<'p> {
    Rows,
    Lineage(&'p str),
    Plan,
}

/// The transform id and leaf of a `/v1/transforms/...` path.
pub(super) fn transform_path(path: &str) -> Option<(&str, TransformLeaf<'_>)> {
    let rest = path.strip_prefix("/v1/transforms/")?;
    let mut segments = rest.split('/');
    let transform = segments.next().filter(|id| !id.is_empty())?;
    let leaf = match (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) {
        (Some("rows"), None, None, None) => TransformLeaf::Rows,
        (Some("plan"), None, None, None) => TransformLeaf::Plan,
        (Some("rows"), Some(row), Some("lineage"), None) if !row.is_empty() => {
            TransformLeaf::Lineage(row)
        }
        _ => return None,
    };
    Some((transform, leaf))
}

/// The transform id of a `/v1/transforms/{transform}:refresh` path.
pub(super) fn transform_refresh_path(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/transforms/")?
        .strip_suffix(":refresh")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

pub(super) fn trace_query(query: &str) -> Result<TraceQuery, Refusal> {
    let mut fields = parse(
        query,
        &[
            "orgId",
            "environmentId",
            "lineageRef",
            "bucket",
            "knownAsOf",
            "nowMs",
        ],
    )?;
    let mut number = |name: &str| {
        fields
            .remove(name)
            .map(|text| {
                text.parse::<u64>()
                    .map_err(|_invalid| Refusal::invalid(format!("{name} is not a whole number")))
            })
            .transpose()
    };
    let known_as_of = number("knownAsOf")?;
    let now_ms = number("nowMs")?;
    Ok(TraceQuery {
        scope: TraceScope {
            org_id: fields.remove("orgId"),
            environment_id: fields.remove("environmentId"),
        },
        target: TraceBucket {
            lineage_ref: fields.remove("lineageRef"),
            bucket: fields.remove("bucket"),
        },
        replay: TraceReplay {
            known_as_of,
            now_ms,
        },
    })
}
