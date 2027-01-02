use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::path::Path;
use std::rc::Rc;

use hegel::generators as gs;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::{QueryBounds, SCAN_BATCH};
use norn_api::policy::LocalActor;
use norn_api::privacy::disclosure::noting_marked_records;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_api::scope::ScopeQuery;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, opened};
use crate::cell_fixture::demo_scope;
use crate::kept_reports::{
    Item, LABELS, Marked, ROLES, STATES, TOOL, Tools, at, documents, fill, find, id_at, list, store,
};
use crate::opened_reports::ITEM;

const PAGES: usize = 64;
const NAMED: usize = SCAN_BATCH + 40;
const PLAIN: [&str; 4] = ["grade", "label", "note", "state"];
const TOO_LARGE: &str = "object.scan_bound_exceeded";
const SEEN: Item = Item {
    label: 0,
    grade: 1,
    price: None,
    marked: Marked::Not,
    tool: true,
};

type Statement = (String, Vec<SqlValue>, usize);
type Trace = Rc<RefCell<Vec<Statement>>>;

struct Watched {
    inner: NativeEngine,
    asked: Trace,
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
        let rows = self.inner.query(sql, params)?;
        let asked = (sql.to_owned(), params.to_vec(), rows.len());
        self.asked.borrow_mut().push(asked);
        Ok(rows)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
}

struct Shelf {
    runtime: CellRuntime<Watched>,
    asked: Trace,
}

type Answer = (Result<Value, String>, bool);

#[derive(Debug, Clone)]
struct Asked {
    object_type: &'static str,
    plain: bool,
    residual: bool,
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
    picks: Vec<usize>,
    most_bytes: usize,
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
        let asked = Trace::default();
        let engine = Watched {
            inner: NativeEngine::open_unsynced(path, StoreOptions::default())?,
            asked: Rc::clone(&asked),
        };
        let packs = LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &[],
        };
        let runtime =
            CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
                .map_err(|error| format!("{error:?}"))?;
        Ok(Self { runtime, asked })
    }

    fn answers(
        &self,
        role: &str,
        asked: &Asked,
        mut bounds: impl FnMut(usize) -> QueryBounds,
    ) -> Result<Vec<Answer>, Failure> {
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
            let (told, noted) = noting_marked_records(|| {
                self.runtime.query_objects_within(
                    &scope,
                    Some(&actor),
                    asked.object_type,
                    &params,
                    &bounds(page),
                )
            });
            match told {
                Ok(told) => {
                    after.clone_from(&told.next);
                    answers.push((Ok(serde_json::to_value(&*told)?), noted));
                }
                Err(refusal) => answers.push((Err(refusal.code), noted)),
            }
            if after.is_none() {
                return Ok(answers);
            }
        }
        Err("the pages do not end".into())
    }

    fn goes_plainly(&self, role: &str, asked: &Asked) -> Result<bool, Failure> {
        self.runtime.shrink_memory();
        self.asked.borrow_mut().clear();
        let without_a_scan = QueryBounds {
            scanned: 0,
            sorted: 0,
            ..QueryBounds::default()
        };
        let told = self.answers(role, asked, |_| without_a_scan)?;
        let marker = if asked.sort.is_some() {
            " NOT INDEXED "
        } else {
            " LIMIT 1 OFFSET "
        };
        let tried = |(sql, ..): &Statement| sql.contains(ITEM) && sql.contains(marker);
        let asked = self.asked.borrow();
        Ok(told.iter().all(|(page, _)| page.is_ok())
            && asked.iter().any(tried)
            && !reads_every_record(&asked))
    }

    fn same_as_the_scan(&self, tools: Tools, paging: &Paging) -> Result<(), Failure> {
        for asked in every_question(paging.limit) {
            for role in ROLES {
                let scanned = self.answers(role, &asked, |_| scan())?;
                let granted = is_granted(tools, role, &asked);
                if granted {
                    let found = scanned.iter().all(|(page, _)| page.is_ok());
                    assert!(found, "{role} {asked:?} {scanned:?}");
                } else {
                    let denied = Err("authz.denied".to_owned());
                    assert_eq!(scanned, [(denied, false)], "{role} {asked:?}");
                }
                let plainly = self.answers(role, &asked, |_| plain(paging))?;
                let mixed = self.answers(role, &asked, |page| {
                    let turn = page.checked_rem(paging.turns.len());
                    if turn.and_then(|turn| paging.turns.get(turn)) == Some(&true) {
                        plain(paging)
                    } else {
                        scan()
                    }
                })?;
                for told in [plainly, mixed] {
                    assert_eq!(told.len(), scanned.len(), "{role} {asked:?}");
                    for (told, scanned) in told.iter().zip(&scanned) {
                        assert_eq!(told.0, scanned.0, "{role} {asked:?} {paging:?}");
                        let same = told.1 == scanned.1 || (asked.residual && scanned.1);
                        assert!(same, "{role} {asked:?} {paging:?}");
                    }
                }
            }
        }
        Ok(())
    }

    fn named_records_tell_what_single_reads_tell(
        &self,
        (picks, most_bytes): (&[usize], usize),
    ) -> Result<(), Failure> {
        let scope: ScopeQuery =
            serde_json::from_value(json!({"orgId": "org_demo", "environmentId": "dev"}))?;
        let ids = (2..12).map(id_at).chain([String::from("base")]);
        let keys = ids
            .flat_map(|id| [ITEM, TOOL, "shelf.Unknown"].map(|kind| (kind.to_owned(), id.clone())))
            .collect::<Vec<_>>();
        let keys = picks
            .iter()
            .filter_map(|pick| keys.get(pick.checked_rem(keys.len())?))
            .chain(keys.iter().cycle().take(NAMED))
            .collect::<Vec<_>>();
        let request = HttpRequest {
            method: "POST".to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            body: serde_json::to_string(&keys)?,
            ..HttpRequest::default()
        };
        for role in ROLES {
            let roles = [role, "viewer"].map(str::to_owned).to_vec();
            let actor = LocalActor::new(format!("{role}@demo"), roles).attested();
            let (told, noted) =
                noting_marked_records(|| self.runtime.project_batch(&request, Some(&actor)));
            let told = told.map_err(|refusal| refusal.explanation)?;
            let told: Value = serde_json::from_str(&told.body)?;
            let (single, each_noted) = noting_marked_records(|| {
                let read = |(kind, id): &&(String, String)| match self.runtime.get_object(
                    &scope,
                    Some(&actor),
                    kind,
                    id,
                ) {
                    Ok(row) => serde_json::to_value(&*row).map_err(Failure::from),
                    Err(refusal) if matches!(refusal.status, 403 | 404) => Ok(Value::Null),
                    Err(refusal) => Err(refusal.code.into()),
                };
                keys.iter().map(read).collect::<Result<Vec<_>, _>>()
            });
            let single = single?;
            assert_eq!(told.pointer("/1"), Some(&json!(single)), "{role}");
            assert_eq!(noted, each_noted, "{role}");
            let first = self
                .runtime
                .project_batch_within(&request, Some(&actor), most_bytes)
                .map_err(|refusal| refusal.explanation)?;
            let first: Value = serde_json::from_str(&first.body)?;
            let mut bytes = 0_usize;
            let fits = single.iter().take_while(|row| {
                bytes = bytes.saturating_add(row.to_string().len());
                bytes <= most_bytes
            });
            let fits = fits.count().max(1);
            assert_eq!(
                first.pointer("/1"),
                Some(&json!(single.get(..fits))),
                "{role}"
            );
        }
        Ok(())
    }

    fn only_readable_matches_count(&self, tools: Tools) -> Result<(), Failure> {
        for asked in every_question(100) {
            for role in ROLES {
                if asked.sort.is_none() || !is_granted(tools, role, &asked) {
                    continue;
                }
                let first = self.answers(role, &asked, |_| scan())?;
                let Some((Ok(first_page), _)) = first.first() else {
                    return Err(format!("{role} {asked:?} {first:?}").into());
                };
                let listed = first_page.get("records").and_then(Value::as_array);
                let listed = listed.map_or(0, Vec::len);
                let within = |most| {
                    move |_| QueryBounds {
                        scanned: most,
                        sorted: most,
                        ..scan()
                    }
                };
                self.runtime.shrink_memory();
                self.asked.borrow_mut().clear();
                assert_eq!(self.answers(role, &asked, within(listed))?, first);
                assert!(reads_every_record(&self.asked.take()), "{role} {asked:?}");
                if let Some(fewer) = listed.checked_sub(1) {
                    self.runtime.shrink_memory();
                    let over = self.answers(role, &asked, within(fewer))?;
                    let over = over.into_iter().map(|(page, _)| page).collect::<Vec<_>>();
                    assert_eq!(over, [Err(TOO_LARGE.to_owned())], "{role} {asked:?}");
                    let known = tools == Tools::Shown && asked.filter.is_none();
                    let read = reads_every_record(&self.asked.take());
                    assert!(!(known && read), "{role} {asked:?}");
                }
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

    fn traced(
        &self,
        asked: &Asked,
        paging: &Paging,
    ) -> Result<(Vec<Answer>, Vec<Statement>), Failure> {
        self.asked.borrow_mut().clear();
        let told = self.answers("clerk", asked, |_| plain(paging))?;
        let told = told.into_iter().map(without_cursor).collect();
        Ok((told, self.asked.take()))
    }
}

fn is_granted(tools: Tools, role: &str, asked: &Asked) -> bool {
    tools != Tools::Hidden || role == "lead" || asked.object_type == ITEM
}

fn with_hidden(items: &[Item], change: impl Fn(Item) -> Item) -> Vec<Item> {
    let changed = |item: &Item| match item.marked {
        Marked::Record => change(item.clone()),
        Marked::Missing | Marked::Not | Marked::Grade => item.clone(),
    };
    items.iter().map(changed).collect()
}

fn without_cursor((page, noted): Answer) -> Answer {
    let page = page.map(|mut page| {
        if let Some(next) = page.get_mut("next") {
            *next = json!(!next.is_null());
        }
        page
    });
    (page, noted)
}

fn reads_every_record(asked: &[Statement]) -> bool {
    asked.iter().any(|(sql, ..)| {
        sql.starts_with(r#"SELECT "_id" FROM "o:shelf.Item""#)
            && sql.contains(r#""_type" IN (SELECT value FROM json_each(?2))"#)
            && !sql.contains("_scope")
    })
}

fn sizes(asked: &[Statement]) -> Vec<(&str, usize)> {
    asked
        .iter()
        .map(|(sql, _, rows)| (sql.as_str(), *rows))
        .collect()
}

fn no_marked_label_is_read(
    path: &Path,
    items: &[Item],
    compared: &[Statement],
) -> Result<(), Failure> {
    let engine = NativeEngine::open_unsynced(path, StoreOptions::default())?;
    engine
        .execute_batch(r#"CREATE INDEX by_label ON "o:shelf.Item" ("_world", "p:label", "_id")"#)?;
    for (sql, values, _) in compared {
        let steps = engine.query(&format!("EXPLAIN QUERY PLAN {sql}"), values)?;
        assert!(
            !steps.is_empty() && !format!("{steps:?}").contains("by_label"),
            "{sql} {steps:?}"
        );
    }
    engine.execute_batch(r#"ALTER TABLE "o:shelf.Item" RENAME COLUMN "p:label" TO "label""#)?;
    for (index, item) in items.iter().enumerate() {
        if item.marked == Marked::Record {
            engine.execute(
                r#"UPDATE "o:shelf.Item" SET "label" = 'unread' WHERE "_id" = ?1"#,
                &[id_at(index).into()],
            )?;
            let changed = engine.query("SELECT changes()", &[])?;
            assert_eq!(changed, [[SqlValue::from(1_i64)]]);
        }
    }
    engine.execute_batch(
        r#"ALTER TABLE "o:shelf.Item" ADD COLUMN "p:label" TEXT AS
        (CASE "label" WHEN 'unread' THEN abs(-9223372036854775807 - 1) ELSE "label" END)"#,
    )?;
    assert!(
        engine
            .query(r#"SELECT "p:label" FROM "o:shelf.Item""#, &[])
            .is_err()
    );
    for (sql, values, rows) in compared {
        let found = engine.query(sql, values).map(|found| found.len());
        assert_eq!(found.ok(), Some(*rows), "{sql} {values:?}");
    }
    Ok(())
}

fn hidden_records_stay_unseen(
    shelf: &Shelf,
    directory: &Path,
    (items, tools, paging): (&[Item], Tools, &Paging),
) -> Result<(), Failure> {
    let reopened = |name: &str, items: &[Item]| -> Result<Shelf, Failure> {
        let path = directory.join(name);
        store(&path, items, tools)?;
        let shelf = Shelf::open(&path)?;
        fill(&shelf.runtime)?;
        Ok(shelf)
    };
    let other = with_hidden(items, |item| Item {
        label: item
            .label
            .wrapping_add(1)
            .checked_rem(LABELS.len())
            .unwrap_or_default(),
        grade: if item.grade < 5 {
            4_i64.saturating_sub(item.grade)
        } else {
            item.grade
        },
        ..item
    });
    let none = with_hidden(items, |item| Item {
        marked: Marked::Missing,
        ..item
    });
    let same = reopened("same.sqlite", items)?;
    let other = reopened("other.sqlite", &other)?;
    let none = reopened("none.sqlite", &none)?;
    let mut compared = Vec::new();
    for paging in [paging, &narrow(paging)] {
        for asked in every_question(paging.limit) {
            let (told, trace) = same.traced(&asked, paging)?;
            let (changed, others) = other.traced(&asked, paging)?;
            assert_eq!(changed, told, "{asked:?}");
            assert_eq!(sizes(&others), sizes(&trace), "{asked:?}");
            let aside = |(sql, ..): &Statement| sql.contains(" NOT IN (SELECT value FROM ");
            compared.extend(trace.into_iter().filter(aside));
            let (empty, _) = none.traced(&asked, paging)?;
            assert_eq!(told, empty, "{asked:?} {paging:?}");
        }
    }
    assert_eq!(shelf.ways()?, none.ways()?);
    assert!(tools != Tools::Shown || !compared.is_empty());
    no_marked_label_is_read(&directory.join("same.sqlite"), items, &compared)
}

fn narrow(paging: &Paging) -> Paging {
    Paging {
        limit: 1,
        window: QueryBounds::default().window,
        ..paging.clone()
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
            ["asc", "desc"].map(|way| (plain, false, Some(format!("{property}:{way}")), None))
        });
    let label = json!(LABELS.first());
    let labelled = || equal("label", &label);
    let least = json!({"property": "grade", "op": "gte", "value": "4"});
    let empty = json!({"property": "state", "op": "empty"});
    let cost = equal("cost", &json!("1"));
    let filters = [
        (true, None, vec![labelled()]),
        (true, None, vec![equal("grade", &json!("1"))]),
        (true, None, vec![equal("note", &json!(LABELS.get(1)))]),
        (true, None, vec![equal("state", &json!(STATES.first()))]),
        (false, None, vec![cost.clone()]),
        (true, None, vec![cost, labelled()]),
        (true, None, vec![labelled(), least.clone()]),
        (true, None, vec![empty, labelled()]),
        (false, None, vec![least]),
        (false, Some("label:desc"), vec![labelled()]),
        (false, Some("grade:asc"), vec![labelled()]),
    ]
    .map(|(plain, sort, all)| {
        let filter = json!({"all": all}).to_string();
        (plain, all.len() > 1, sort.map(str::to_owned), Some(filter))
    });
    sorts
        .chain(filters)
        .flat_map(|(plain, residual, sort, filter)| {
            [ITEM, TOOL].map(|object_type| Asked {
                object_type,
                plain,
                residual,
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
    shelf.same_as_the_scan(tools, paging)?;
    shelf.named_records_tell_what_single_reads_tell((&paging.picks, paging.most_bytes))?;
    fill(&shelf.runtime)?;
    shelf.same_as_the_scan(tools, paging)?;
    shelf.same_as_the_scan(tools, &narrow(paging))?;
    shelf.only_readable_matches_count(tools)?;
    for asked in every_question(1) {
        for role in ROLES {
            let plainly = shelf.goes_plainly(role, &asked)?;
            match tools {
                Tools::Shown => assert_eq!(plainly, asked.plain, "{role} {asked:?}"),
                Tools::Private | Tools::ShownByGrade => assert!(!plainly, "{role} {asked:?}"),
                Tools::Hidden => {}
            }
        }
    }
    hidden_records_stay_unseen(&shelf, directory.path(), (&items, tools, paging))?;
    drop(shelf);
    change_outside(&path)?;
    let shelf = Shelf::open(&path)?;
    fill(&shelf.runtime)?;
    for asked in every_question(paging.limit) {
        for role in ROLES {
            let granted = is_granted(tools, role, &asked);
            let records = |bounds: QueryBounds| -> Result<Vec<_>, Failure> {
                let told = shelf.answers(role, &asked, |_| bounds)?;
                let told = told.into_iter().map(|(page, _)| {
                    assert_eq!(page.is_ok(), granted, "{role} {asked:?} {page:?}");
                    page.ok()?.get("records").cloned()
                });
                Ok(told.collect())
            };
            assert_eq!(
                records(plain(paging))?,
                records(scan())?,
                "{role} {asked:?}"
            );
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_list_from_plain_columns_tells_what_the_scan_tells(tc: hegel::TestCase) {
    let item = |tool: bool, marked: Marked| Item {
        label: tc.draw(crate::ints(0_usize, 3)),
        grade: tc.draw(crate::ints(0_i64, 5)),
        price: None,
        marked,
        tool,
    };
    let seen = |marked: Marked| Item { marked, ..SEEN };
    let first = [item(false, Marked::Record), item(true, Marked::Record)];
    let drawn = tc.draw(gs::vecs(gs::booleans()).max_size(5));
    let drawn = drawn.into_iter().map(|tool| {
        let marked = match tc.draw(crate::ints(0_u8, 5)) {
            0 => Marked::Grade,
            1 | 2 => Marked::Record,
            _ => Marked::Not,
        };
        item(tool, marked)
    });
    let items: Vec<Item> = (first.into_iter())
        .chain([seen(Marked::Not), seen(Marked::Not)])
        .chain([5, 5].map(|grade| Item { grade, ..SEEN }))
        .chain(drawn)
        .chain([seen(Marked::Grade)])
        .collect();
    let tools = tc.draw(gs::sampled_from(vec![
        Tools::Shown,
        Tools::Shown,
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
        picks: tc.draw(gs::vecs(crate::ints(0_usize, 32)).max_size(24)),
        most_bytes: tc.draw(crate::ints(0_usize, 60_000)),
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
    let items: Vec<Item> = (0..3)
        .chain(grades)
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
        picks: Vec::new(),
        most_bytes: 0,
    };
    let checked = || -> Result<(), Failure> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shelf.sqlite");
        store(&path, &items, Tools::Shown)?;
        drop(opened(&path, &without_old(Tools::Shown)?)?);
        let shelf = Shelf::open(&path)?;
        fill(&shelf.runtime)?;
        for asked in every_question(1) {
            for role in ROLES {
                assert_eq!(
                    shelf.goes_plainly(role, &asked)?,
                    asked.plain,
                    "{role} {asked:?}"
                );
            }
        }
        shelf.same_as_the_scan(Tools::Shown, &paging)
    };
    assert_eq!(checked().map_err(|error| error.to_string()), Ok(()));
}
