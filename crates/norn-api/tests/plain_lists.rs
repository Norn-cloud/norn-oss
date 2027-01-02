use std::cell::Cell;
use std::num::NonZeroUsize;
use std::path::Path;
use std::rc::Rc;

use hegel::generators as gs;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::QueryBounds;
use norn_api::policy::LocalActor;
use norn_api::privacy::disclosure::noting_marked_records;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
use norn_api::scope::ScopeQuery;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, opened};
use crate::cell_fixture::demo_scope;
use crate::kept_reports::{
    Item, LABELS, Marked, ROLES, STATES, TOOL, Tools, at, documents, fill, find, list, store,
};
use crate::opened_reports::ITEM;

const PAGES: usize = 64;
const PLAIN: [&str; 4] = ["grade", "label", "note", "state"];
const TOO_LARGE: &str = "object.scan_bound_exceeded";
const SEEN: Item = Item {
    label: 0,
    grade: 1,
    price: None,
    marked: Marked::Not,
    tool: true,
};

struct Watched {
    inner: NativeEngine,
    plain: Rc<Cell<usize>>,
}

impl SqlEngine for Watched {
    forward_engine_metadata!();
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        if sql.contains(ITEM) && (sql.contains(" NOT INDEXED ") || sql.contains(" LIMIT 1 OFFSET "))
        {
            self.plain.set(self.plain.get().saturating_add(1));
        }
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
}

struct Shelf {
    runtime: CellRuntime<Watched>,
    plain: Rc<Cell<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Answers {
    pages: Vec<Result<Value, String>>,
    noted: bool,
}

#[derive(Debug, Clone)]
struct Asked {
    object_type: &'static str,
    compared: &'static str,
    plain: bool,
    sort: Option<String>,
    filter: Option<String>,
    limit: usize,
}

#[derive(Debug, Clone)]
struct Paging {
    limit: usize,
    window: NonZeroUsize,
    set_aside: usize,
    turns: Vec<bool>,
}

fn scan() -> QueryBounds {
    QueryBounds {
        plain: false,
        ..QueryBounds::default()
    }
}

fn plain(paging: &Paging) -> QueryBounds {
    QueryBounds {
        window: paging.window,
        set_aside: paging.set_aside,
        ..QueryBounds::default()
    }
}

impl Shelf {
    fn open(path: &Path) -> Result<Self, Failure> {
        let plain = Rc::new(Cell::new(0));
        let engine = Watched {
            inner: NativeEngine::open_unsynced(path, StoreOptions::default())?,
            plain: Rc::clone(&plain),
        };
        let packs = LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &[],
        };
        let runtime =
            CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
                .map_err(|error| format!("{error:?}"))?;
        Ok(Self { runtime, plain })
    }

    fn answers(
        &self,
        role: &str,
        asked: &Asked,
        mut bounds: impl FnMut(usize) -> QueryBounds,
    ) -> Result<Answers, Failure> {
        let scope: ScopeQuery =
            serde_json::from_value(json!({"orgId": "org_demo", "environmentId": "dev"}))?;
        let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
        let mut after = None;
        let mut answers = Answers {
            pages: Vec::new(),
            noted: false,
        };
        for page in 0..PAGES {
            let params = ObjectQueryParams {
                limit: Some(asked.limit.to_string()),
                sort: asked.sort.clone(),
                filter: asked.filter.clone(),
                after: after.take(),
                total_pending: None,
            };
            let (told, noted) = noting_marked_records(|| {
                self.runtime.query_objects_within(
                    &scope,
                    Some(&actor),
                    asked.object_type,
                    &params,
                    &bounds(page),
                )
            });
            answers.noted |= noted;
            match told {
                Ok(told) => {
                    after.clone_from(&told.next);
                    answers.pages.push(Ok(serde_json::to_value(&*told)?));
                }
                Err(refusal) => answers.pages.push(Err(refusal.code)),
            }
            if after.is_none() {
                return Ok(answers);
            }
        }
        Err("the pages do not end".into())
    }

    fn goes_plainly(&self, role: &str, asked: &Asked) -> Result<bool, Failure> {
        self.plain.set(0);
        self.answers(role, asked, |_| QueryBounds::default())?;
        Ok(self.plain.get() > 0)
    }

    fn same_as_the_scan(&self, paging: &Paging) -> Result<(), Failure> {
        for asked in every_question(paging.limit) {
            for role in ROLES {
                let scanned = self.answers(role, &asked, |_| scan())?;
                assert!(scanned.pages.iter().all(Result::is_ok), "{role} {asked:?}");
                let plainly = self.answers(role, &asked, |_| plain(paging))?;
                assert_eq!(plainly.pages, scanned.pages, "{role} {asked:?}");
                if asked.sort.is_some() {
                    assert_eq!(plainly.noted, scanned.noted, "{role} {asked:?}");
                }
                let mixed = self.answers(role, &asked, |page| {
                    let turn = page.checked_rem(paging.turns.len());
                    if turn.and_then(|turn| paging.turns.get(turn)) == Some(&true) {
                        plain(paging)
                    } else {
                        scan()
                    }
                })?;
                assert_eq!(mixed.pages, scanned.pages, "{role} {asked:?} {paging:?}");
            }
        }
        Ok(())
    }

    fn only_readable_matches_count(&self) -> Result<(), Failure> {
        for asked in every_question(100) {
            for role in ROLES {
                let first = self.answers(role, &asked, |_| scan())?;
                let Some(Ok(first_page)) = first.pages.first() else {
                    return Err(format!("{role} {asked:?} {first:?}").into());
                };
                let listed = first_page.get("records").and_then(Value::as_array);
                let listed = listed.map_or(0, Vec::len);
                if asked.sort.is_none() || listed == 0 {
                    continue;
                }
                let within = |sorted| move |_| QueryBounds { sorted, ..scan() };
                assert_eq!(self.answers(role, &asked, within(listed))?, first);
                let over = self.answers(role, &asked, within(listed.saturating_sub(1)))?;
                assert_eq!(over.pages, [Err(TOO_LARGE.to_owned())], "{role} {asked:?}");
            }
        }
        Ok(())
    }

    fn ways(&self) -> Result<Vec<bool>, Failure> {
        let mut ways = Vec::new();
        for asked in every_question(1) {
            for role in ROLES {
                ways.push(self.goes_plainly(role, &asked)?);
            }
        }
        Ok(ways)
    }
}

fn equal(property: &str, value: &Value) -> Value {
    json!({"property": property, "op": "eq", "value": value})
}

fn every_question(limit: usize) -> Vec<Asked> {
    let sorts = PLAIN
        .into_iter()
        .map(|property| (property, true))
        .chain([("cost", false), ("price", false)])
        .flat_map(|(property, plain)| {
            ["asc", "desc"].map(|way| (property, plain, Some(format!("{property}:{way}")), None))
        });
    let label = json!(LABELS.first());
    let least = json!({"property": "grade", "op": "gte", "value": "4"});
    let empty = json!({"property": "state", "op": "empty"});
    let cost = equal("cost", &json!("1"));
    let filters = [
        ("label", true, None, vec![equal("label", &label)]),
        ("grade", true, None, vec![equal("grade", &json!("1"))]),
        (
            "note",
            true,
            None,
            vec![equal("note", &json!(LABELS.get(1)))],
        ),
        (
            "state",
            true,
            None,
            vec![equal("state", &json!(STATES.first()))],
        ),
        ("cost", false, None, vec![cost.clone()]),
        ("cost", true, None, vec![cost, equal("label", &label)]),
        (
            "grade",
            true,
            None,
            vec![equal("label", &label), least.clone()],
        ),
        ("state", true, None, vec![empty, equal("label", &label)]),
        ("grade", false, None, vec![least]),
        (
            "label",
            false,
            Some("label:desc"),
            vec![equal("label", &label)],
        ),
        (
            "grade",
            false,
            Some("grade:asc"),
            vec![equal("label", &label)],
        ),
    ]
    .map(|(compared, plain, sort, all)| {
        let filter = json!({"all": all}).to_string();
        (compared, plain, sort.map(str::to_owned), Some(filter))
    });
    sorts
        .chain(filters)
        .flat_map(|(compared, plain, sort, filter)| {
            [ITEM, TOOL].map(|object_type| Asked {
                object_type,
                compared,
                plain,
                sort: sort.clone(),
                filter: filter.clone(),
                limit,
            })
        })
        .collect()
}

fn change_outside(path: &Path) -> Result<(), Failure> {
    let engine = NativeEngine::open_unsynced(path, StoreOptions::default())?;
    engine.execute(
        r#"UPDATE "o:shelf.Item" SET "p:label" = ?1 WHERE "_id" = ?2"#,
        &["moved".into(), "item-0".into()],
    )?;
    let changed = engine.query("SELECT changes()", &[])?;
    assert_eq!(changed, [[SqlValue::from(1_i64)]]);
    Ok(())
}

fn check(items: &[Item], tools: Tools, paging: &Paging) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shelf.sqlite");
    let items = items.iter().cloned().chain([SEEN]).collect::<Vec<_>>();
    store(&path, &items, tools)?;
    let shelf = Shelf::open(&path)?;
    shelf.same_as_the_scan(paging)?;
    fill(&shelf.runtime)?;
    shelf.same_as_the_scan(paging)?;
    shelf.only_readable_matches_count()?;
    let whole = items.iter().all(|item| item.marked != Marked::Grade);
    for asked in every_question(1) {
        for role in ROLES {
            let plainly = shelf.goes_plainly(role, &asked)?;
            match tools {
                Tools::Shown => assert_eq!(plainly, asked.plain, "{role} {asked:?}"),
                Tools::Private | Tools::ShownByGrade => assert!(!plainly, "{role} {asked:?}"),
                Tools::Hidden => {}
            }
        }
        if tools == Tools::Shown && asked.plain && asked.compared != "cost" && whole {
            let told = shelf.answers("clerk", &asked, |_| QueryBounds::default())?;
            assert!(!told.noted, "{asked:?}");
        }
    }
    let ways = shelf.ways()?;
    let other = directory.path().join("other.sqlite");
    store(&other, &[SEEN], tools)?;
    let other = Shelf::open(&other)?;
    fill(&other.runtime)?;
    assert_eq!(ways, other.ways()?);
    drop(shelf);
    change_outside(&path)?;
    let shelf = Shelf::open(&path)?;
    fill(&shelf.runtime)?;
    let records = |answers: Answers| {
        let records = |page: Value| page.get("records").cloned();
        let pages = answers.pages.into_iter();
        pages.map(|page| page.map(records)).collect::<Vec<_>>()
    };
    for asked in every_question(paging.limit) {
        for role in ROLES {
            let plainly = shelf.answers(role, &asked, |_| plain(paging))?;
            let scanned = shelf.answers(role, &asked, |_| scan())?;
            assert_eq!(records(plainly), records(scanned), "{role} {asked:?}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_list_from_plain_columns_tells_what_the_scan_tells(tc: hegel::TestCase) {
    let items: Vec<Item> = tc
        .draw(gs::vecs(gs::booleans()).max_size(9))
        .into_iter()
        .map(|tool| Item {
            label: tc.draw(crate::ints(0_usize, 3)),
            grade: tc.draw(crate::ints(0_i64, 5)),
            price: None,
            marked: match tc.draw(crate::ints(0_u8, 5)) {
                0 => Marked::Grade,
                1 | 2 => Marked::Record,
                _ => Marked::Not,
            },
            tool,
        })
        .collect();
    let tools = tc.draw(gs::sampled_from(vec![
        Tools::Shown,
        Tools::Hidden,
        Tools::Private,
        Tools::ShownByGrade,
    ]));
    let paging = Paging {
        limit: tc.draw(crate::ints(1_usize, 4)),
        window: NonZeroUsize::MIN.saturating_add(tc.draw(crate::ints(0_usize, 4))),
        set_aside: tc.draw(crate::ints(0_usize, 9)),
        turns: tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(4)),
    };
    let checked = check(&items, tools, &paging).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{tools:?} {paging:?} {items:?}");
}

fn without_old(tools: Tools) -> Result<Vec<Value>, Failure> {
    let mut documents = documents(tools)?;
    let item = find(&mut documents, "shelf.Item.entity")?;
    for property in list(item, &["payload", "objectType", "properties"])? {
        if property.get("id") == Some(&json!("state")) {
            list(property, &["type", "values"])?.retain(|one| one != &json!({"value": "old"}));
        }
    }
    let object = at(item, &["payload", "extensions", EXTENSION, "object"])?;
    list(object, &["properties", "state", "type", "inner", "values"])?
        .retain(|one| one != &json!("old"));
    Ok(documents)
}

#[hegel::test(crate::hegel_cases(4))]
fn a_value_no_longer_declared_is_listed_last(tc: hegel::TestCase) {
    let grades = tc.draw(gs::vecs(crate::ints(0_i64, 4)).min_size(1).max_size(8));
    let items: Vec<Item> = grades
        .into_iter()
        .map(|grade| Item {
            label: 0,
            grade,
            price: None,
            marked: Marked::Not,
            tool: false,
        })
        .collect();
    let paging = Paging {
        limit: 1,
        window: NonZeroUsize::MIN,
        set_aside: 0,
        turns: vec![true, false],
    };
    let checked = || -> Result<(), Failure> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shelf.sqlite");
        store(&path, &items, Tools::Shown)?;
        drop(opened(&path, &without_old(Tools::Shown)?)?);
        let shelf = Shelf::open(&path)?;
        fill(&shelf.runtime)?;
        shelf.same_as_the_scan(&paging)
    };
    assert_eq!(checked().map_err(|error| error.to_string()), Ok(()));
}
