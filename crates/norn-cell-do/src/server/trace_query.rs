use norn_api::question_routes::{TraceBucket, TraceQuery, TraceReplay, TraceScope};
use norn_api::refusal::Refusal;

use super::parse;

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
