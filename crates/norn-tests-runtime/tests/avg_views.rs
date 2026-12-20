use norn_authoring::{EnvelopeOptions, v2};
use norn_ir::{
    ArtifactEnvelope, Decimal, RuntimeObject, RuntimeValue, UnitRef, UnitSystem,
    v2::{
        label::LabelSet,
        ty::{CoreType, IntRange, QuantityTy, widest_decimal},
        view::ViewIrV2,
    },
};
use norn_olap_datafusion::{
    snapshot_bus::{ArrowSnapshotBus, SnapshotTable},
    v2_view::{GroupedView, ViewError, ViewRows, view_table_labelled},
};
use serde_json::{Value, json};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

const SURVEY_SOURCE: &str = r#"
import { Agg, Norn, T } from "@norn/authoring/v2"

export const survey = Norn.domain({
  namespace: "survey",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "survey.read",
  timezone: "UTC",
})

export const read = Norn.access(survey, { id: "read", roles: ["analyst"] })

export const Response = Norn.object(survey, {
  name: "Response",
  implements: ["core.Process"],
  properties: {
    team: T.text({ maxBytes: 32 }),
    rating: T.int({ lo: -100, hi: 100 }),
    score: T.decimal({ scale: 2, lo: "-100.00", hi: "100.00", additivity: { kind: "non_additive" } }),
    rate: T.decimal({ scale: 8, lo: "-10.00000000", hi: "10.00000000" }),
    mass: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00", unit: { system: "ucum", code: "kg" } }),
    maybe_rating: T.option(T.int({ lo: 1, hi: 5 })),
    maybe_score: T.option(T.decimal({ scale: 2, lo: "0.00", hi: "5.00" })),
    grade: T.enum(["a", "b"]),
    active: T.bool(),
    day: T.date(),
    seen_at: T.instant(),
    currency: T.currency(),
  },
})

export const summary = Norn.view(survey, {
  id: "summary",
  from: Response,
  where: (row) => row.active,
  select: {
    avg_rating: Agg.avg("rating"),
    sum_rating: Agg.sum("rating"),
    avg_score: Agg.avg("score"),
    avg_rate: Agg.avg("rate"),
    avg_mass: Agg.avg("mass"),
    count: Agg.count(),
  },
})

export const byTeam = Norn.view(survey, {
  id: "by_team",
  from: Response,
  where: (row) => row.active,
  groupBy: ["team"],
  select: {
    team: (row) => row.team,
    avg_rating: Agg.avg("rating"),
    sum_rating: Agg.sum("rating"),
    avg_score: Agg.avg("score"),
    avg_rate: Agg.avg("rate"),
    avg_mass: Agg.avg("mass"),
    count: Agg.count(),
  },
  orderBy: [{ column: "avg_rating", direction: "desc" }, { column: "team" }],
})
"#;

const MONETARY_SOURCE: &str = r#"
import { Agg, Norn, T } from "@norn/authoring/v2"

export const billing = Norn.domain({
  namespace: "billing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "billing.read",
  timezone: "UTC",
})

export const read = Norn.access(billing, { id: "read", roles: ["analyst"] })

export const Line = Norn.object(billing, {
  name: "Line",
  implements: ["core.Process"],
  properties: {
    position: T.int({ lo: 1, hi: 10 }),
    currency: T.currency(),
    fee: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: [], property: "currency" },
      additivity: { kind: "non_additive" },
    }),
  },
})
"#;

fn compile_ts(source: &str) -> TestResult<v2::Outcome> {
    v2::compile_source("/survey.ts", source, &v2::Options::default())
        .map_err(|error| format!("{error:?}").into())
}

fn compile_envelopes(source: &str) -> TestResult<Vec<Value>> {
    let v2::Outcome::Ok(output) = compile_ts(source)? else {
        return Err("expected module to compile".into());
    };
    Ok(v2::envelopes(
        &output,
        &EnvelopeOptions {
            source_path: "survey.ts".to_owned(),
            ..EnvelopeOptions::default()
        },
    )?)
}

fn find_view(docs: &[Value], name: &str) -> TestResult<ViewIrV2> {
    let raw = docs
        .iter()
        .filter_map(|doc| {
            doc.pointer("/payload/extensions/norn.v2~11.0.0/views")?
                .as_array()
        })
        .flatten()
        .find(|view| view.get("viewId").and_then(Value::as_str) == Some(name))
        .ok_or("missing view")?;
    Ok(serde_json::from_value(raw.clone())?)
}

fn foundation() -> TestResult<[ArtifactEnvelope; 2]> {
    Ok([
        serde_json::from_str(include_str!(
            "../../../registry/packs/rea/artifacts/core.Process.interface.json"
        ))?,
        serde_json::from_str(include_str!(
            "../../../registry/core/artifacts/core.units.json"
        ))?,
    ])
}

fn check_codes(docs: &[Value]) -> TestResult<Vec<String>> {
    let artifacts: Vec<ArtifactEnvelope> = docs
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    Ok(norn_checker::v2_ext::check(&artifacts, &foundation()?)
        .into_iter()
        .map(|diag| diag.code.as_str().to_owned())
        .collect())
}

fn response_columns(
    public: &LabelSet,
    rating_label: &LabelSet,
) -> [(String, CoreType, LabelSet); 6] {
    [
        (
            "team".into(),
            CoreType::Text { max_bytes: 32 },
            public.clone(),
        ),
        (
            "rating".into(),
            CoreType::Int(IntRange { lo: -100, hi: 100 }),
            rating_label.clone(),
        ),
        (
            "score".into(),
            CoreType::Decimal(Box::new(widest_decimal(2))),
            public.clone(),
        ),
        (
            "rate".into(),
            CoreType::Decimal(Box::new(widest_decimal(8))),
            public.clone(),
        ),
        (
            "mass".into(),
            CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(2),
                unit: UnitRef {
                    system: UnitSystem::Ucum,
                    code: "kg".into(),
                },
            })),
            public.clone(),
        ),
        ("active".into(), CoreType::Bool, public.clone()),
    ]
}

fn make_row(
    team: &str,
    rating: i64,
    score: &str,
    rate: &str,
    mass: &str,
    active: bool,
) -> TestResult<RuntimeObject> {
    Ok(RuntimeObject::from([
        ("team".into(), RuntimeValue::String(team.to_owned())),
        ("rating".into(), RuntimeValue::from(rating)),
        ("score".into(), RuntimeValue::Number(Decimal::parse(score)?)),
        ("rate".into(), RuntimeValue::Number(Decimal::parse(rate)?)),
        ("mass".into(), RuntimeValue::Number(Decimal::parse(mass)?)),
        ("active".into(), RuntimeValue::Bool(active)),
    ]))
}

fn sample_rows() -> TestResult<Vec<RuntimeObject>> {
    Ok(vec![
        make_row("csat", 4, "4.00", "0.00000001", "1.00", true)?,
        make_row("csat", 5, "5.00", "0.00000001", "2.00", true)?,
        make_row("csat", 5, "5.00", "0.00000002", "2.00", true)?,
        make_row("ties_odd", 1, "1.25", "0.00000001", "1.00", true)?,
        make_row("ties_odd", 2, "1.26", "0.00000002", "1.00", true)?,
        make_row("ties_even", 2, "0.00", "0.00000002", "1.00", true)?,
        make_row("ties_even", 3, "0.01", "0.00000003", "1.00", true)?,
        make_row("neg_even", -1, "-0.01", "-0.00000002", "0.00", true)?,
        make_row("neg_even", 0, "0.00", "-0.00000003", "0.00", true)?,
        make_row("neg_frac", -1, "-0.01", "-0.00000001", "0.00", true)?,
        make_row("neg_frac", -1, "-0.01", "-0.00000001", "0.00", true)?,
        make_row("neg_frac", 0, "-0.02", "-0.00000002", "0.00", true)?,
        make_row("neg_odd", -2, "-1.00", "-0.00000001", "0.00", true)?,
        make_row("neg_odd", -1, "-1.00", "-0.00000002", "0.00", true)?,
        make_row("csat", 1, "1.00", "0.00000001", "1.00", false)?,
        make_row("csat", 1, "1.00", "0.00000001", "1.00", true)?,
    ])
}

#[test]
fn quantity_averages_bind_the_visible_unit_vocabulary() -> TestResult<()> {
    let artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_value(Value::Array(compile_envelopes(SURVEY_SOURCE)?))?;
    let base = foundation()?;
    let registry = std::collections::BTreeSet::new();
    let context = norn_checker::EntityArtifactSetContext {
        base: &base,
        registry: &registry,
        tenant: None,
    };
    let findings = norn_checker::check_artifact_set(&artifacts, &context);
    assert!(findings.is_empty(), "{findings:?}");
    let mut unpinned = artifacts;
    let entity = unpinned
        .iter_mut()
        .find(|doc| doc.artifact_id == "survey.Response.entity")
        .ok_or("missing response")?;
    let [dependency] = entity.dependencies.as_slice() else {
        return Err("expected exactly one unit dependency".into());
    };
    let catalog = base
        .iter()
        .find(|item| item.artifact_id == dependency.artifact_id)
        .ok_or("missing pinned vocabulary")?;
    assert_eq!(dependency.version.as_ref(), Some(&catalog.version));
    assert!(dependency.required);
    entity.dependencies.clear();
    assert!(
        norn_checker::check_artifact_set(&unpinned, &context)
            .iter()
            .any(|finding| finding.code.as_str() == "core.values.unit_mismatch")
    );
    Ok(())
}

#[test]
fn avg_compiles_types_and_rejects_invalid_targets() -> TestResult<()> {
    let docs = compile_envelopes(SURVEY_SOURCE)?;
    assert_eq!(check_codes(&docs)?, Vec::<String>::new());
    let scalar = SURVEY_SOURCE.replace(r#", unit: { system: "ucum", code: "kg" }"#, "");
    assert_ne!(scalar, SURVEY_SOURCE);
    let scalar_docs = compile_envelopes(&scalar)?;
    assert_eq!(check_codes(&scalar_docs)?, Vec::<String>::new());
    assert!(
        scalar_docs
            .iter()
            .all(|doc| doc.get("dependencies") == Some(&json!([])))
    );
    let scalar_view = find_view(&scalar_docs, "survey.summary")?;
    let avg_mass = scalar_view
        .select
        .iter()
        .find(|c| c.name == "avg_mass")
        .ok_or("missing mass")?;
    assert!(matches!(&avg_mass.ty, CoreType::Option { inner }
        if matches!(inner.as_ref(), CoreType::Decimal(d) if d.scale == 6)));

    let summary = find_view(&docs, "survey.summary")?;
    let col_ty = |name: &str| {
        summary
            .select
            .iter()
            .find(|col| col.name == name)
            .map(|col| &col.ty)
    };
    assert!(matches!(
        col_ty("avg_rating"),
        Some(CoreType::Option { inner })
            if matches!(inner.as_ref(), CoreType::Decimal(dec) if dec.scale == 6)
    ));
    assert!(matches!(col_ty("sum_rating"), Some(CoreType::Int(_))));
    assert!(matches!(
        col_ty("avg_score"),
        Some(CoreType::Option { inner })
            if matches!(inner.as_ref(), CoreType::Decimal(dec) if dec.scale == 6)
    ));
    assert!(matches!(
        col_ty("avg_rate"),
        Some(CoreType::Option { inner })
            if matches!(inner.as_ref(), CoreType::Decimal(dec) if dec.scale == 8)
    ));
    assert!(matches!(
        col_ty("avg_mass"),
        Some(CoreType::Option { inner })
            if matches!(
                inner.as_ref(),
                CoreType::Quantity(qty) if qty.amount.scale == 6 && qty.unit.code == "kg"
            )
    ));

    let client = v2::render_client(&docs, "survey.ts")?;
    assert!(client.contains("readonly avg_rating: Decimal | null"));
    assert!(client.contains("readonly avg_rate: Decimal | null"));
    assert!(client.contains("readonly sum_rating: number"));

    for bad_call in [
        r#"Agg.avg("maybe_rating")"#,
        r#"Agg.avg("maybe_score")"#,
        r#"Agg.avg("team")"#,
        r#"Agg.avg("grade")"#,
        r#"Agg.avg("active")"#,
        r#"Agg.avg("day")"#,
        r#"Agg.avg("seen_at")"#,
        r#"Agg.avg("currency")"#,
        r#"Agg.avg("missing")"#,
        r#"Agg.avg()"#,
        r#"Agg.avg("rating", "score")"#,
    ] {
        let invalid = SURVEY_SOURCE.replace(r#"Agg.avg("rating")"#, bad_call);
        assert!(
            matches!(
                compile_ts(&invalid)?,
                v2::Outcome::Err { diagnostics }
                    if diagnostics.iter().any(|diag| diag.code == "NORN-V2-VIEW")
            ),
            "{bad_call}"
        );
    }
    Ok(())
}

#[test]
fn avg_executes_exact_ties_negatives_empty_and_grouped_with_markings() -> TestResult<()> {
    let docs = compile_envelopes(SURVEY_SOURCE)?;
    let summary = find_view(&docs, "survey.summary")?;
    let by_team = find_view(&docs, "survey.by_team")?;
    let public = LabelSet::default();
    let restricted = LabelSet {
        level: 1,
        ..LabelSet::default()
    };
    let bus = ArrowSnapshotBus::new(0);
    let query = |view: &ViewIrV2, clearance: &LabelSet| -> TestResult<Value> {
        Ok(serde_json::to_value(
            bus.query_view(view, clearance, None)?.json_rows()?,
        )?)
    };
    let publish = |version, rows: &[RuntimeObject], row_labels, rating_label: &LabelSet| {
        let table = view_table_labelled(
            &summary.from.0,
            row_labels,
            &response_columns(&public, rating_label),
            rows,
        )?;
        bus.publish(version, &[table])?;
        Ok::<_, ViewError>(())
    };
    let empty_summary = json!([{
        "avg_rating": null, "sum_rating": 0, "avg_score": null,
        "avg_rate": null, "avg_mass": null, "count": 0
    }]);

    publish(1, &[], vec![], &public)?;
    assert_eq!(query(&summary, &public)?, empty_summary);
    assert_eq!(query(&by_team, &public)?, json!([]));

    let inactive = [make_row("csat", 5, "5.00", "0.00000001", "1.00", false)?];
    publish(2, &inactive, vec![public.clone()], &public)?;
    assert_eq!(query(&summary, &public)?, empty_summary);
    assert_eq!(query(&by_team, &public)?, json!([]));

    let rows = sample_rows()?;
    let mut labels = vec![public.clone(); rows.len()];
    if let Some(last) = labels.last_mut() {
        *last = restricted.clone();
    }
    publish(3, &rows, labels, &public)?;

    assert_eq!(
        query(&by_team, &public)?,
        json!([
            {"team":"csat","avg_rating":"4.666667","sum_rating":14,"avg_score":"4.666667","avg_rate":"0.00000001","avg_mass":"1.666667","count":3},
            {"team":"ties_even","avg_rating":"2.500000","sum_rating":5,"avg_score":"0.005000","avg_rate":"0.00000002","avg_mass":"1.000000","count":2},
            {"team":"ties_odd","avg_rating":"1.500000","sum_rating":3,"avg_score":"1.255000","avg_rate":"0.00000002","avg_mass":"1.000000","count":2},
            {"team":"neg_even","avg_rating":"-0.500000","sum_rating":-1,"avg_score":"-0.005000","avg_rate":"-0.00000002","avg_mass":"0.000000","count":2},
            {"team":"neg_frac","avg_rating":"-0.666667","sum_rating":-2,"avg_score":"-0.013333","avg_rate":"-0.00000001","avg_mass":"0.000000","count":3},
            {"team":"neg_odd","avg_rating":"-1.500000","sum_rating":-3,"avg_score":"-1.000000","avg_rate":"-0.00000002","avg_mass":"0.000000","count":2}
        ])
    );
    assert_eq!(
        query(&summary, &public)?,
        json!([{"avg_rating":"1.142857","sum_rating":16,"avg_score":"1.033571","avg_rate":"0.00000000","avg_mass":"0.642857","count":14}])
    );
    let restricted_summary = json!([{"avg_rating":"1.133333","sum_rating":17,"avg_score":"1.031333","avg_rate":"0.00000000","avg_mass":"0.666667","count":15}]);
    assert_eq!(query(&summary, &restricted)?, restricted_summary);

    publish(4, &rows, vec![], &restricted)?;
    assert!(matches!(
        bus.query_view(&summary, &public, None),
        Err(ViewError::Withheld(_))
    ));
    assert_eq!(query(&summary, &restricted)?, restricted_summary);
    Ok(())
}

fn stream_pages(
    view: &ViewIrV2,
    max_groups: usize,
    pages: impl IntoIterator<Item = Result<(u64, SnapshotTable), ViewError>>,
) -> Result<ViewRows, ViewError> {
    let query = GroupedView::new(
        view,
        LabelSet::default(),
        std::collections::BTreeMap::new(),
        None,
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
fn avg_streaming_grouped_view_accumulates_globally_without_partials() -> TestResult<()> {
    let docs = compile_envelopes(SURVEY_SOURCE)?;
    let by_team = find_view(&docs, "survey.by_team")?;
    let public = LabelSet::default();
    let restricted = LabelSet {
        level: 1,
        ..LabelSet::default()
    };
    let make_page = |rows: &[RuntimeObject], labels: Vec<LabelSet>, rating_label: &LabelSet| {
        view_table_labelled(
            &by_team.from.0,
            labels,
            &response_columns(&public, rating_label),
            rows,
        )
    };

    let page_one_rows = vec![
        make_row("alpha", 1, "1.00", "0.00000001", "1.00", true)?,
        make_row("beta", 5, "5.00", "0.00000001", "1.00", true)?,
    ];
    let page_two_rows = vec![
        make_row("alpha", 4, "4.00", "0.00000004", "1.00", true)?,
        make_row("alpha", 4, "4.00", "0.00000004", "1.00", true)?,
        make_row("beta", 5, "5.00", "0.00000002", "1.00", true)?,
        make_row("beta", 4, "4.00", "0.00000000", "1.00", true)?,
        make_row("alpha", 100, "100.00", "1.00000000", "1.00", true)?,
    ];
    let page_one = make_page(&page_one_rows, vec![public.clone(); 2], &public)?;
    let page_two = make_page(
        &page_two_rows,
        vec![
            public.clone(),
            public.clone(),
            public.clone(),
            public.clone(),
            restricted.clone(),
        ],
        &public,
    )?;

    let answer = stream_pages(&by_team, 4, [Ok((7, page_one.clone())), Ok((7, page_two))])?;
    assert_eq!(answer.version, 7);
    assert_eq!(
        serde_json::to_value(answer.json_rows()?)?,
        json!([
            {"team":"beta","avg_rating":"4.666667","sum_rating":14,"avg_score":"4.666667","avg_rate":"0.00000001","avg_mass":"1.000000","count":3},
            {"team":"alpha","avg_rating":"3.000000","sum_rating":9,"avg_score":"3.000000","avg_rate":"0.00000003","avg_mass":"1.000000","count":3}
        ])
    );

    let withheld_page = make_page(&page_one_rows, vec![public.clone(); 2], &restricted)?;
    assert!(matches!(
        stream_pages(
            &by_team,
            4,
            [Ok((7, page_one.clone())), Ok((8, page_one.clone()))]
        ),
        Err(ViewError::Contract(_))
    ));
    assert!(matches!(
        stream_pages(&by_team, 1, [Ok((7, page_one.clone()))]),
        Err(ViewError::GroupLimit)
    ));
    assert!(matches!(
        stream_pages(&by_team, 4, [Ok((7, page_one)), Ok((7, withheld_page))]),
        Err(ViewError::Withheld(_))
    ));
    Ok(())
}

#[test]
fn avg_checker_enforces_currency_and_allows_non_additive() -> TestResult<()> {
    let undeclared = MONETARY_SOURCE.replace(r#"additivity: { kind: "non_additive" },"#, "");
    let mismatch = "metric.validation.currency_source_mismatch";
    let cases = [
        (
            MONETARY_SOURCE,
            r#"groupBy: ["currency"],"#,
            r#"code: (r) => r.currency, avg: Agg.avg("fee"),"#,
            "",
        ),
        (
            MONETARY_SOURCE,
            r#"where: (r) => r.position > 0 && "USD" === r.currency,"#,
            r#"avg: Agg.avg("fee"),"#,
            "",
        ),
        (MONETARY_SOURCE, "", r#"avg: Agg.avg("fee"),"#, mismatch),
        (
            MONETARY_SOURCE,
            r#"groupBy: ["currency"],"#,
            r#"avg: Agg.avg("fee"),"#,
            mismatch,
        ),
        (
            MONETARY_SOURCE,
            r#"groupBy: ["currency"],"#,
            r#"code: (r) => r.currency, total: Agg.sum("fee"),"#,
            "metric.validation.invalid_additivity",
        ),
        (
            undeclared.as_str(),
            r#"groupBy: ["currency"],"#,
            r#"code: (r) => r.currency, avg: Agg.avg("fee"),"#,
            "",
        ),
        (
            undeclared.as_str(),
            r#"groupBy: ["currency"],"#,
            r#"code: (r) => r.currency, total: Agg.sum("fee"),"#,
            "metric.validation.undeclared_additivity",
        ),
    ];
    for (model, clause, select, expected_code) in cases {
        let source = format!(
            "{model}\nexport const checkView = Norn.view(billing, {{ id: \"check_view\", from: Line, {clause} select: {{ {select} n: Agg.count() }} }})"
        );
        let docs = compile_envelopes(&source)?;
        let codes = check_codes(&docs)?;
        if expected_code.is_empty() {
            assert_eq!(codes, Vec::<String>::new(), "{clause} {select}");
        } else {
            assert!(
                codes.iter().any(|code| code == expected_code),
                "{expected_code}: {codes:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn presented_measures_bind_currency_paths_to_the_stored_field() -> TestResult<()> {
    for (select, options) in [
        ("price:r=>r.fee,code:r=>r.currency", r#"title:"Charges","#),
        (
            r#"price:Agg.avg("fee"),code:r=>r.currency"#,
            r#"groupBy:["currency"],"#,
        ),
    ] {
        let source = format!(
            r#"{MONETARY_SOURCE}
export const amounts = Norn.view(billing, {{ id:"charges", from:Line, {options} select:{{ {select} }} }})"#
        );
        let mut docs = compile_envelopes(&source)?;
        let codes = check_codes(&docs)?;
        assert!(codes.is_empty(), "{codes:?}");
        let columns = docs
            .iter_mut()
            .find_map(|doc| doc.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select"))
            .and_then(Value::as_array_mut)
            .ok_or("missing selected columns")?;
        assert!(
            columns
                .iter()
                .any(|col| col["name"] == "code" && col.get("currencySource").is_none())
        );
        let price = columns
            .iter_mut()
            .find(|c| c["name"] == "price")
            .ok_or("missing price")?;
        assert_eq!(price["currencySource"], json!({"property":"currency"}));
        let price = price.as_object_mut().ok_or("missing price field")?;
        price.remove("currencySource").ok_or("missing price path")?;
        let expected = ["metric.validation.currency_source_mismatch"];
        assert_eq!(check_codes(&docs)?, expected);
        let price = docs
            .iter_mut()
            .find_map(|doc| doc.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select/0"))
            .ok_or("missing first column")?;
        assert_eq!(price["name"], "price");
        price["currencySource"] = json!({"property":"position"});
        assert_eq!(check_codes(&docs)?, expected);
    }
    Ok(())
}

#[test]
fn amounts_keep_their_currency_in_group_keys_and_presented_rows() -> TestResult<()> {
    for (options, select, valid) in [
        ("", "price:r=>r.fee", true),
        (r#"title:"Charges","#, "price:r=>r.fee", false),
        (
            r#"title:"Charges",fields:{code:{hidden:true}},"#,
            "price:r=>r.fee,code:r=>r.currency",
            false,
        ),
        (
            r#"summaryColumns:["price"],"#,
            "price:r=>r.fee,code:r=>r.currency",
            false,
        ),
        (
            r#"summaryColumns:["price","code"],"#,
            "price:r=>r.fee,code:r=>r.currency",
            true,
        ),
        (
            r#"titleProperty:"price",summaryColumns:["code"],"#,
            "price:r=>r.fee,code:r=>r.currency",
            false,
        ),
        (r#"groupBy:["fee"],"#, "price:r=>r.fee,n:Agg.count()", false),
        (r#"groupBy:["fee"],"#, "n:Agg.count()", false),
        (
            r#"groupBy:["fee","currency"],"#,
            "price:r=>r.fee,n:Agg.count()",
            false,
        ),
        (
            r#"groupBy:["fee","currency"],"#,
            "price:r=>r.fee,code:r=>r.currency,n:Agg.count()",
            true,
        ),
        (
            r#"groupBy:["fee"],where:r=>r.currency==="USD","#,
            "price:r=>r.fee,n:Agg.count()",
            true,
        ),
    ] {
        let docs = compile_envelopes(&format!(
            r#"{MONETARY_SOURCE}
export const amounts = Norn.view(billing, {{ id:"charges", from:Line, {options} select:{{ {select} }} }})"#
        ))?;
        let codes = check_codes(&docs)?;
        if valid {
            assert!(codes.is_empty(), "{options} {select}: {codes:?}");
        } else {
            assert_eq!(
                codes,
                ["metric.validation.currency_source_mismatch"],
                "{options} {select}"
            );
        }
    }
    Ok(())
}

#[test]
fn linked_price_uses_the_same_link_for_its_currency() -> TestResult<()> {
    let source = r#"export const Charge = Norn.object(billing, {
  name: "Charge", implements: ["core.Process"],
  properties: { note: T.text({ maxBytes: 32 }), currency: T.currency() },
  links: { line: T.link(Line, "one") },
})
export const receipts = Norn.view(billing, {
  id: "receipts", from: Charge, title: "Receipts", select: { price: r=>r.line.fee, code: r=>r.line.currency },
})"#;
    let docs = compile_envelopes(&format!("{MONETARY_SOURCE}\n{source}"))?;
    let view = find_view(&docs, "billing.receipts")?;
    let price = view
        .select
        .iter()
        .find(|column| column.name == "price")
        .ok_or("missing price")?;
    assert_eq!(
        json!(price.currency_source),
        json!({"links":["line"],"property":"currency"})
    );
    assert_eq!(check_codes(&docs)?, Vec::<String>::new());
    let wrong = source.replace("r.line.currency", "r.currency");
    assert_ne!(source, wrong);
    let docs = compile_envelopes(&format!("{MONETARY_SOURCE}\n{wrong}"))?;
    assert_eq!(
        check_codes(&docs)?,
        ["metric.validation.currency_source_mismatch"]
    );
    Ok(())
}

#[test]
fn avg_never_discards_a_unit_or_a_currency_label() -> TestResult<()> {
    for (projection, extra, issue) in [
        (
            "",
            json!({"unitSource":["position"]}),
            "metric.validation.invalid_measure",
        ),
        (
            r#"summaryColumns:["avg"],"#,
            json!({}),
            "metric.validation.currency_source_mismatch",
        ),
        (
            "",
            json!({"perUnit":{"system":"ucum","code":"kg"}}),
            "v2.core.admit",
        ),
        (
            r#"fields: { code: { hidden: true } },"#,
            json!({}),
            "metric.validation.currency_source_mismatch",
        ),
        (
            r#"fields: { code: { technical: true } },"#,
            json!({}),
            "metric.validation.currency_source_mismatch",
        ),
    ] {
        let source = format!(
            "{MONETARY_SOURCE}\nexport const rates = Norn.view(billing, {{ id: \"rates\", from: Line, {projection} groupBy: [\"currency\"], select: {{ code: (r) => r.currency, avg: Agg.avg(\"fee\") }} }})"
        );
        let mut docs = compile_envelopes(&source)?;
        let ty = docs
            .iter_mut()
            .find(|doc| doc["artifactId"] == "billing.Line.entity")
            .and_then(|line| line.pointer_mut("/payload/objectType/properties"))
            .and_then(Value::as_array_mut)
            .and_then(|props| props.iter_mut().find(|prop| prop["id"] == "fee"))
            .and_then(|fee| fee.get_mut("type"))
            .and_then(Value::as_object_mut)
            .ok_or("missing fee type")?;
        if extra.get("unitSource").is_some() {
            ty.remove("currencySource");
        }
        ty.extend(
            extra
                .as_object()
                .ok_or("expected structured mutation")?
                .clone(),
        );
        if extra.get("unitSource").is_some() {
            let column = docs
                .iter_mut()
                .find_map(|doc| {
                    doc.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select/1")
                })
                .and_then(Value::as_object_mut)
                .ok_or("missing average")?;
            column
                .remove("currencySource")
                .ok_or("missing currency path")?;
        }
        let codes = check_codes(&docs)?;
        assert_eq!(codes, [issue]);
    }
    Ok(())
}

#[test]
fn unit_dimensions_stay_visible_for_each_summary_measure() -> TestResult<()> {
    for (condition, projection, valid) in [
        ("", r#"summaryColumns:["team","avg"],"#, true),
        ("", r#"summaryColumns:["avg"],"#, false),
        ("", r#"titleProperty:"avg",summaryColumns:["team"],"#, false),
        (
            r#"where:r=>r.team==="CUP","#,
            r#"fields:{team:{technical:true}},"#,
            false,
        ),
    ] {
        let source = format!(
            r#"{SURVEY_SOURCE}
export const units = Norn.view(survey,{{id:"units",from:Response,{condition}{projection}
  groupBy:["team"],select:{{team:r=>r.team,avg:Agg.avg("score")}}
}})"#
        )
        .replace(r#", unit: { system: "ucum", code: "kg" }"#, "");
        let mut docs = compile_envelopes(&source)?;
        let object = docs
            .iter_mut()
            .find(|d| d["artifactId"] == "survey.Response.entity")
            .ok_or("missing Response")?;
        let views = object
            .pointer_mut("/payload/extensions/norn.v2~11.0.0/views")
            .and_then(Value::as_array_mut)
            .ok_or("missing survey views")?;
        views.retain(|v| v["viewId"] == "survey.units");
        assert_eq!(views.len(), 1);
        let score = object
            .pointer_mut("/payload/objectType/properties")
            .and_then(Value::as_array_mut)
            .and_then(|props| props.iter_mut().find(|p| p["id"] == "score"))
            .and_then(|p| p.get_mut("type"))
            .and_then(Value::as_object_mut)
            .ok_or("missing score")?;
        score.insert("unitSource".into(), json!(["team"]));
        let codes = check_codes(&docs)?;
        if valid {
            assert!(codes.is_empty(), "{codes:?}");
        } else {
            assert!(
                codes
                    .iter()
                    .any(|c| c == "metric.validation.invalid_measure"),
                "{codes:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn empty_rows_still_require_a_stored_average_path_and_exact_rounding() -> TestResult<()> {
    let summary = find_view(&compile_envelopes(SURVEY_SOURCE)?, "survey.summary")?;
    let bus = ArrowSnapshotBus::new(0);
    let public = LabelSet::default();
    let table = view_table_labelled(
        &summary.from.0,
        vec![],
        &response_columns(&public, &public),
        &[],
    )?;
    bus.publish(1, &[table])?;
    for which in ["path", "rounding"] {
        let mut view = summary.clone();
        let column = view
            .select
            .iter_mut()
            .find(|c| c.name == "avg_rating")
            .ok_or("missing rating")?;
        if which == "path" {
            let norn_ir::v2::view::ViewValue::Aggregate { path, .. } = &mut column.value else {
                return Err("missing aggregate".into());
            };
            *path = None;
        } else {
            let CoreType::Option { inner } = &mut column.ty else {
                return Err("expected optional result".into());
            };
            let CoreType::Decimal(dec) = inner.as_mut() else {
                return Err("expected decimal".into());
            };
            dec.rounding = None;
        }
        assert!(
            matches!(
                bus.query_view(&view, &public, None),
                Err(ViewError::Column { .. })
            ),
            "{which}"
        );
    }
    Ok(())
}

#[test]
fn avg_checker_and_runtime_reject_ratio_narrow_scale_and_nullable_ir() -> TestResult<()> {
    let ratio_source = format!(
        "{MONETARY_SOURCE}\nexport const checkView = Norn.view(billing, {{ id: \"check_view\", from: Line, groupBy: [\"currency\"], select: {{ code: (r) => r.currency, avg: Agg.avg(\"fee\"), n: Agg.count() }} }})"
    );
    let mut ratio_docs = compile_envelopes(&ratio_source)?;
    let line_doc = ratio_docs
        .iter_mut()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some("billing.Line.entity"))
        .ok_or("missing Line entity")?;
    let fee_ty = line_doc
        .pointer_mut("/payload/objectType/properties")
        .and_then(Value::as_array_mut)
        .and_then(|props| {
            props
                .iter_mut()
                .find(|prop| prop.get("id").and_then(Value::as_str) == Some("fee"))
        })
        .and_then(|prop| prop.get_mut("type"))
        .and_then(Value::as_object_mut)
        .ok_or("missing fee type")?;
    fee_ty.insert(
        "additivity".into(),
        json!({ "kind": "ratio", "numerator": "position", "denominator": "position" }),
    );
    assert!(
        check_codes(&ratio_docs)?
            .iter()
            .any(|code| code == "metric.validation.ratio_aggregation")
    );

    let mut narrow_docs = compile_envelopes(SURVEY_SOURCE)?;
    let response_doc = narrow_docs
        .iter_mut()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some("survey.Response.entity"))
        .ok_or("missing Response entity")?;
    let avg_col = response_doc
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select/0/ty/inner")
        .and_then(Value::as_object_mut)
        .ok_or("missing avg_rating column")?;
    avg_col.insert("scale".into(), json!(2));
    avg_col.insert("lo".into(), json!("-100.00"));
    avg_col.insert("hi".into(), json!("100.00"));
    assert!(
        check_codes(&narrow_docs)?
            .iter()
            .any(|code| code == "v2.core.admit")
    );
    let narrow_view = find_view(&narrow_docs, "survey.summary")?;
    let bus = ArrowSnapshotBus::new(0);
    let public = LabelSet::default();
    let table = view_table_labelled(
        &narrow_view.from.0,
        vec![],
        &response_columns(&public, &public),
        &[],
    )?;
    bus.publish(1, &[table])?;
    assert!(matches!(
        bus.query_view(&narrow_view, &public, None),
        Err(ViewError::Column { .. })
    ));

    let mut nullable_docs = compile_envelopes(SURVEY_SOURCE)?;
    let resp_nullable = nullable_docs
        .iter_mut()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some("survey.Response.entity"))
        .ok_or("missing Response entity")?;
    let avg_path = resp_nullable
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select/0/value/path")
        .and_then(Value::as_object_mut)
        .ok_or("missing avg_rating path")?;
    avg_path.insert("property".into(), json!("maybe_rating"));
    assert!(
        check_codes(&nullable_docs)?
            .iter()
            .any(|code| code == "v2.core.admit")
    );
    Ok(())
}
