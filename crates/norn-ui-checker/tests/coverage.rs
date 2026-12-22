use norn_ui_checker::coverage::{
    BLOCKED, Capability, Day, EXPIRED, Exceptions, INVALID, Mode, NO_OUTCOME, Need, Report, STALE,
    Surfaces, UNBOUND, UNHOSTED, UNKNOWN, UNREACHABLE, check_coverage, model_inventory,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READ: &str = "route:GET /v1/orders";
const PAY: &str = "route:POST /v1/orders/{id}/pay";
const RULE: &str = "kind:rule";

fn inventory() -> Vec<Capability> {
    vec![
        Capability::new(READ, Need::Screen(Mode::See)),
        Capability::new(PAY, Need::Screen(Mode::Do)),
        Capability::new(RULE, Need::Screen(Mode::Author)),
        Capability::new("route:GET /healthz", Need::None),
    ]
}

fn surfaces() -> Value {
    json!({
        "format": "norn-ui-surfaces/1",
        "sources": {},
        "roots": ["App"],
        "links": { "App": ["Orders", "Editor"] },
        "bindings": [
            { "id": "orders", "admits": [{ "capability": READ, "mode": "see", "site": "orders.ts:1" }] },
            { "id": "pay", "admits": [{ "capability": PAY, "mode": "do", "site": "orders.ts:2" }] },
            { "id": "edit", "admits": [{ "capability": RULE, "mode": "author", "site": "edit.ts:1" }] }
        ],
        "controls": [
            { "page": "Orders", "binding": "orders", "site": "orders.contract:1", "outcomes": ["shown"] },
            { "page": "Orders", "binding": "pay", "site": "orders.contract:2", "outcomes": ["committed", "refused"] },
            { "page": "Editor", "binding": "edit", "site": "editor.contract:1", "outcomes": ["committed", "refused"] }
        ]
    })
}

fn removed(pointer: &str, index: usize) -> Result<Value, Box<dyn std::error::Error>> {
    let mut value = surfaces();
    let list = value
        .pointer_mut(pointer)
        .and_then(Value::as_array_mut)
        .ok_or("missing list")?;
    if index >= list.len() {
        return Err("nothing to remove".into());
    }
    list.remove(index);
    Ok(value)
}

fn run(
    inventory: &[Capability],
    surfaces: Value,
    exceptions: &Value,
) -> Result<Report, Box<dyn std::error::Error>> {
    let surfaces: Surfaces = serde_json::from_value(surfaces)?;
    let exceptions: Exceptions = serde_json::from_value(
        json!({ "format": "norn-ui-exceptions/1", "exceptions": exceptions }),
    )?;
    let today = Day::parse("2026-12-24").ok_or("date")?;
    Ok(check_coverage(inventory, &surfaces, &exceptions, today))
}

fn codes(report: &Report) -> Vec<(&str, &str)> {
    report
        .diagnostics
        .iter()
        .map(|found| {
            let subject = [
                READ,
                PAY,
                RULE,
                "module:norn-cell/compose",
                "route:GET /v1/new",
            ]
            .into_iter()
            .find(|id| found.message.contains(id))
            .unwrap_or_default();
            (found.code.as_str(), subject)
        })
        .collect()
}

fn exception(subject: &str, mode: &str, expires: &str) -> Value {
    json!({ "subject": subject, "mode": mode, "owner": "screens", "reason": "being built", "expires": expires })
}

#[test]
fn a_complete_path_for_see_do_and_author_passes() -> TestResult {
    let report = run(&inventory(), surfaces(), &json!([]))?;
    assert_eq!(codes(&report), []);
    assert_eq!((report.needed, report.covered, report.excepted), (3, 3, 0));
    Ok(())
}

#[test]
fn removing_a_route_fails_the_screen_that_still_calls_it() -> TestResult {
    let mut engine = inventory();
    engine.retain(|capability| capability.id != PAY);
    assert_eq!(
        codes(&run(&engine, surfaces(), &json!([]))?),
        [(UNKNOWN, PAY)]
    );
    Ok(())
}

#[test]
fn removing_a_binding_fails() -> TestResult {
    let mut value = removed("/bindings", 1)?;
    value
        .pointer_mut("/controls")
        .and_then(Value::as_array_mut)
        .ok_or("controls")?
        .remove(1);
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(UNBOUND, PAY)]
    );
    Ok(())
}

#[test]
fn removing_a_control_fails() -> TestResult {
    let value = removed("/controls", 1)?;
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(UNREACHABLE, PAY)]
    );
    Ok(())
}

#[test]
fn removing_any_needed_outcome_fails() -> TestResult {
    for (control, outcome, subject) in [
        (0, 0, READ),
        (1, 0, PAY),
        (1, 1, PAY),
        (2, 0, RULE),
        (2, 1, RULE),
    ] {
        let value = removed(&format!("/controls/{control}/outcomes"), outcome)?;
        assert_eq!(
            codes(&run(&inventory(), value, &json!([]))?),
            [(NO_OUTCOME, subject)]
        );
    }
    Ok(())
}

#[test]
fn a_control_on_a_page_nobody_can_open_does_not_count() -> TestResult {
    let mut value = surfaces();
    if let Some(links) = value.pointer_mut("/links") {
        *links = json!({ "App": ["Orders"], "Hidden": ["Editor"] });
    }
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(UNREACHABLE, RULE)]
    );
    Ok(())
}

#[test]
fn a_gateway_that_blocks_the_call_fails() -> TestResult {
    let mut value = surfaces();
    if let Some(admission) = value
        .pointer_mut("/bindings/0/admits/0")
        .and_then(Value::as_object_mut)
    {
        admission.insert("blocked".to_owned(), json!(true));
    }
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(BLOCKED, READ)]
    );
    Ok(())
}

#[test]
fn seeing_a_capability_does_not_count_as_doing_it() -> TestResult {
    let mut value = surfaces();
    if let Some(mode) = value.pointer_mut("/bindings/1/admits/0/mode") {
        *mode = json!("see");
    }
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(UNBOUND, PAY)]
    );
    Ok(())
}

#[test]
fn outcomes_split_over_two_controls_do_not_add_up() -> TestResult {
    let mut value = removed("/controls/1/outcomes", 1)?;
    value
        .pointer_mut("/controls")
        .and_then(Value::as_array_mut)
        .ok_or("controls")?
        .push(json!({ "page": "Orders", "binding": "pay", "site": "orders.contract:9", "outcomes": ["refused"] }));
    assert_eq!(
        codes(&run(&inventory(), value, &json!([]))?),
        [(NO_OUTCOME, PAY)]
    );
    Ok(())
}

#[test]
fn a_new_engine_feature_and_a_module_without_a_host_fail_by_default() -> TestResult {
    let mut engine = inventory();
    engine.push(Capability::new(
        "route:GET /v1/new",
        Need::Screen(Mode::See),
    ));
    engine.push(Capability::new(
        "module:norn-cell/compose",
        Need::Host(Mode::See),
    ));
    assert_eq!(
        codes(&run(&engine, surfaces(), &json!([]))?),
        [
            (UNHOSTED, "module:norn-cell/compose"),
            (UNBOUND, "route:GET /v1/new")
        ]
    );
    Ok(())
}

#[test]
fn a_current_exception_covers_exactly_one_gap() -> TestResult {
    let value = removed("/controls", 1)?;
    let report = run(
        &inventory(),
        value.clone(),
        &json!([exception(PAY, "do", "2027-01-31")]),
    )?;
    assert_eq!(codes(&report), []);
    assert_eq!((report.covered, report.excepted), (2, 1));
    let wrong_mode = run(
        &inventory(),
        value,
        &json!([exception(PAY, "see", "2027-01-31")]),
    )?;
    assert_eq!(codes(&wrong_mode), [(STALE, PAY), (UNREACHABLE, PAY)]);
    Ok(())
}

#[test]
fn an_exception_lasts_through_its_expiry_day_and_then_fails() -> TestResult {
    let value = removed("/controls", 1)?;
    let last_day = run(
        &inventory(),
        value.clone(),
        &json!([exception(PAY, "do", "2026-12-24")]),
    )?;
    assert_eq!(codes(&last_day), []);
    let expired = run(
        &inventory(),
        value,
        &json!([exception(PAY, "do", "2026-12-23")]),
    )?;
    assert_eq!(codes(&expired), [(EXPIRED, PAY), (UNREACHABLE, PAY)]);
    Ok(())
}

#[test]
fn unusable_exceptions_fail() -> TestResult {
    let value = removed("/controls", 1)?;
    for expires in ["2027-12-24", "2027-02-29", "2027-1-31", "soon"] {
        let report = run(
            &inventory(),
            value.clone(),
            &json!([exception(PAY, "do", expires)]),
        )?;
        assert_eq!(
            codes(&report),
            [(INVALID, PAY), (UNREACHABLE, PAY)],
            "{expires}"
        );
    }
    let mut anonymous = exception(PAY, "do", "2027-01-31");
    if let Some(owner) = anonymous.get_mut("owner") {
        *owner = json!(" ");
    }
    assert_eq!(
        codes(&run(&inventory(), value.clone(), &json!([anonymous]))?),
        [(INVALID, PAY), (UNREACHABLE, PAY)]
    );
    let entry = exception(PAY, "do", "2027-01-31");
    assert_eq!(
        codes(&run(&inventory(), value, &json!([entry.clone(), entry]))?),
        [(INVALID, PAY)]
    );
    assert_eq!(
        codes(&run(
            &inventory(),
            surfaces(),
            &json!([exception(PAY, "do", "2027-01-31")])
        )?),
        [(STALE, PAY)]
    );
    Ok(())
}

#[test]
fn a_wildcard_exception_is_refused() -> TestResult {
    let value = removed("/controls", 1)?;
    let report = run(
        &inventory(),
        value,
        &json!([exception("route:*", "do", "2027-01-31")]),
    )?;
    assert_eq!(codes(&report), [(INVALID, ""), (UNREACHABLE, PAY)]);
    Ok(())
}

#[test]
fn facts_that_contradict_themselves_are_refused() -> TestResult {
    let orphan = removed("/bindings", 1)?;
    let report = run(&inventory(), orphan, &json!([]))?;
    assert_eq!(codes(&report), [(INVALID, "")]);
    let rootless = removed("/roots", 0)?;
    assert_eq!(
        codes(&run(&inventory(), rootless, &json!([]))?),
        [(INVALID, "")]
    );
    Ok(())
}

#[test]
fn calendar_dates_convert_exactly() {
    for (text, days) in [
        ("1970-01-01", 0),
        ("2000-02-29", 11_016),
        ("2026-12-24", 20_811),
    ] {
        assert_eq!(Day::parse(text), Some(Day::from_unix_days(days)), "{text}");
    }
    for text in [
        "2026-02-29",
        "2026-13-01",
        "2026-00-10",
        "2026-04-31",
        "26-12-24",
        "2026-12-24-1",
    ] {
        assert_eq!(Day::parse(text), None, "{text}");
    }
}

#[test]
fn the_model_inventory_comes_from_compiled_artifacts() {
    let artifacts = [
        json!({ "payload": { "extensions": { "norn.v2/1.0.0": {
            "object": { "name": "shop.Order", "lifecycle": { "states": ["open", "paid"] } },
            "views": [{ "viewId": "shop.totals" }],
            "refusals": [{ "code": "shop.closed" }]
        } } } }),
        json!({ "payload": { "extensions": { "norn.v2/1.0.0": {
            "action": { "contract": { "actionId": "shop.pay" } }
        } } } }),
        json!({ "payload": { "extensions": { "norn.v2/1.0.0": {
            "synthesizedStub": true, "object": { "name": "shop.Stub" }
        } } } }),
    ];
    let found: Vec<(String, Need)> = model_inventory(&artifacts)
        .into_iter()
        .map(|capability| (capability.id, capability.need))
        .collect();
    let see = || Need::Screen(Mode::See);
    assert_eq!(
        found,
        [
            ("action:shop.pay".to_owned(), Need::Screen(Mode::Do)),
            ("object:shop.Order".to_owned(), see()),
            ("refusal:shop.closed".to_owned(), see()),
            ("state:shop.Order.open".to_owned(), see()),
            ("state:shop.Order.paid".to_owned(), see()),
            ("view:shop.totals".to_owned(), see()),
        ]
    );
}
