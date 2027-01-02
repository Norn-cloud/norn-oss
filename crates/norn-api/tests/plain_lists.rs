use std::num::NonZeroUsize;
use std::path::Path;

use hegel::generators as gs;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::QueryBounds;
use norn_api::policy::LocalActor;
use norn_api::runtime::CellRuntime;
use norn_api::scope::ScopeQuery;
use norn_cell::StoreOptions;
use norn_cell::engine::{NativeEngine, SqlEngine};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, opened};
use crate::kept_reports::{
    Item, LABELS, Marked, ROLES, STATES, TOOL, Tools, at, documents, fill, find, list, store,
};
use crate::opened_reports::ITEM;

const PAGES: usize = 64;
const PLAIN: [&str; 4] = ["grade", "label", "note", "state"];
const SEEN: Item = Item {
    label: 0,
    grade: 1,
    price: None,
    marked: Marked::Not,
    tool: true,
};

type Runtime = CellRuntime<NativeEngine>;
type Answers = Vec<Result<Value, String>>;

#[derive(Debug, Clone)]
struct Asked {
    object_type: &'static str,
    sort: Option<String>,
    filter: Option<String>,
    limit: usize,
}

#[derive(Debug, Clone)]
struct Paging {
    limit: usize,
    window: NonZeroUsize,
    turns: Vec<bool>,
}

fn scan() -> QueryBounds {
    QueryBounds {
        plain_rows: 0,
        ..QueryBounds::default()
    }
}

fn plain(window: NonZeroUsize) -> QueryBounds {
    QueryBounds {
        window,
        ..QueryBounds::default()
    }
}

fn answers(
    runtime: &Runtime,
    role: &str,
    asked: &Asked,
    mut bounds: impl FnMut(usize) -> QueryBounds,
) -> Result<Answers, Failure> {
    let scope: ScopeQuery =
        serde_json::from_value(json!({"orgId": "org_demo", "environmentId": "dev"}))?;
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let mut after = None;
    let mut answers = Vec::new();
    for page in 0..PAGES {
        let params = ObjectQueryParams {
            limit: Some(asked.limit.to_string()),
            sort: asked.sort.clone(),
            filter: asked.filter.clone(),
            after: after.take(),
            total_pending: None,
        };
        let told = runtime.query_objects_within(
            &scope,
            Some(&actor),
            asked.object_type,
            &params,
            &bounds(page),
        );
        match told {
            Ok(told) => {
                after.clone_from(&told.next);
                answers.push(Ok(serde_json::to_value(&*told)?));
            }
            Err(refusal) => answers.push(Err(refusal.code)),
        }
        if after.is_none() {
            return Ok(answers);
        }
    }
    Err("the pages do not end".into())
}

fn equal(property: &str, value: &Value) -> Value {
    json!({"property": property, "op": "eq", "value": value})
}

fn every_question(limit: usize) -> Vec<Asked> {
    let sorts = PLAIN
        .into_iter()
        .chain(["cost", "price"])
        .flat_map(|property| ["asc", "desc"].map(|way| (Some(format!("{property}:{way}")), None)));
    let label = json!(LABELS.first());
    let filters = [
        vec![equal("label", &label)],
        vec![equal("grade", &json!("1"))],
        vec![equal("note", &json!(LABELS.get(1)))],
        vec![equal("state", &json!(STATES.first()))],
        vec![equal("cost", &json!("1"))],
        vec![
            equal("label", &label),
            json!({"property": "grade", "op": "gte", "value": "4"}),
        ],
        vec![
            json!({"property": "state", "op": "empty"}),
            equal("label", &label),
        ],
    ]
    .map(|all| (None, Some(json!({"all": all}).to_string())));
    sorts
        .chain(filters)
        .flat_map(|(sort, filter)| {
            [ITEM, TOOL].map(|object_type| Asked {
                object_type,
                sort: sort.clone(),
                filter: filter.clone(),
                limit,
            })
        })
        .collect()
}

fn same_as_the_scan(runtime: &Runtime, paging: &Paging) -> Result<(), Failure> {
    for asked in every_question(paging.limit) {
        for role in ROLES {
            let scanned = answers(runtime, role, &asked, |_| scan())?;
            let plainly = answers(runtime, role, &asked, |_| plain(paging.window))?;
            assert_eq!(plainly, scanned, "{role} {asked:?}");
            let mixed = answers(runtime, role, &asked, |page| {
                if paging.turns.get(page % paging.turns.len().max(1)) == Some(&true) {
                    plain(paging.window)
                } else {
                    scan()
                }
            })?;
            assert_eq!(mixed, scanned, "{role} {asked:?} {:?}", paging.turns);
        }
    }
    Ok(())
}

fn ways(runtime: &Runtime) -> Result<Vec<(String, bool)>, Failure> {
    let mut ways = Vec::new();
    for asked in every_question(1) {
        for role in ROLES {
            if asked.sort.is_none() {
                continue;
            }
            let without_a_scan = QueryBounds {
                sorted: 0,
                ..QueryBounds::default()
            };
            let first = answers(runtime, role, &asked, |_| without_a_scan)?;
            let refused = first.first() == Some(&Err("object.scan_bound_exceeded".to_owned()));
            ways.push((
                format!("{role} {} {:?}", asked.object_type, asked.sort),
                !refused,
            ));
        }
    }
    Ok(ways)
}

fn filled(path: &Path, items: &[Item], tools: Tools) -> Result<Runtime, Failure> {
    store(path, items, tools)?;
    let runtime = opened(path, &documents(tools)?)?;
    fill(&runtime)?;
    Ok(runtime)
}

fn rows_only(answers: Answers) -> Vec<Result<Option<Value>, String>> {
    answers
        .into_iter()
        .map(|answer| answer.map(|page| page.get("records").cloned()))
        .collect()
}

fn check(items: &[Item], tools: Tools, paging: &Paging) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shelf.sqlite");
    let items = items.iter().cloned().chain([SEEN]).collect::<Vec<_>>();
    store(&path, &items, tools)?;
    let runtime = opened(&path, &documents(tools)?)?;
    same_as_the_scan(&runtime, paging)?;
    fill(&runtime)?;
    same_as_the_scan(&runtime, paging)?;
    let taken = ways(&runtime)?;
    if tools == Tools::Shown {
        for (asked, plainly) in &taken {
            let expected = PLAIN
                .iter()
                .any(|property| asked.contains(&format!("\"{property}:")));
            assert_eq!(*plainly, expected, "{asked}");
        }
    }
    let other = filled(&directory.path().join("other.sqlite"), &[SEEN], tools)?;
    assert_eq!(taken, ways(&other)?);
    drop(runtime);
    NativeEngine::open_unsynced(&path, StoreOptions::default())?.execute(
        &format!("UPDATE \"{ITEM}\" SET \"label\" = ?1 WHERE \"id\" = ?2"),
        &["moved".into(), "item-0".into()],
    )?;
    let runtime = opened(&path, &documents(tools)?)?;
    fill(&runtime)?;
    for asked in every_question(paging.limit) {
        for role in ROLES {
            assert_eq!(
                rows_only(answers(&runtime, role, &asked, |_| plain(paging.window))?),
                rows_only(answers(&runtime, role, &asked, |_| scan())?),
                "{role} {asked:?}"
            );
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
                1 => Marked::Record,
                _ => Marked::Not,
            },
            tool,
        })
        .collect();
    let tools = tc.draw(gs::sampled_from(vec![
        Tools::Hidden,
        Tools::Shown,
        Tools::Private,
        Tools::ShownByGrade,
    ]));
    let paging = Paging {
        limit: tc.draw(crate::ints(1_usize, 4)),
        window: NonZeroUsize::MIN.saturating_add(tc.draw(crate::ints(0_usize, 4))),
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
fn a_value_no_longer_declared_is_listed_last_or_keeps_its_definition(tc: hegel::TestCase) {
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
        turns: vec![true, false],
    };
    let checked = || -> Result<(), Failure> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shelf.sqlite");
        store(&path, &items, Tools::Shown)?;
        let Ok(runtime) = opened(&path, &without_old(Tools::Shown)?) else {
            tc.note("the definition change was refused");
            return Ok(());
        };
        fill(&runtime)?;
        same_as_the_scan(&runtime, &paging)
    };
    assert_eq!(checked().map_err(|error| error.to_string()), Ok(()));
}
