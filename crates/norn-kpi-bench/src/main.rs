//! `norn-kpi-bench`: run every KPI suite and print the telemetry report.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;

use norn_kpi_bench::{
    BuildInfo, KpiReport, SuiteConfig, WASM_BYTES_CAP, compare_reports, default_budgets, run_all,
    wasm_artifact, wasm_budget,
};

const USAGE: &str = "usage: norn-kpi-bench [--json] [--n N] [--samples S] [--reps R] \
                     [--git-sha SHA] [--scratch DIR] [--wasm PATH] [--wasm-max-bytes B] \
                     [--baseline REPORT.json] [--max-regression-pct P] [--enforce]";
const DEFAULT_MAX_REGRESSION_PCT: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Summary,
}

struct Options {
    format: Format,
    enforce: bool,
    config: SuiteConfig,
    git_sha: Option<String>,
    scratch: PathBuf,
    wasm: Option<PathBuf>,
    wasm_cap: u64,
    baseline: Option<PathBuf>,
    max_regression_pct: f64,
}

fn value(flag: &str, next: Option<String>) -> Result<String, String> {
    next.ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
}

fn number<T>(flag: &str, next: Option<String>) -> Result<T, String>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    let raw = value(flag, next)?;
    raw.parse()
        .map_err(|error| format!("{flag} {raw}: {error}\n{USAGE}"))
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        format: Format::Summary,
        enforce: false,
        config: SuiteConfig::default(),
        git_sha: None,
        scratch: std::env::temp_dir(),
        wasm: None,
        wasm_cap: WASM_BYTES_CAP,
        baseline: None,
        max_regression_pct: DEFAULT_MAX_REGRESSION_PCT,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--json" => options.format = Format::Json,
            "--enforce" => options.enforce = true,
            "--n" => options.config.n = number(&flag, args.next())?,
            "--samples" => options.config.samples = number(&flag, args.next())?,
            "--reps" => options.config.reps = number(&flag, args.next())?,
            "--git-sha" => options.git_sha = Some(value(&flag, args.next())?),
            "--scratch" => options.scratch = PathBuf::from(value(&flag, args.next())?),
            "--wasm" => options.wasm = Some(PathBuf::from(value(&flag, args.next())?)),
            "--wasm-max-bytes" => options.wasm_cap = number(&flag, args.next())?,
            "--baseline" => options.baseline = Some(PathBuf::from(value(&flag, args.next())?)),
            "--max-regression-pct" => {
                let pct: f64 = number(&flag, args.next())?;
                if !pct.is_finite() || pct < 0.0 {
                    return Err(format!("{flag} must be finite and non-negative"));
                }
                options.max_regression_pct = pct;
            }
            other => return Err(format!("unknown argument `{other}`\n{USAGE}")),
        }
    }
    Ok(options)
}

fn summary(report: &KpiReport) -> String {
    let benchmarks = report.benchmarks.iter().map(|bench| {
        format!(
            "{:<28} p50 {:>10.2}us  p95 {:>10.2}us  p99 {:>10.2}us  {:>14.1} {}/s",
            bench.name,
            bench.p50_us,
            bench.p95_us,
            bench.p99_us,
            bench.throughput_per_sec,
            bench.unit
        )
    });
    let curves = report.scaling.iter().map(|curve| {
        format!(
            "{:<28} exponent {:.3} on {} (ratio {:.2})",
            curve.name, curve.exponent, curve.basis, curve.ratio
        )
    });
    let verdicts = report.budgets.iter().map(|verdict| {
        let outcome = if verdict.passed { "pass" } else { "FAIL" };
        format!(
            "{outcome} {} {:?} observed {:?}",
            verdict.target, verdict.limit, verdict.observed
        )
    });
    benchmarks
        .chain(curves)
        .chain(verdicts)
        .collect::<Vec<_>>()
        .join("\n")
}

fn run(args: impl Iterator<Item = String>) -> Result<ExitCode, String> {
    let options = parse(args)?;
    let mut measurements =
        run_all(&options.config, &options.scratch).map_err(|error| error.to_string())?;
    let mut budgets = default_budgets();
    if let Some(path) = &options.wasm {
        measurements
            .artifacts
            .push(wasm_artifact(path).map_err(|error| error.to_string())?);
        budgets.push(wasm_budget(options.wasm_cap));
    }
    let build = BuildInfo::current(options.git_sha);
    let mut report = KpiReport::assemble(build, options.config, measurements, &budgets);
    if let Some(path) = &options.baseline {
        let raw = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let baseline: KpiReport =
            serde_json::from_str(&raw).map_err(|error| format!("{}: {error}", path.display()))?;
        report.regressions = Some(compare_reports(
            &baseline,
            &report,
            options.max_regression_pct,
        ));
    }
    let rendered = if options.format == Format::Json {
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    } else {
        summary(&report)
    };
    writeln!(std::io::stdout().lock(), "{rendered}").map_err(|error| error.to_string())?;
    let regressed = report
        .regressions
        .as_ref()
        .is_some_and(|regressions| !regressions.passed);
    if options.enforce && (regressed || !report.passed) {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1)) {
        Ok(code) => code,
        Err(message) => {
            if writeln!(std::io::stderr().lock(), "norn-kpi-bench: {message}").is_err() {
                return ExitCode::FAILURE;
            }
            ExitCode::from(2)
        }
    }
}
