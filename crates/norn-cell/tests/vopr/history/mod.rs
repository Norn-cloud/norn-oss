pub(super) mod contention;
mod engine;
mod model;
mod plan;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::hegel_support::{assert_hegel, gs};

use super::{VoprResult, ddmin_steps, eq, ok, req};
use engine::{Coverage, Defect, execute};
use plan::{Cut, Op, Trace};

#[derive(Clone, Debug)]
struct Failure {
    position: usize,
    operation: &'static str,
    detail: String,
}

impl Failure {
    fn law(&self) -> (&'static str, &str) {
        let detail = self
            .detail
            .split_once(": expected ")
            .map_or(self.detail.as_str(), |(law, _)| law);
        (self.operation, detail)
    }
}

fn run(trace: &Trace, steps: &[Op], defect: Defect) -> Result<Coverage, Failure> {
    observe(steps, Op::kind, |position| {
        let coverage = execute(trace.seed, trace.full, steps, defect, position)?;
        if let Some(expected) = trace.expected_statement {
            eq(
                "missing statement cut",
                &coverage.statements,
                &BTreeSet::from([expected]),
            )?;
            eq("unexpected pre-commit cut", &coverage.body_statements, &0)?;
        }
        Ok(coverage)
    })
}

fn observe<S: Copy, R>(
    steps: &[S],
    kind: impl Fn(S) -> &'static str,
    run: impl FnOnce(&mut usize) -> VoprResult<R>,
) -> Result<R, Failure> {
    let mut position = usize::MAX;
    let result = catch_unwind(AssertUnwindSafe(|| run(&mut position))).unwrap_or_else(|panic| {
        let msg = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic");
        Err(format!("panic: {msg}"))
    });
    result.map_err(|detail| Failure {
        position,
        operation: if position == usize::MAX {
            "open"
        } else {
            steps.get(position).copied().map_or("audit", kind)
        },
        detail,
    })
}

fn bounded_reduction<S: Copy>(steps: &[S], fails: impl Fn(&[S]) -> bool) -> Vec<S> {
    let fuel = Cell::new(192_usize);
    ddmin_steps(steps, |candidate| {
        let Some(left) = fuel.get().checked_sub(1) else {
            return false;
        };
        fuel.set(left);
        !candidate.is_empty() && fails(candidate)
    })
}

fn reduced(trace: &Trace, defect: Defect, failure: &Failure) -> Trace {
    let steps = bounded_reduction(&trace.steps, |candidate| {
        run(trace, candidate, defect).is_err_and(|e| e.law() == failure.law())
    });
    Trace {
        steps,
        require_paths: false,
        ..*trace
    }
}

fn saved_history<T>(trace: &T) -> VoprResult<(String, T)>
where
    T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug + PartialEq,
{
    let json = ok(serde_json::to_string(trace))?;
    let decoded: T = ok(serde_json::from_str(&json))?;
    eq("trace round trip", &decoded, trace)?;
    Ok((json, decoded))
}

fn emit(label: &str, trace: &Trace) -> VoprResult {
    let (json, _) = saved_history(trace)?;
    ok(writeln!(std::io::stderr().lock(), "{label} {json}"))
}

fn emit_reduction(trace: &Trace, failure: &Failure) -> VoprResult<bool> {
    let (json, saved) = saved_history(&reduced(trace, Defect::None, failure))?;
    let replayed = run(&saved, &saved.steps, Defect::None).is_err_and(|e| e.law() == failure.law());
    if replayed {
        ok(writeln!(std::io::stderr().lock(), "VOPR_REDUCED {json}"))?;
    }
    Ok(replayed)
}

fn checked(trace: &Trace) -> VoprResult<Coverage> {
    req("empty history", !trace.steps.is_empty())?;
    match run(trace, &trace.steps, Defect::None) {
        Ok(counts) => {
            if trace.require_paths
                && let Err(why) = require_paths(&counts.hits)
            {
                emit("VOPR_ORIGINAL", trace)?;
                return Err(format!("seed={} {why}", trace.seed));
            }
            Ok(counts)
        }
        Err(failure) => {
            emit("VOPR_ORIGINAL", trace)?;
            let replayed = emit_reduction(trace, &failure)?;
            Err(format!(
                "seed={} step={} operation={} replayed={replayed} {}",
                trace.seed, failure.position, failure.operation, failure.detail,
            ))
        }
    }
}

pub(super) fn replay() -> VoprResult {
    let trace: Trace = ok(serde_json::from_reader(std::io::stdin().lock()))?;
    checked(&trace).map(|_| ())
}

fn control(trace: &Trace, defect: Defect, want: (&str, &str), minimal: &[Op]) -> VoprResult {
    let original = run(trace, &trace.steps, defect)
        .err()
        .ok_or_else(|| "undetected fault".to_owned())?;
    eq("mutant law", &original.law(), &want)?;
    let smaller = reduced(trace, defect, &original);
    eq("reduced history", smaller.steps.as_slice(), minimal)?;
    let (_, decoded) = saved_history(&smaller)?;
    req(
        "repeat law",
        run(&decoded, &decoded.steps, defect).is_err_and(|f| f.law() == want),
    )?;
    checked(&decoded)?;
    for dropped in 0..minimal.len() {
        let mut candidate = minimal.to_vec();
        candidate.remove(dropped);
        req("one-minimal", run(&decoded, &candidate, defect).is_ok())?;
    }
    Ok(())
}

pub(super) fn regressions() -> VoprResult {
    contention::controls()?;
    let missed = Trace {
        seed: 1,
        full: false,
        require_paths: false,
        expected_statement: Some(u32::MAX),
        steps: vec![Op::Transfer(11, Cut::Crash(u32::MAX))],
    };
    let (_, mut decoded) = saved_history(&missed)?;
    let failure = run(&decoded, &decoded.steps, Defect::None)
        .err()
        .ok_or("missed cut replay passed")?;
    eq(
        "missed cut replay",
        &failure.law(),
        &("audit", "missing statement cut"),
    )?;
    decoded.expected_statement = None;
    checked(&decoded)?;
    let pay = Op::Transfer(-17, Cut::BeforeCommit);
    let post = Op::Publish(9);
    let trace = Trace {
        seed: 0,
        full: false,
        require_paths: false,
        expected_statement: None,
        steps: vec![
            Op::Inject(4, 8),
            post,
            Op::Advance(15),
            Op::Reopen,
            Op::Consume(4),
            post,
            pay,
            Op::Fire,
        ],
    };
    checked(&trace)?;
    control(
        &trace,
        Defect::CreditTwice,
        ("before commit", "account balance"),
        &[pay],
    )?;
    control(
        &trace,
        Defect::ForgetDedup,
        ("publish", "commit count"),
        &[post, Op::Reopen, post],
    )?;
    for seed in [0, 1] {
        checked(&Trace::seeded(seed, 16, true))?;
    }
    Ok(())
}

#[test]
fn every_transfer_statement_rolls_back_before_retry() -> VoprResult {
    for seed in [0, 1] {
        let single = |cut| Trace {
            seed,
            full: true,
            steps: vec![Op::Transfer(11, cut)],
            expected_statement: match cut {
                Cut::Crash(at) | Cut::Io(at) => Some(at),
                Cut::BeforeCommit | Cut::Conflict | Cut::None | Cut::LostReply => None,
            },
            require_paths: false,
        };
        let count = checked(&single(Cut::BeforeCommit))?.body_statements;
        req("empty transaction body", count > 0)?;
        for at in 0..count {
            for cut in [Cut::Crash(at), Cut::Io(at)] {
                checked(&single(cut))?;
            }
        }
        ok(writeln!(
            std::io::stderr().lock(),
            "SQL_COVERAGE {}",
            serde_json::json!({"journal": if seed == 0 {"wal"} else {"delete"}, "crash":count, "io":count})
        ))?;
    }
    Ok(())
}

#[test]
fn byte_histories_refine_durable_state() -> VoprResult {
    const CASES: u64 = 48;
    let mut counterexample: Option<(Trace, Failure)> = None;
    let mut shrunk: Option<Trace> = None;
    let mut report = Report::<64>::default();
    let mut long_schedules = BTreeSet::new();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        assert_hegel(CASES, |tc| {
            let min = if tc.draw(gs::weighted_booleans(0.25)) {
                256
            } else {
                4
            };
            let raw = tc.draw(gs::binary().min_size(min).max_size(384));
            let steps = raw
                .chunks(4)
                .map(|chunk| {
                    let mut bytes = [0; 4];
                    if let Some(prefix) = bytes.get_mut(..chunk.len()) {
                        prefix.copy_from_slice(chunk);
                    }
                    Op::decode(bytes)
                })
                .collect();
            let trace = Trace {
                seed: u64::from(tc.draw(gs::booleans())),
                full: false,
                steps,
                require_paths: false,
                expected_statement: None,
            };
            let seed = trace.seed;
            let length = trace.steps.len();
            if length >= 64 {
                long_schedules.insert(trace.steps.iter().map(|op| op.kind()).collect::<Vec<_>>());
            }
            let result = run(&trace, &trace.steps, Defect::None)
                .inspect_err(|failure| {
                    if let Some((original, cause)) = &counterexample {
                        if original.seed == seed
                            && cause.law() == failure.law()
                            && length <= shrunk.as_ref().unwrap_or(original).steps.len()
                        {
                            shrunk = Some(trace);
                        }
                    } else {
                        counterexample = Some((trace, failure.clone()));
                    }
                })
                .map(|coverage| report.add(seed, length, coverage));
            assert!(result.is_ok(), "{result:?}");
        });
    }));
    if let Err(panic) = outcome {
        if let Some((trace, failure)) = counterexample {
            emit("VOPR_ORIGINAL", &trace)?;
            let candidate = shrunk.as_ref().unwrap_or(&trace);
            req(
                &format!("byte history did not replay: {failure:?}"),
                emit_reduction(candidate, &failure)?,
            )?;
        }
        std::panic::resume_unwind(panic);
    }
    ok(writeln!(
        std::io::stderr().lock(),
        "BYTE_COVERAGE {}",
        serde_json::json!({"report":report,"distinctLong":long_schedules.len()})
    ))?;
    let required = ok(usize::try_from(norn_testkit::effective_cases(CASES)))?;
    if required >= 2_000 {
        require_paths(&report.hits)?;
        req("distinct long byte schedules", long_schedules.len() >= 128)?;
        for mode in ["wal", "delete"] {
            req(
                mode,
                report.long_histories.get(mode).is_some_and(|&n| n >= 64),
            )?;
        }
    }
    req(
        "byte history budget",
        report.histories >= required && report.steps >= report.histories,
    )
}

fn require_paths(hits: &BTreeMap<&'static str, u64>) -> VoprResult {
    for label in [
        "crash",
        "io",
        "before commit",
        "body completed before fault",
        "statement fault",
        "conflict",
        "lost reply",
        "replayed after reopen",
        "duplicate delivered",
        "reordered",
        "timer delivered",
        "stale consumption",
        "recovered",
    ] {
        req(
            &format!("unreached {label} in {hits:?}"),
            hits.get(label).is_some_and(|&n| n > 0),
        )?;
    }
    Ok(())
}

#[derive(Default, Debug, serde::Serialize)]
struct Report<const LONG: usize> {
    histories: usize,
    journals: BTreeMap<&'static str, u64>,
    long_histories: BTreeMap<&'static str, u64>,
    steps: usize,
    longest: usize,
    deepest: u64,
    statements: BTreeSet<u32>,
    hits: BTreeMap<&'static str, u64>,
}

impl<const LONG: usize> Report<LONG> {
    fn add(&mut self, seed: u64, length: usize, c: Coverage) {
        let mode = if seed & 1 == 0 { "wal" } else { "delete" };
        super::bump(self.journals.entry(mode).or_default());
        if length >= LONG {
            super::bump(self.long_histories.entry(mode).or_default());
        }
        self.histories = self.histories.saturating_add(1);
        self.steps = self.steps.saturating_add(length);
        self.longest = self.longest.max(length);
        self.deepest = self.deepest.max(c.commits);
        self.statements.extend(c.statements);
        for (label, n) in c.hits {
            let count = self.hits.entry(label).or_default();
            *count = count.saturating_add(n);
        }
    }
}

fn lane(start: u64) -> VoprResult<BTreeSet<Vec<&'static str>>> {
    let mut report = Report::<384>::default();
    let mut schedules = BTreeSet::new();
    let campaign = norn_testkit::Settings::campaign_seed();
    for index in (start..2_000).step_by(4) {
        let trace = Trace::campaign(campaign, index);
        let c = checked(&trace)?;
        let schedule: Vec<_> = trace.steps.iter().map(|op| op.kind()).collect();
        req("duplicate schedule", schedules.insert(schedule))?;
        report.add(trace.seed, trace.steps.len(), c);
    }
    ok(writeln!(
        std::io::stderr().lock(),
        "VOPR_COVERAGE {}",
        serde_json::json!({"campaign":campaign, "lane":start, "distinct":schedules.len(), "report":report})
    ))?;
    eq("histories per lane", &report.histories, &500)?;
    for mode in ["wal", "delete"] {
        eq(
            "histories per journal",
            &report.journals.get(mode),
            &Some(&250),
        )?;
        eq(
            "long histories per journal",
            &report.long_histories.get(mode),
            &Some(&16),
        )?;
    }
    eq("distinct schedules per lane", &schedules.len(), &500)?;
    req("distinct statement positions", report.statements.len() >= 8)?;
    req(
        "long history",
        report.longest >= 384 && report.deepest >= 100,
    )?;
    for path in [
        "backwards clock",
        "duplicate pending",
        "delayed",
        "cancelled pending",
        "superseded timer",
    ] {
        req(
            &format!("coverage {path}"),
            report.hits.get(path).is_some_and(|&n| n >= 10),
        )?;
    }
    Ok(schedules)
}

pub(super) fn sweep() -> VoprResult {
    std::thread::scope(|scope| {
        let lanes = [0, 1, 2, 3].map(|start| scope.spawn(move || lane(start)));
        let mut schedules = BTreeSet::new();
        for worker in lanes {
            let paths = worker
                .join()
                .map_err(|panic| format!("history worker panicked: {panic:?}"))??;
            schedules.extend(paths);
        }
        eq(
            "distinct operation sequences across lanes",
            &schedules.len(),
            &2_000,
        )
    })
}
