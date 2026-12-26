use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpRequest, HttpResponse};
use crate::object_routes::activity::{ActivityParams, get_activity};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const KNOWN: [&str; 10] = [
    "orgId",
    "environmentId",
    "objectType",
    "id",
    "actor",
    "actionId",
    "from",
    "to",
    "limit",
    "cursor",
];

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_activity(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        let given = req
            .query
            .split('&')
            .filter(|field| !field.is_empty())
            .count();
        if given != params.len() || params.keys().any(|name| !KNOWN.contains(&name.as_str())) {
            return HttpResponse::refusal(&Refusal::invalid(
                "activity accepts each of its documented parameters once",
            ));
        }
        let take = |name: &str| params.get(name).cloned();
        let asked = ActivityParams {
            object_type: take("objectType"),
            id: take("id"),
            actor: take("actor"),
            action_id: take("actionId"),
            from: take("from"),
            to: take("to"),
            limit: take("limit"),
            cursor: take("cursor"),
        };
        let result = self
            .definitions_epoch
            .read()
            .map_err(Refusal::host)
            .and_then(|_epoch| {
                with_actor(actor, || {
                    get_activity(
                        &self.host,
                        scope,
                        actor.map(|caller| caller.user_id.as_str()),
                        &asked,
                        &PolicyObjectAccess,
                    )
                })
            });
        match result {
            Ok(page) => HttpResponse::disclosed(&page),
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    use norn_cell::ObjectRecord;
    use norn_cell::engine::NativeEngine;
    use norn_ir::RuntimeValue;
    use norn_kernel::{
        CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    };
    use serde_json::value::RawValue;

    use super::{ActivityParams, CellRuntime};
    use crate::authz::{ReadCapability, read_denied};
    use crate::object_routes::ObjectAccess;
    use crate::object_routes::activity::activity_within;
    use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
    use crate::refusal::Refusal;
    use crate::runtime::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
    use crate::scope::{CellScope, ScopeQuery};

    const CARD: &str = "sample.Card";
    const READER: &str = "clerk@demo";
    const DAY_MS: u64 = 86_400_000;
    const WINDOW: u64 = 256;

    type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
    type Written = (u64, usize, u64);

    struct Asked {
        unseen: BTreeSet<String>,
        opened: Mutex<BTreeMap<String, u64>>,
    }

    impl ObjectAccess for Asked {
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
            row: Option<&ObjectRecord>,
        ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
            if let Some(row) = row
                && self.unseen.contains(&row.id)
            {
                let mut opened = self.opened.lock().map_err(Refusal::host)?;
                let times = opened.entry(row.id.clone()).or_default();
                *times = times.saturating_add(1);
                return Err(read_denied());
            }
            PolicyObjectAccess.access(scope, actor, capability, object_type, row)
        }
    }

    fn said<T>(outcome: Result<T, Refusal>) -> Test<T> {
        outcome.map_err(|refusal| format!("{}: {}", refusal.code, refusal.explanation).into())
    }

    fn written(writes: &[Written]) -> Test<(CellRuntime<NativeEngine>, BTreeMap<String, u64>)> {
        let app_artifacts: Vec<Box<RawValue>> =
            serde_json::from_str(include_str!("../../tests/fixtures/later_markings.json"))?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let runtime = said(CellRuntime::open_in_memory(
            scope,
            DEFAULT_LOCAL_CLOCK_MS,
            &packs,
        ))?;
        let mut versions = BTreeMap::<String, u64>::new();
        let mut time = DEFAULT_LOCAL_CLOCK_MS;
        let mut cell = said(runtime.host.cell())?;
        for (days, record, times) in writes {
            time = time.saturating_add(days.saturating_mul(DAY_MS));
            for _ in 0..*times {
                time = time.saturating_add(1);
                let id = format!("c{record}");
                let version = versions.entry(id.clone()).or_default();
                let values = BTreeMap::from([
                    (
                        "label".to_owned(),
                        RuntimeValue::from(format!("label {version}").as_str()),
                    ),
                    ("cost".to_owned(), RuntimeValue::from(7_i64)),
                ]);
                cell.advance_to(LogicalTime::from_millis(time));
                let commit = cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: FactKey::new(CARD, id.as_str()),
                        expected: FactVersion(*version),
                        mutation: FactMutation::Put { values },
                    }],
                    ..CellCommit::empty()
                });
                drop(commit.map_err(|error| format!("{error:?}"))?);
                *version = version.saturating_add(1);
            }
        }
        drop(cell);
        Ok((runtime, versions))
    }

    fn charged_for_each_walked_version(writes: &[Written], unseen: BTreeSet<String>) -> Test {
        let (runtime, versions) = written(writes)?;
        let work: u64 = versions
            .iter()
            .filter(|(id, _)| !unseen.contains(*id))
            .map(|(_, version)| version.saturating_add(*version.min(&WINDOW)))
            .sum();
        let scope = ScopeQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
        };
        let params = ActivityParams {
            limit: Some("100".into()),
            ..ActivityParams::default()
        };
        let reader = LocalActor::new(READER, vec!["clerk".into(), "member".into()]);
        for (allowed, refused) in [(Some(work), false), (work.checked_sub(1), true)] {
            let Some(allowed) = allowed else {
                continue;
            };
            let asked = Asked {
                unseen: unseen.clone(),
                opened: Mutex::default(),
            };
            let page = with_actor(Some(&reader), || {
                activity_within(
                    &runtime.host,
                    &scope,
                    Some(READER),
                    &params,
                    &asked,
                    allowed,
                )
            });
            match page {
                Ok(page) => {
                    assert!(!refused, "{work} versions were read for {allowed}");
                    let page = serde_json::to_value(&page)?;
                    let entries = page.get("entries").and_then(|entries| entries.as_array());
                    let seen: BTreeSet<&str> = entries
                        .ok_or("no entries")?
                        .iter()
                        .filter_map(|entry| entry.get("id")?.as_str())
                        .collect();
                    let readable = versions.keys().filter(|id| !unseen.contains(*id));
                    assert_eq!(seen, readable.map(String::as_str).collect());
                }
                Err(refusal) => {
                    assert_eq!(refusal.code, "activity.range_too_wide");
                    assert!(refused, "{work} versions were refused for {allowed}");
                }
            }
            let opened = asked
                .opened
                .into_inner()
                .map_err(|error| error.to_string())?;
            assert!(opened.values().all(|times| *times == 1), "{opened:?}");
        }
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(24))]
    fn a_feed_is_charged_for_every_version_it_walks_and_opens_a_record_once(tc: hegel::TestCase) {
        let writes: Vec<Written> = (0..tc.draw(crate::ints(1_usize, 12)))
            .map(|_| {
                let long = tc.draw(crate::ints(0_u8, 19)) == 0;
                let times = if long {
                    tc.draw(crate::ints(250_u64, 300))
                } else {
                    tc.draw(crate::ints(1_u64, 3))
                };
                (
                    tc.draw(crate::ints(0_u64, 2)),
                    tc.draw(crate::ints(0_usize, 4)),
                    times,
                )
            })
            .collect();
        let unseen = (0..tc.draw(crate::ints(0_usize, 2)))
            .map(|_| format!("c{}", tc.draw(crate::ints(0_usize, 4))))
            .collect();
        assert_eq!(
            charged_for_each_walked_version(&writes, unseen).map_err(|error| error.to_string()),
            Ok(()),
            "{writes:?}"
        );
    }
}
