use super::emit_v2::{self, Draft};
use super::laws::{self, LawCandidate, QuarantineCandidate};
use super::markings::{self, MarkingProposal};
use super::profiler::{self, TableProfile};
use super::relations::{self, JunctionTableDraft, LinkDraft};
use super::sample::{SAMPLE_LIMIT, SampleTable};
use super::steward::{self, StewardLedger};
use serde::Serialize;
use std::collections::BTreeSet;

const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct V2Report {
    pub typescript: String,
    datasets: Vec<TableProfile>,
    pub(super) links: Vec<LinkDraft>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    junction_tables: Vec<JunctionTableDraft>,
    pub(super) laws: Vec<LawCandidate>,
    markings: Vec<MarkingProposal>,
    quarantine: Vec<QuarantineCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steward: Option<StewardLedger>,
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
            let entity = super::unique(&profiler::pascal(&sample.name), "", &mut used);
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
            law.id = super::unique(&law.id, "_", &mut used);
            all.push(law);
        }
    }
    all
}

fn warnings(
    tables: &[TableProfile],
    laws: &[LawCandidate],
    markings: bool,
    steward: Option<&StewardLedger>,
) -> Vec<String> {
    let mut warnings = vec![format!(
        "Types, keys, links, laws and markings are inferred from at most {SAMPLE_LIMIT} sampled rows per dataset. Review every proposal."
    )];
    warnings.push(
        "Draft summaries count rows. Declare grain, units and additivity before summing a measure."
            .into(),
    );
    warnings.extend(tables.iter().filter(|t| t.truncated).map(|table| {
        format!(
            "{} has more rows than the sample; evidence counts cover the sample only.",
            table.dataset
        )
    }));
    for table in tables {
        for column in &table.columns {
            if column.ambiguous_date_format {
                warnings.push(format!(
                    "{}.{} has ambiguous slash date order (MM/DD/YYYY vs DD/MM/YYYY) and was kept as text.",
                    table.dataset, column.name
                ));
            }
            if column.mixed_date_formats {
                warnings.push(format!(
                    "{}.{} contains mixed date formats and was kept as text.",
                    table.dataset, column.name
                ));
            }
            if column.type_outlier_rows > 0 {
                warnings.push(format!(
                    "{}.{} inferred as {} with {} dirty outlier row(s) routed to QuarantineRow.",
                    table.dataset,
                    column.name,
                    column.kind.as_str(),
                    column.type_outlier_rows
                ));
            }
        }
    }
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
    if let Some(ledger) = steward {
        let counts = ledger.counts();
        if counts.incompatible > 0 {
            warnings.push(format!(
                "{} previously certified steward proposal(s) were invalidated to incompatible due to upstream schema or digest drift.",
                counts.incompatible
            ));
        }
    }
    warnings
}

fn redact_pii_samples(
    tables: &mut [TableProfile],
    markings: &[MarkingProposal],
    links: &mut [LinkDraft],
) -> BTreeSet<String> {
    let mut private_keys = BTreeSet::new();
    let mut sensitive = BTreeSet::new();
    for marking in markings {
        if marking.category != "pii" {
            continue;
        }
        let (table_idx, col_idx) = marking.source;
        sensitive.insert(marking.source);
        let Some(table) = tables.get_mut(table_idx) else {
            continue;
        };
        if table.key_index == Some(col_idx) || table.primary_key.contains(&marking.column) {
            private_keys.insert(table.dataset.clone());
        }
        if table
            .lifecycle
            .as_ref()
            .is_some_and(|l| l.column == marking.column)
        {
            table.lifecycle = None;
        }
        if let Some(column) = table.columns.get_mut(col_idx) {
            column.numeric_stats = None;
            column.top_values.clear();
            column.sample_outlier_values.clear();
            column.literals.clear();
        }
    }
    for link in links {
        if link
            .source_columns
            .iter()
            .any(|&col| sensitive.contains(&(link.source.0, col)))
        {
            link.sample_orphan_values.clear();
        }
    }
    private_keys
}

fn analyze_inner(
    namespace: &str,
    samples: Vec<SampleTable>,
    existing_steward: Option<StewardLedger>,
    steward_mode: bool,
) -> Result<V2Report, String> {
    if !valid_namespace(namespace) {
        return Err("namespace must contain dot-separated lowercase identifier segments".into());
    }
    let mut tables = profiles(samples)?;
    let mut links = relations::discover(&tables);
    let junction_tables = relations::detect_junctions(&tables, &links);
    let junction_names: BTreeSet<&str> = junction_tables
        .iter()
        .map(|junction| junction.dataset.as_str())
        .collect();
    for table in &mut tables {
        table.is_junction = junction_names.contains(table.dataset.as_str());
    }
    relations::assign_members(&tables, &mut links);
    let linked: BTreeSet<(usize, usize)> = links
        .iter()
        .filter(|link| !link.is_composite() && link.confidence == "high")
        .map(|link| link.source)
        .collect();
    let markings = markings::detect(namespace, &tables, &links);
    let private_keys = redact_pii_samples(&mut tables, &markings, &mut links);
    let mut laws = mine_laws(&tables, &linked);
    for law in &mut laws {
        if private_keys.contains(&law.dataset) {
            law.sample_violation_ids.clear();
        }
    }
    let mut quarantine = laws::quarantine(&laws);
    quarantine.extend(laws::orphans(&links));
    quarantine.extend(laws::type_outliers(&tables));
    for candidate in &mut quarantine {
        if private_keys.contains(&candidate.dataset) {
            candidate.row_ids.clear();
        }
    }
    let steward = if steward_mode {
        let ledger = steward::reconcile(
            namespace,
            existing_steward,
            &tables,
            &links,
            &laws,
            &markings,
        )?;
        relations::assign_members_with(&tables, &mut links, |link| ledger.link_is_active(link));
        Some(ledger)
    } else {
        None
    };
    let draft = Draft {
        namespace,
        tables: &tables,
        links: &links,
        laws: &laws,
        markings: &markings,
        quarantine: &quarantine,
        steward: steward.as_ref(),
    };
    let source = emit_v2::emit(&draft)?;
    if source.len() > MAX_SOURCE_BYTES {
        return Err("draft exceeds the 4 MiB authoring source limit".into());
    }
    let typescript =
        norn_authoring::format_ts("/draft.ts", &source).map_err(|error| error.to_string())?;
    Ok(V2Report {
        typescript,
        warnings: warnings(&tables, &laws, !markings.is_empty(), steward.as_ref()),
        datasets: tables,
        links,
        junction_tables,
        laws,
        markings,
        quarantine,
        steward,
    })
}

pub(super) fn analyze(namespace: &str, samples: Vec<SampleTable>) -> Result<V2Report, String> {
    analyze_inner(namespace, samples, None, false)
}

pub(super) fn analyze_with_steward(
    namespace: &str,
    samples: Vec<SampleTable>,
    existing_steward: Option<StewardLedger>,
) -> Result<V2Report, String> {
    analyze_inner(namespace, samples, existing_steward, true)
}
