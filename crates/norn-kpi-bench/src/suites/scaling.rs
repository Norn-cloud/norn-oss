//! Empirical Big-O checks over input sizes `N`, `2N` and `4N`. The `norn-core`
//! fold is measured on its deterministic fuel counter, so its exponent is
//! reproducible bit for bit; the recursive closure and DFG discovery are
//! measured on the median wall time of `reps` runs per size.

use std::time::Instant;

use norn_ir::v2::label::LabelSet;
use norn_olap_datafusion::snapshot_bus::ArrowSnapshotBus;

use crate::report::{KpiError, ScalingKpi, ScalingPoint, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, median, nanos_to_micros, usize_to_u64};
use crate::suites::arrow_datalog::{closure_of, footprint, snapshot};
use crate::suites::core_eval::{fold_eval, fold_program};
use crate::suites::ds_ocel::OcelLog;

const SUITE: &str = "scaling";
const FACTORS: [usize; 3] = [1, 2, 4];

fn sizes(base: usize) -> [usize; 3] {
    FACTORS.map(|factor| base.saturating_mul(factor))
}

fn core_fold(config: &SuiteConfig) -> Result<ScalingKpi, KpiError> {
    let mut points = Vec::with_capacity(FACTORS.len());
    for size in sizes(config.n.max(1)) {
        let len = u32::try_from(size).map_err(fail(SUITE))?;
        let core = fold_program(len)?;
        let mut nanos = Vec::with_capacity(config.reps);
        let mut fuel = None;
        for _ in 0..config.reps.max(1) {
            let (spent, wall) = fold_eval(&core, len)?;
            if fuel.is_some_and(|seen| seen != spent) {
                let detail = format!("fold({len}) spent {spent} fuel after {fuel:?}");
                return Err(KpiError::new(SUITE, detail));
            }
            fuel = Some(spent);
            nanos.push(wall);
        }
        points.push(ScalingPoint {
            size: usize_to_u64(size),
            work: fuel,
            micros: nanos_to_micros(median(&mut nanos)),
        });
    }
    Ok(ScalingKpi::from_points("scaling.core_fold", points))
}

fn datalog_closure(config: &SuiteConfig) -> Result<ScalingKpi, KpiError> {
    let edges = footprint("Bom", &["parent", "child"])?;
    let mut points = Vec::with_capacity(FACTORS.len());
    for size in sizes(config.n.max(2)) {
        let bus = ArrowSnapshotBus::new(1);
        bus.publish(1, &snapshot(size)).map_err(fail(SUITE))?;
        let slice = bus
            .read(&LabelSet::default(), &edges)
            .map_err(fail(SUITE))?;
        let mut nanos = Vec::with_capacity(config.reps);
        for _ in 0..config.reps.max(1) {
            let start = Instant::now();
            closure_of(&slice, size)?;
            nanos.push(elapsed_nanos(start));
        }
        points.push(ScalingPoint {
            size: usize_to_u64(size),
            work: None,
            micros: nanos_to_micros(median(&mut nanos)),
        });
    }
    Ok(ScalingKpi::from_points("scaling.datalog_closure", points))
}

fn dfg_discovery(config: &SuiteConfig) -> Result<ScalingKpi, KpiError> {
    let mut points = Vec::with_capacity(FACTORS.len());
    for size in sizes(config.n.max(4)) {
        let log = OcelLog::new(size)?;
        let mut nanos = Vec::with_capacity(config.reps);
        for _ in 0..config.reps.max(1) {
            nanos.push(log.discover()?);
        }
        points.push(ScalingPoint {
            size: usize_to_u64(log.events()),
            work: None,
            micros: nanos_to_micros(median(&mut nanos)),
        });
    }
    Ok(ScalingKpi::from_points("scaling.dfg_discovery", points))
}

/// Run every scaling probe at `N`, `2N` and `4N`.
///
/// # Errors
///
/// A [`KpiError`] from any probe's workload.
pub fn run(config: &SuiteConfig) -> Result<Vec<ScalingKpi>, KpiError> {
    Ok(vec![
        core_fold(config)?,
        datalog_closure(config)?,
        dfg_discovery(config)?,
    ])
}
