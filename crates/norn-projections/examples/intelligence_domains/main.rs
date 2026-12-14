//! Run with `cargo run -p norn-projections --example intelligence_domains`.
//! Synthetic receipts assume an authorized, complete reader. These comparisons
//! cover the scoped projections only, without claiming signature or admission checks.
mod domains;
mod model;
mod oracle;
mod planning;

use domains::{Domain, object};
use norn_projections::intelligence::{anomaly::AnomalyPolicy, scoped::Projection};
use serde_json::{Value, json};
use std::io::{self, Write as _};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let report = run()?;
    writeln!(io::stdout().lock(), "{report}")?;
    Ok(())
}

type DomainCase = (fn() -> Result<Domain>, oracle::Answers);

fn cases() -> [DomainCase; 3] {
    [
        (domains::staffing, oracle::STAFFING),
        (domains::procurement, oracle::PROCUREMENT),
        (domains::collections, oracle::COLLECTIONS),
    ]
}

fn reordered(mut domain: Domain, mut key: impl FnMut() -> u64) -> Domain {
    domain.facts.sort_by_cached_key(|_| key());
    domain.definitions.sort_by_cached_key(|_| key());
    domain
}

fn run() -> Result<Value> {
    let mut reports = Vec::new();
    for (build, expected) in &cases() {
        let report = evaluate(&build()?, expected)?;
        let mut countdown = u64::MAX;
        let reversed = reordered(build()?, || {
            countdown = countdown.saturating_sub(1);
            countdown
        });
        assert_eq!(report, evaluate(&reversed, expected)?);
        reports.push(report);
    }
    oracle::controls()?;
    Ok(json!({"evidence":"sampled", "domains":reports}))
}

fn evaluate(d: &Domain, expected: &oracle::Answers) -> Result<Value> {
    let projection = Projection::new(&d.definitions, &d.scope, &d.facts)?;
    let process = projection.discover()?;
    let graph = projection.blast_radius(&object(expected.origin, "1"), 2)?;
    assert_eq!(process.snapshot, graph.snapshot);
    assert_eq!(process.snapshot.sequence, d.scope.sequence);
    expected.check(&process.evidence, &graph.evidence);
    let detail = match expected.name {
        "staffing" => planning::coverage(&projection)?,
        "procurement" => planning::replenishment(&projection)?,
        "collections" => {
            let policy = AnomalyPolicy {
                law_id: "billing.review".into(),
                unit: "GBP".into(),
                threshold_minor: 1000,
                window_ms: 2,
                residual_z_threshold: 3.0,
            };
            let screen =
                projection.anomaly("billing.Invoice", "account", "cents", "currency", &policy)?;
            assert_eq!(screen.snapshot, process.snapshot);
            oracle::check_split(&screen.evidence.structuring);
            serde_json::to_value(screen)?
        }
        _ => return Err("unknown domain".into()),
    };
    Ok(json!({
        "detail": detail,
        "name":expected.name, "snapshot":process.snapshot,
        "process_receipt":process.receipt_sha256, "graph_receipt":graph.receipt_sha256,
        "edges":process.evidence.directly_follows.edges,
        "conformance":process.evidence.conformance, "downstream":graph.evidence.downstream,
    }))
}

#[test]
fn scoped_domains_match_planted_answers() -> Result<()> {
    use norn_testkit::hegel::{Hegel, generators as gs};
    Hegel::new(|tc| {
        let (build, answers) = &cases()[tc.draw(gs::integers::<usize>().max_value(2))];
        let shuffled = reordered(build().expect("domain"), || tc.draw(gs::integers::<u64>()));
        let first = evaluate(&build().expect("domain"), answers).expect("evaluates");
        assert_eq!(evaluate(&shuffled, answers).expect("evaluates"), first);
    })
    .run();
    oracle::controls()
}
