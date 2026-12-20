use norn_authoring::{EnvelopeOptions, v2};
use norn_ir::{
    RuntimeObject,
    v2::{label::LabelSet, ty::CoreType, view::ViewIrV2},
};
use norn_olap_datafusion::{
    snapshot_bus::{ArrowSnapshotBus, SnapshotTable},
    v2_view::{GroupedView, ViewError, ViewRows, view_table_labelled},
};
use serde_json::{Value, json};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn authored_views() -> TestResult<[ViewIrV2; 3]> {
    let source = include_str!("../../norn-authoring/tests/fixtures/v2/dx/temporal_views.ts");
    let compile = |s: &str| {
        v2::compile_source("/events.ts", s, &v2::Options::default()).map_err(|e| format!("{e:?}"))
    };
    let v2::Outcome::Ok(output) = compile(source)? else {
        return Err("temporal views rejected".into());
    };
    for bad in ["event_at", "captured_at", "day"] {
        let invalid = source.replace("Agg.min(\"event_at\")", &format!("Agg.sum(\"{bad}\")"));
        assert!(
            matches!(compile(&invalid)?, v2::Outcome::Err { diagnostics } if diagnostics.iter().any(|d| d.code == "NORN-V2-VIEW"))
        );
    }
    let docs = v2::envelopes(&output, &EnvelopeOptions::default())?;
    let client = v2::render_client(&docs, "events.ts")?;
    assert!(client.contains("readonly latest: string | null"));
    assert!(client.contains("readonly latest_day: CalendarDate | null"));
    let view = |name: &str| -> TestResult<ViewIrV2> {
        let v = docs
            .iter()
            .filter_map(|doc| {
                doc.pointer("/payload/extensions/norn.v2~11.0.0/views")?
                    .as_array()
            })
            .flatten()
            .find(|v| v.get("viewId").and_then(Value::as_str) == Some(name))
            .ok_or("missing view")?;
        Ok(serde_json::from_value(v.clone())?)
    };
    Ok([
        view("audit.history")?,
        view("audit.latest")?,
        view("audit.days")?,
    ])
}

#[test]
fn stored_time_extrema_follow_visible_chronology() -> TestResult<()> {
    let [history, latest, days] = authored_views()?;
    let public = LabelSet::default();
    let restricted = LabelSet {
        level: 1,
        ..LabelSet::default()
    };
    let optional = |ty| CoreType::Option {
        inner: Box::new(ty),
    };
    for unsupported in [
        CoreType::Duration,
        CoreType::JsonExt,
        optional(CoreType::Date),
        CoreType::List {
            elem: Box::new(CoreType::Instant),
            max_len: 2,
        },
        CoreType::Record {
            members: std::collections::BTreeMap::new(),
        },
    ] {
        assert!(!norn_ir::v2::view::is_view_scalar(&optional(unsupported)));
    }
    let columns = |time_label: &LabelSet| {
        [
            (
                "stream".into(),
                CoreType::Text { max_bytes: 32 },
                public.clone(),
            ),
            (
                "event_at".into(),
                optional(CoreType::Instant),
                time_label.clone(),
            ),
            ("captured_at".into(), CoreType::Instant, public.clone()),
            ("day".into(), optional(CoreType::Date), public.clone()),
            ("confirmed".into(), CoreType::Bool, public.clone()),
        ]
    };
    let bus = ArrowSnapshotBus::new(0);
    let query = |def: &ViewIrV2, label: &LabelSet| -> TestResult<Value> {
        Ok(serde_json::to_value(
            bus.query_view(def, label, None)?.json_rows()?,
        )?)
    };
    let publish = |version, rows: &[RuntimeObject], labels, field: &LabelSet| {
        let table = view_table_labelled(&history.from.0, labels, &columns(field), rows)?;
        bus.publish(version, &[table])?;
        Ok::<_, ViewError>(())
    };
    publish(1, &[], vec![], &public)?;
    assert_eq!(query(&latest, &public)?, json!([{"latest":null,"count":0}]));
    assert_eq!(query(&history, &public)?, json!([]));
    let captured = "2026-03-01T01:00:00.01Z";
    let rows: Vec<RuntimeObject> = serde_json::from_value(json!([
        {"stream":"a","event_at":"1969-12-31T23:59:59Z","captured_at":captured,"day":"2024-02-28","confirmed":true},
        {"stream":"a","event_at":"1970-01-01T02:59:59.000000001+03:00","captured_at":captured,"day":"2024-02-29","confirmed":true},
        {"stream":"a","event_at":null,"captured_at":captured,"day":null,"confirmed":true},
        {"stream":"b","event_at":"1970-01-01T01:59:59+02:00","captured_at":captured,"day":null,"confirmed":true},
        {"stream":"c","event_at":null,"captured_at":captured,"day":null,"confirmed":true},
        {"stream":"a","event_at":"2030-01-01T00:00:00Z","captured_at":captured,"day":null,"confirmed":false},
        {"stream":"a","event_at":"2040-01-01T00:00:00Z","captured_at":captured,"day":null,"confirmed":true}
    ]))?;
    let mut labels = vec![public.clone(); 6];
    labels.push(restricted.clone());
    publish(2, &rows, labels, &public)?;
    let captured = "2026-03-01T01:00:00.010Z";
    let first = "1969-12-31T23:59:59Z";
    let last = "1969-12-31T23:59:59.000000001Z";
    assert_eq!(
        query(&history, &public)?,
        json!([
           {"stream":"a","earliest":first,"latest":last,"latest_day":"2024-02-29","captured":captured,"count":3},
           {"stream":"b","earliest":first,"latest":first,"latest_day":null,"captured":captured,"count":1},
           {"stream":"c","earliest":null,"latest":null,"latest_day":null,"captured":captured,"count":1}
        ])
    );
    assert_eq!(
        query(&days, &public)?,
        json!([
           {"event_at":null,"day":null,"count":2},
           {"event_at":first,"day":"2024-02-28","count":2},
           {"event_at":last,"day":"2024-02-29","count":1}
        ])
    );
    assert_eq!(query(&latest, &public)?, json!([{"latest":last,"count":3}]));
    publish(3, &rows, vec![], &restricted)?;
    assert!(matches!(
        bus.query_view(&history, &public, None),
        Err(ViewError::Withheld(_))
    ));
    assert_eq!(
        query(&latest, &restricted)?,
        json!([{"latest":"2040-01-01T00:00:00Z","count":4}])
    );
    Ok(())
}

fn page(stream: &str, instant: &str, count: usize, field: &LabelSet) -> TestResult<SnapshotTable> {
    let clear = LabelSet::default();
    let optional = |ty| CoreType::Option {
        inner: Box::new(ty),
    };
    let columns = [
        (
            "stream".into(),
            CoreType::Text { max_bytes: 32 },
            clear.clone(),
        ),
        (
            "event_at".into(),
            optional(CoreType::Instant),
            field.clone(),
        ),
        ("captured_at".into(), CoreType::Instant, clear.clone()),
        ("day".into(), optional(CoreType::Date), clear.clone()),
        ("confirmed".into(), CoreType::Bool, clear.clone()),
    ];
    let row: RuntimeObject = serde_json::from_value(json!({
        "stream": stream, "event_at":instant, "captured_at":instant, "confirmed":true, "day":null
    }))?;
    let mut rows = vec![row; count];
    rows.push(serde_json::from_value(json!({
        "stream":"excluded", "event_at":instant, "captured_at":instant, "confirmed":false, "day":null
    }))?);
    Ok(view_table_labelled(
        "audit.Event",
        vec![clear; rows.len()],
        &columns,
        &rows,
    )?)
}

fn stream(
    view: &ViewIrV2,
    max_groups: usize,
    pages: impl IntoIterator<Item = Result<(u64, SnapshotTable), ViewError>>,
) -> Result<ViewRows, ViewError> {
    let query = GroupedView::new(
        view,
        LabelSet::default(),
        std::collections::BTreeMap::new(),
        Some(1),
        max_groups,
    )?;
    pages
        .into_iter()
        .try_fold(query, |state, page| {
            let (version, table) = page?;
            let bus = ArrowSnapshotBus::new(0);
            bus.publish(version, &[table])?;
            state.consume(&bus)
        })?
        .finish()
}

#[test]
fn aggregate_over_ten_thousand_rows_sorts_once_and_uses_the_last_batch() -> TestResult<()> {
    let [history, _, _] = authored_views()?;
    let clear = LabelSet::default();
    let past = "2024-01-03T00:00:00Z";
    let last = "2026-03-01T00:00:00Z";
    let first = page("early", past, 1, &clear)?;
    let repeated = page("batch", past, 250, &clear)?;
    let mut tail = page("batch", last, 2, &clear)?;
    let hidden = tail.row_labels.last_mut().ok_or("missing label")?;
    hidden.level = 1;
    let mut secret = page("hidden", "2029-01-01T00:00:00Z", 5, &clear)?;
    for label in &mut secret.row_labels {
        label.level = 1;
    }
    let pages = std::iter::once(first)
        .chain(std::iter::repeat_n(repeated, 40))
        .chain([secret, tail])
        .map(|table| Ok((89, table)));
    let output = stream(&history, 2, pages)?;
    assert_eq!(output.version, 89);
    assert_eq!(
        serde_json::to_value(output.json_rows()?)?,
        json!([
            {"stream":"batch","earliest":past,"latest":last,"latest_day":null,"captured":last,"count":10002}
        ])
    );
    Ok(())
}

#[test]
fn aggregate_never_returns_a_partial_prefix() -> TestResult<()> {
    let [history, _, _] = authored_views()?;
    let clear = LabelSet::default();
    let secret = LabelSet {
        level: 1,
        ..LabelSet::default()
    };
    let time = "2026-03-01T00:00:00Z";
    let first = page("first", time, 1, &clear)?;
    let limited = |next| stream(&history, 1, [Ok((89, first.clone())), next]);
    assert!(matches!(
        limited(Ok((90, first.clone()))),
        Err(ViewError::Contract(_))
    ));
    assert!(matches!(
        limited(Ok((89, page("other", time, 1, &clear)?))),
        Err(ViewError::GroupLimit)
    ));
    assert!(matches!(
        limited(Ok((89, page("first", time, 1, &secret)?))),
        Err(ViewError::Withheld(_))
    ));
    let left = ArrowSnapshotBus::scoped("left", 0);
    let right = ArrowSnapshotBus::scoped("right", 0);
    left.publish(89, std::slice::from_ref(&first))?;
    right.publish(89, std::slice::from_ref(&first))?;
    let query = GroupedView::new(&history, clear, std::collections::BTreeMap::new(), None, 2)?;
    assert!(matches!(
        query.consume(&left)?.consume(&right),
        Err(ViewError::Contract(_))
    ));
    let interrupted = ViewError::Contract("read aborted".to_owned());
    assert_eq!(limited(Err(interrupted.clone())).err(), Some(interrupted));
    Ok(())
}
