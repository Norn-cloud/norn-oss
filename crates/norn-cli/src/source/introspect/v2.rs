use super::emit_v2::{self, Draft};
use super::laws::{self, LawCandidate, QuarantineCandidate};
use super::markings::{self, MarkingProposal};
use super::profiler::{self, TableProfile};
use super::relations::{self, LinkDraft};
use super::sample::{SAMPLE_LIMIT, SampleTable};
use serde::Serialize;
use std::collections::BTreeSet;

const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct V2Report {
    pub typescript: String,
    datasets: Vec<TableProfile>,
    links: Vec<LinkDraft>,
    laws: Vec<LawCandidate>,
    markings: Vec<MarkingProposal>,
    quarantine: Vec<QuarantineCandidate>,
    warnings: Vec<String>,
}

fn valid_namespace(namespace: &str) -> bool {
    namespace.split('.').all(profiler::is_member)
}

fn profiles(mut samples: Vec<SampleTable>) -> Result<Vec<TableProfile>, String> {
    if samples.is_empty() || samples.len() > 128 {
        return Err("introspection requires between 1 and 128 datasets".into());
    }
    samples.sort_by(|left, right| left.name.cmp(&right.name));
    let names: BTreeSet<&str> = samples.iter().map(|sample| sample.name.as_str()).collect();
    if names.len() != samples.len() {
        return Err("duplicate native dataset name".into());
    }
    if let Some(wide) = samples.iter().find(|sample| sample.columns.len() > 256) {
        return Err(format!("{} exceeds 256 columns", wide.name));
    }
    let mut used: BTreeSet<String> = ["QuarantineRow", "Norn", "T", "E", "Agg"]
        .map(str::to_owned)
        .into();
    Ok(samples
        .into_iter()
        .map(|sample| {
            let entity = super::draft::unique(&profiler::pascal(&sample.name), "", &mut used);
            profiler::profile(sample, entity)
        })
        .collect())
}

fn mine_laws(tables: &[TableProfile], linked: &BTreeSet<(usize, usize)>) -> Vec<LawCandidate> {
    let mut used = BTreeSet::new();
    let mut all = Vec::new();
    for (index, table) in tables.iter().enumerate() {
        let lifecycle = table
            .lifecycle
            .as_ref()
            .and_then(|lifecycle| table.column(&lifecycle.column));
        let excluded: BTreeSet<usize> = linked
            .iter()
            .filter(|(owner, _)| *owner == index)
            .map(|(_, column)| *column)
            .chain(table.key_index)
            .chain(lifecycle)
            .collect();
        for mut law in laws::mine(table, index, &excluded) {
            law.id = super::draft::unique(&law.id, "_", &mut used);
            all.push(law);
        }
    }
    all
}

fn warnings(tables: &[TableProfile], laws: &[LawCandidate], markings: bool) -> Vec<String> {
    let mut warnings = vec![format!(
        "Types, keys, links, laws and markings are inferred from at most {SAMPLE_LIMIT} sampled rows per dataset. Review every proposal."
    )];
    warnings.extend(tables.iter().filter(|t| t.truncated).map(|table| {
        format!(
            "{} has more rows than the sample; evidence counts cover the sample only.",
            table.dataset
        )
    }));
    if markings {
        warnings.push(
            "Sensitivity markings come from column names and value patterns. Confirm them with a privacy reviewer.".into(),
        );
    }
    let pending = laws.iter().filter(|law| !law.enforced).count();
    if pending > 0 {
        warnings.push(format!(
            "{pending} law proposals have violations or nullable operands and are emitted as review comments."
        ));
    }
    warnings
}

/// Build an evidence-backed v2 authoring draft from sampled datasets.
///
/// # Errors
/// Returns an error for an invalid namespace, absent or ambiguous datasets, or an oversized draft.
pub(in crate::source) fn analyze(
    namespace: &str,
    samples: Vec<SampleTable>,
) -> Result<V2Report, String> {
    if !valid_namespace(namespace) {
        return Err("namespace must contain dot-separated lowercase identifier segments".into());
    }
    let tables = profiles(samples)?;
    let mut links = relations::discover(&tables);
    relations::assign_members(&tables, &mut links);
    let linked: BTreeSet<(usize, usize)> = links
        .iter()
        .filter(|link| link.confidence == "high")
        .map(|link| link.source)
        .collect();
    let laws = mine_laws(&tables, &linked);
    let markings = markings::detect(namespace, &tables, &linked);
    let mut quarantine = laws::quarantine(&laws);
    quarantine.extend(laws::orphans(&links));
    let draft = Draft {
        namespace,
        tables: &tables,
        links: &links,
        laws: &laws,
        markings: &markings,
        quarantine: &quarantine,
    };
    let source = emit_v2::emit(&draft)?;
    if source.len() > MAX_SOURCE_BYTES {
        return Err("draft exceeds the 4 MiB authoring source limit".into());
    }
    let typescript =
        norn_authoring::format_ts("/draft.ts", &source).map_err(|error| error.to_string())?;
    Ok(V2Report {
        typescript,
        warnings: warnings(&tables, &laws, !markings.is_empty()),
        datasets: tables,
        links,
        laws,
        markings,
        quarantine,
    })
}
