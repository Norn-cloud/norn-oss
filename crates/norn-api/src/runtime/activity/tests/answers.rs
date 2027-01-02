use super::{
    ActivityParams, AfterInstall, BTreeMap, CARD, CellCommit, CellRuntime, DEFAULT_LOCAL_CLOCK_MS,
    FactKey, FactMutation, FactVersion, FactWrite, GOLD, HALF_DAY_MS, LocalActor, LogicalTime,
    NativeEngine, Path, PolicyObjectAccess, READER, Rule, RuntimeValue, SLIP, ScopeQuery, Test,
    Value, activity_within, opened, release, said, stated, with_actor,
};
use crate::object_routes::activity::Answers;
use hegel::{Hegel, TestCase, generators as gs};
use norn_kernel::CellHost as _;

const READERS: [&[&str]; 4] = [
    &["clerk", "member"],
    &["clerk", "reviewer", "member"],
    &["reviewer", "member"],
    &["admin"],
];
const PAGES: usize = 4;
const YES_REUSED: &str = "a kept yes is reused";
const NO_REUSED: &str = "a kept no is reused";
const FILLED: &str = "the maximum is reached after an answer was kept";
const REFUSED: &str = "a page is refused as too wide";

type Records = Vec<(&'static str, u8, u8)>;
type Met = BTreeMap<&'static str, u64>;

#[derive(Debug)]
struct Written {
    rules: [Rule; 3],
    marked_later: bool,
    after: AfterInstall,
    saves: Vec<(u64, Records)>,
    released: Vec<u8>,
}

#[derive(Debug)]
struct Read {
    only: Option<&'static str>,
    limit: usize,
    versions: u64,
    most: [(usize, usize); 2],
}

fn stored(stored: &Path, written: &Written) -> Test<CellRuntime<NativeEngine>> {
    let documents = stated(written.rules, None, !written.marked_later)?;
    let runtime = opened(stored, &documents)?;
    let mut versions = BTreeMap::<(&str, u8), u64>::new();
    let mut time = DEFAULT_LOCAL_CLOCK_MS;
    let mut cell = said(runtime.host.cell())?;
    for (halves, records) in &written.saves {
        time = time
            .saturating_add(halves.saturating_mul(HALF_DAY_MS))
            .saturating_add(1);
        let records: BTreeMap<_, _> = records
            .iter()
            .map(|(object_type, id, label)| ((*object_type, *id), *label))
            .collect();
        let mut writes = Vec::new();
        for (record, label) in records {
            let version = versions.entry(record).or_default();
            let label = format!("label {label}");
            let values = BTreeMap::from([
                ("label".to_owned(), RuntimeValue::from(label.as_str())),
                ("note".to_owned(), RuntimeValue::from("kept")),
                (
                    "cost".to_owned(),
                    RuntimeValue::from(i64::try_from(*version)?),
                ),
            ]);
            writes.push(FactWrite {
                key: FactKey::new(record.0, format!("r{}", record.1)),
                expected: FactVersion(*version),
                mutation: FactMutation::Put { values },
            });
            *version = version.saturating_add(1);
        }
        cell.advance_to(LogicalTime::from_millis(time));
        let commit = cell.commit(CellCommit {
            writes,
            ..CellCommit::empty()
        });
        drop(commit.map_err(|error| format!("{error:?}"))?);
    }
    drop(cell);
    let runtime = if written.marked_later {
        drop(runtime);
        opened(stored, &stated(written.rules, None, true)?)?
    } else {
        runtime
    };
    if !written.released.is_empty() {
        drop(runtime);
        for id in &written.released {
            if let Some(version) = versions.get(&(CARD, *id)) {
                for field in ["cost", "note"] {
                    release(stored, &format!("r{id}"), *version, field)?;
                }
            }
        }
        return match written.after {
            AfterInstall::ReopenSame => opened(stored, &stated(written.rules, None, true)?),
            AfterInstall::Keep | AfterInstall::ReopenEmpty => opened(stored, &[]),
        };
    }
    match written.after {
        AfterInstall::Keep => Ok(runtime),
        AfterInstall::ReopenEmpty => {
            drop(runtime);
            opened(stored, &[])
        }
        AfterInstall::ReopenSame => {
            drop(runtime);
            opened(stored, &stated(written.rules, None, true)?)
        }
    }
}

fn answer(
    runtime: &CellRuntime<NativeEngine>,
    roles: &[&str],
    params: &ActivityParams,
    versions: u64,
    answers: Option<&mut Answers>,
) -> Test<Result<Value, (String, String)>> {
    let scope = ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    };
    let roles = roles.iter().map(|role| (*role).to_owned()).collect();
    let actor = LocalActor::new(READER, roles);
    let page = with_actor(Some(&actor), || {
        let (host, reader, access) = (&runtime.host, Some(READER), &PolicyObjectAccess);
        activity_within(
            &host.reads(),
            &scope,
            reader,
            params,
            access,
            versions,
            answers,
        )
    });
    Ok(match page {
        Ok(page) => Ok(serde_json::to_value(&page)?),
        Err(refusal) => Err((refusal.code, refusal.explanation)),
    })
}

fn read_alike(
    runtime: &CellRuntime<NativeEngine>,
    roles: &[&str],
    read: &Read,
    met: &mut Met,
) -> Test {
    let mut meet = |kind, here: bool| {
        if here {
            met.insert(kind, 1);
        }
    };
    let mut cursor = None;
    for _ in 0..PAGES {
        let params = ActivityParams {
            object_type: read.only.map(str::to_owned),
            limit: Some(read.limit.to_string()),
            cursor,
            ..ActivityParams::default()
        };
        let mut next = None;
        for versions in [read.versions, u64::MAX] {
            let asked = answer(runtime, roles, &params, versions, None)?;
            let [entries, bytes] = read.most;
            for mut answers in [
                Answers::default(),
                Answers::within(entries.0, entries.1),
                Answers::within(bytes.0, bytes.1),
            ] {
                let kept = answer(runtime, roles, &params, versions, Some(&mut answers))?;
                assert_eq!(kept, asked, "{roles:?} {params:?} {versions}");
                let [no, yes] = answers.reused;
                meet(YES_REUSED, yes > 0);
                meet(NO_REUSED, no > 0 && yes > 0);
                meet(FILLED, answers.declined > 0 && answers.holds_any());
            }
            if let Err((code, _)) = &asked {
                meet(REFUSED, code == "activity.range_too_wide");
            }
            next = asked
                .ok()
                .and_then(|page| page.get("nextCursor")?.as_str().map(str::to_owned));
        }
        if next.is_none() {
            break;
        }
        cursor = next;
    }
    Ok(())
}

fn asked_once_as_each_time(written: &Written, read: &Read, other: &[&str]) -> Test<Met> {
    let directory = tempfile::tempdir()?;
    let runtime = stored(&directory.path().join("answers.sqlite"), written)?;
    let mut met = Met::new();
    let [limited, ..] = READERS;
    for roles in [limited, other] {
        read_alike(&runtime, roles, read, &mut met)?;
    }
    Ok(met)
}

fn any_record(tc: &TestCase) -> (&'static str, u8, u8) {
    let label = tc.draw(crate::ints(1_u8, 2));
    let id = tc.draw(crate::ints(1_u8, 3));
    match tc.draw(crate::ints(0_u8, 2)) {
        0 => (CARD, id, label),
        1 => (GOLD, id.saturating_add(10), label),
        _ => (SLIP, id, label),
    }
}

fn saves(tc: &TestCase, most: usize) -> Vec<(u64, Records)> {
    (0..tc.draw(crate::ints(0_usize, most)))
        .map(|_| {
            let records = (0..tc.draw(crate::ints(1_usize, 4)))
                .map(|_| any_record(tc))
                .collect();
            let halves = u64::from(tc.draw(crate::ints(0_u8, 7)) == 0);
            (halves, records)
        })
        .collect()
}

fn written(tc: &TestCase) -> Written {
    let of = |rules: Vec<Rule>| tc.draw(gs::sampled_from(rules));
    let any = || {
        of(vec![
            Rule::Role("clerk"),
            Rule::Label("ne", 1),
            Rule::Label("eq", 1),
            Rule::Role("reviewer"),
            Rule::Unruled,
        ])
    };
    let card = of(vec![Rule::Role("clerk"), Rule::Label("ne", 1)]);
    let twice = || vec![(CARD, 0, tc.draw(crate::ints(1_u8, 2))), (SLIP, 0, 2)];
    let between: Records = (0..tc.draw(crate::ints(2_usize, 6)))
        .map(|_| any_record(tc))
        .collect();
    let mut all = saves(tc, 5);
    all.push((0, twice()));
    let times = tc.draw(crate::ints(64_usize, 140));
    let between = between.iter().cycle().take(times);
    all.extend(between.map(|record| (0, vec![*record])));
    all.push((0, twice()));
    all.extend(saves(tc, 4));
    Written {
        rules: [card, any(), any()],
        marked_later: tc.draw(gs::booleans()),
        after: match tc.draw(crate::ints(0_u8, 2)) {
            0 => AfterInstall::Keep,
            1 => AfterInstall::ReopenEmpty,
            _ => AfterInstall::ReopenSame,
        },
        saves: all,
        released: (0..3)
            .filter(|id| tc.draw(crate::ints(0_u8, 3)) > u8::from(*id > 0).saturating_mul(2))
            .collect(),
    }
}

#[test]
fn a_page_that_asks_once_about_a_record_is_the_page_that_asks_each_time() {
    let mut met = Met::from([YES_REUSED, NO_REUSED, FILLED, REFUSED].map(|kind| (kind, 0)));
    Hegel::new(|tc: TestCase| {
        let written = written(&tc);
        let read = Read {
            only: tc.draw(gs::sampled_from(vec![
                None,
                None,
                None,
                Some(CARD),
                Some(SLIP),
            ])),
            limit: tc.draw(gs::sampled_from(vec![1, 3, 8, 20, 100])),
            versions: tc.draw(crate::ints(0_u64, 40)),
            most: [
                (tc.draw(crate::ints(1_usize, 5)), usize::MAX),
                (usize::MAX, tc.draw(crate::ints(13_usize, 80))),
            ],
        };
        let other = tc.draw(gs::sampled_from(READERS.to_vec()));
        let mut here = Met::new();
        let alike = asked_once_as_each_time(&written, &read, other).map(|kinds| here = kinds);
        assert_eq!(
            alike.map_err(|error| error.to_string()),
            Ok(()),
            "{written:?} {read:?} {other:?}"
        );
        for (kind, times) in here {
            let cases = met.entry(kind).or_default();
            *cases = cases.saturating_add(times);
        }
    })
    .settings(crate::hegel_cases(48))
    .run();
    let least = norn_testkit::effective_cases(48) / 16;
    assert!(met.values().all(|cases| *cases >= least), "{met:?}");
}
