mod engine;
mod model;
mod plan;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::hegel_support::{assert_hegel, gs};

use super::{VoprResult, VoprRng, ddmin_steps, eq, ok, req};
use engine::{Coverage, Defect, execute};
use plan::{Cut, Op, Trace};

#[derive(Debug)]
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
    let mut position = usize::MAX;
    let result = catch_unwind(AssertUnwindSafe(|| {
        execute(trace.seed, trace.full, steps, defect, &mut position)
    }))
    .unwrap_or_else(|panic| {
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
            steps.get(position).map_or("audit", |op| op.kind())
        },
        detail,
    })
}

fn reduced(trace: &Trace, defect: Defect, failure: &Failure) -> Trace {
    let fuel = Cell::new(192_usize);
    let steps = ddmin_steps(&trace.steps, |candidate| {
        let Some(left) = fuel.get().checked_sub(1) else {
            return false;
        };
        fuel.set(left);
        !candidate.is_empty()
            && run(trace, candidate, defect).is_err_and(|e| e.law() == failure.law())
    });
    Trace {
        seed: trace.seed,
        full: trace.full,
        steps,
        require_paths: false,
    }
}

fn emit(label: &str, trace: &Trace) -> VoprResult {
    ok(writeln!(
        std::io::stderr().lock(),
        "{label} {}",
        ok(serde_json::to_string(trace))?
    ))
}

fn checked(trace: &Trace) -> VoprResult<Coverage> {
    req("empty history", !trace.steps.is_empty())?;
    match run(trace, &trace.steps, Defect::None) {
        Ok(counts) => {
            if trace.require_paths
                && let Err(why) = require_paths(&counts)
            {
                emit("VOPR_ORIGINAL", trace)?;
                return Err(format!("seed={} {why}", trace.seed));
            }
            Ok(counts)
        }
        Err(failure) => {
            emit("VOPR_ORIGINAL", trace)?;
            let smaller = reduced(trace, Defect::None, &failure);
            let replayed = run(&smaller, &smaller.steps, Defect::None)
                .is_err_and(|e| e.law() == failure.law());
            if replayed {
                emit("VOPR_REDUCED", &smaller)?;
            }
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
    let decoded: Trace = ok(serde_json::from_slice(&ok(serde_json::to_vec(&smaller))?))?;
    eq("trace round trip", &decoded, &smaller)?;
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
    let pay = Op::Transfer(-17, Cut::BeforeCommit);
    let post = Op::Publish(9);
    let trace = Trace {
        seed: 0,
        full: false,
        require_paths: false,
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
        checked(&Trace::seeded(seed, 0, true))?;
    }
    Ok(())
}

#[test]
fn byte_histories_refine_durable_state() {
    let mut counterexample = None;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        assert_hegel(48, |tc| {
            let raw = tc.draw(gs::binary().min_size(4).max_size(384));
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
            };
            let result = run(&trace, &trace.steps, Defect::None);
            if let Err(failure) = &result {
                counterexample.get_or_insert(trace);
                assert!(result.is_ok(), "{failure:?}");
            }
        });
    }));
    if let Err(panic) = outcome {
        if let Some(trace) = counterexample {
            let replay = checked(&trace);
            assert!(replay.is_err(), "byte history did not replay: {trace:?}");
        }
        std::panic::resume_unwind(panic);
    }
}

fn require_paths(c: &Coverage) -> VoprResult {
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
            &format!("unreached {label} in {c:?}"),
            c.hits.contains_key(label),
        )?;
    }
    Ok(())
}

#[derive(Default, Debug, serde::Serialize)]
struct Report {
    histories: usize,
    steps: usize,
    longest: usize,
    deepest: u64,
    statements: BTreeSet<u32>,
    hits: BTreeMap<&'static str, u64>,
}

impl Report {
    fn add(&mut self, length: usize, c: Coverage) {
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

fn lane(start: u64) -> VoprResult {
    let mut report = Report::default();
    let mut schedules = BTreeSet::new();
    let campaign = norn_testkit::Settings::campaign_seed();
    for index in (start..2_000).step_by(4) {
        let series = if index < 64 { 0 } else { campaign << 11 };
        let seed = (series | index).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let extra = if index & 63 < 4 {
            360
        } else {
            64_usize.saturating_add(usize::try_from(VoprRng(seed).pick(64)).unwrap_or_default())
        };
        let trace = Trace::seeded(seed, extra, true);
        let c = checked(&trace)?;
        let schedule: Vec<_> = trace.steps.iter().map(|op| op.kind()).collect();
        req("duplicate schedule", schedules.insert(schedule))?;
        report.add(trace.steps.len(), c);
    }
    ok(writeln!(
        std::io::stderr().lock(),
        "VOPR_COVERAGE {}",
        serde_json::json!({"campaign":campaign, "lane":start, "distinct":schedules.len(), "report":report})
    ))?;
    eq("histories per lane", &report.histories, &500)?;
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
    Ok(())
}

pub(super) fn sweep() -> VoprResult {
    std::thread::scope(|scope| {
        let lanes = [0, 1, 2, 3].map(|start| scope.spawn(move || lane(start)));
        for worker in lanes {
            worker
                .join()
                .map_err(|panic| format!("history worker panicked: {panic:?}"))??;
        }
        Ok(())
    })
}
