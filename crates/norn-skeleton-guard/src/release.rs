use std::collections::BTreeSet;
use std::path::Path;

mod examples;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub package: &'static str,
    pub target: Option<&'static str>,
    pub test: &'static str,
}

impl Row {
    #[must_use]
    pub fn binary(self) -> String {
        self.target.map_or_else(
            || self.package.to_owned(),
            |target| format!("{}::{target}", self.package),
        )
    }
}

#[derive(Clone, Copy)]
pub enum Evidence {
    Verus(&'static str),
    Spock(&'static str),
    Stateright(Row),
    Property(Row),
    Oracle(Row),
    Insta(Row, &'static str),
    Lint(&'static str),
    Example(Row),
}

macro_rules! registry {
    ($($id:ident => $entry:expr,)+) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Primitive { $($id),+ }
        impl Primitive {
            const ALL: &[Self] = &[$(Self::$id),+];
            fn entry(self) -> (&'static str, &'static str, &'static str, Evidence) {
                match self { $(Self::$id => $entry),+ }
            }
        }
    };
}

registry! {
    Values => ("01 Values/identity", "Exact decimal canonicalization", "Complete unit/profile coverage", Evidence::Example(Row { package: "norn-ir", target: Some("suites"), test: "runtime_values::golden_decimals_are_exact_and_canonical" })),
    Concepts => ("02 Concept graph", "Typed links and deletion integrity", "Complete concept/meta-ontology authoring", Evidence::Example(Row { package: "norn-cell", target: Some("suites"), test: "cell_host::link_pins_and_deletes_use_concrete_endpoint_identity" })),
    Query => ("03 Query/compute", "Bounded scans refuse decode overflow", "Full exact/IVM/OLAP correspondence", Evidence::Example(Row { package: "norn-cell", target: None, test: "suites::reactive_query::oversized_candidate_is_refused_before_decoding" })),
    Transactions => ("04 Transactions", "Commit and outbox enqueue are atomic", "Complete synchronous writer closure", Evidence::Property(Row { package: "norn-cell", target: Some("suites"), test: "cell_host::faulted_hosts_refine_the_cell_model" })),
    Laws => ("05 Laws/authority", "Missing law types/bindings refuse", "Complete per-writer generated proof dispatch", Evidence::Example(Row { package: "norn-checker", target: Some("suites"), test: "law_ir::law_types_and_absent_bindings_fail_closed" })),
    Composition => ("06 Composition/config", "External releases must be pinned", "Full retained-law composition and governed parameter execution", Evidence::Example(Row { package: "norn-checker", target: Some("suites"), test: "ontology_pack::ontology_pack_rejects_floating_external_releases" })),
    Boundary => ("07 World boundary", "Unfinished claims reopen as outcome-unknown", "Full reconciliation/compensation contract", Evidence::Property(Row { package: "norn-cell", target: Some("suites"), test: "cell_host::deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen" })),
    Worlds => ("08 Worlds/projections", "Root tombstones stay world-scoped", "Complete historical/restatement/lineage qualification", Evidence::Example(Row { package: "norn-cell", target: None, test: "suites::reactive_query::tombstones_in_another_world_do_not_hide_root_rows" })),
}

fn artifact(root: &Path, path: &str) -> Result<(), String> {
    if !root.join(path).is_file() {
        return Err(format!("missing release artifact {path}"));
    }
    Ok(())
}

impl Evidence {
    fn row(self, root: &Path, primitive: Primitive) -> Result<Option<Row>, String> {
        match self {
            Self::Example(row) => {
                if !examples::EXAMPLES.contains(&(primitive, row.package, row.target, row.test)) {
                    return Err(format!("unapproved example {}", row.test));
                }
                Ok(Some(row))
            }
            Self::Property(row) | Self::Oracle(row) | Self::Stateright(row) => Ok(Some(row)),
            Self::Insta(row, path) => {
                artifact(root, path)?;
                Ok(Some(row))
            }
            Self::Verus(path) | Self::Spock(path) => {
                artifact(root, path)?;
                Ok(None)
            }
            Self::Lint(name) => {
                if !crate::workspace::registered(name) {
                    return Err(format!("missing guard {name}"));
                }
                Ok(None)
            }
        }
    }
}

pub fn check(root: &Path) -> Result<Vec<Row>, String> {
    let mut tests = BTreeSet::new();
    let mut legacy = 0usize;
    for &primitive in Primitive::ALL {
        let (_, _, _, evidence) = primitive.entry();
        if matches!(evidence, Evidence::Example(_)) {
            legacy = legacy.saturating_add(1);
        }
        if let Some(row) = evidence.row(root, primitive)?
            && !tests.insert(row)
        {
            return Err(format!("duplicate release test {}", row.test));
        }
    }
    if legacy != examples::EXAMPLES.len() {
        return Err("remove stale release examples".into());
    }
    Ok(tests.into_iter().collect())
}
