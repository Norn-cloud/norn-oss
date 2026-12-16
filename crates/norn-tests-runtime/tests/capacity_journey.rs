use norn_authoring::{EnvelopeOptions, v2};
use norn_ir::{
    RuntimeObject,
    v2::{
        label::LabelSet,
        ty::{CoreType, IntRange},
        view::ViewIrV2,
    },
};
use norn_olap_datafusion::{snapshot_bus::ArrowSnapshotBus, v2_view::view_table};
use serde_json::json;

#[test]
fn authored_attendance_to_closed_periods_and_capacity() -> Result<(), Box<dyn std::error::Error>> {
    let source = include_str!("../../norn-authoring/tests/fixtures/v2/dx/capacity.ts");
    let v2::Outcome::Ok(output) =
        v2::compile_source("/capacity.ts", source, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))?
    else {
        return Err("capacity fixture rejected".into());
    };
    let docs = v2::envelopes(&output, &EnvelopeOptions::default())?;
    let client = v2::render_client(&docs, "capacity.ts")?;
    assert!(client.contains(r#"RowCount<"cinema.Admission">"#));
    let view: ViewIrV2 = serde_json::from_value(
        docs.iter()
            .find_map(|doc| doc.pointer("/payload/extensions/norn.v2~11.0.0/views/0"))
            .ok_or("missing attendance view")?
            .clone(),
    )?;
    let goal = serde_json::from_value(json!({
        "population":"cinema.Admission","period":"period","count":"visitors","through":5,"advance":true,
        "horizon":1,"historyBlocks":5,"maxMae":1,"minCoverageBps":10000,
        "capacityPerUnit":10,"unitCost":20,"changeCost":1,"maxCost":100,
        "current":[1],"committed":[null],"alternatives":[[1],[2],[3],[4]]
    }))?;
    let label = LabelSet::default();
    let columns = [
        (
            "period".into(),
            CoreType::Int(IntRange {
                lo: 0,
                hi: 1_000_000,
            }),
            label.clone(),
        ),
        ("closed".into(), CoreType::Bool, label.clone()),
    ];
    let bus = ArrowSnapshotBus::new(0);
    for version in [1, 2] {
        let rows = (1_i64..=6)
            .flat_map(|period| {
                let visitors = if period == 6 { 30 } else { 10 };
                (0..visitors).map(move |_| {
                    RuntimeObject::from([
                        ("period".into(), period.into()),
                        ("closed".into(), (period < 6 || version == 2).into()),
                    ])
                })
            })
            .collect::<Vec<_>>();
        bus.publish(version, &[view_table(&view.from.0, &columns, &rows)?])?;
        let counts = bus.query_view(&view, &label, None)?.json_rows()?;
        let outcome = norn_checker::decision::evaluate(&goal, &view, &counts)
            .map_err(|b| format!("{b:?}"))?;
        if version == 1 {
            assert_eq!(outcome.through, 5);
            assert_eq!(outcome.frontier[0].index, 0);
        } else {
            assert_eq!(outcome.through, 6);
            assert_eq!(
                outcome.blocker,
                Some(norn_checker::decision::Blocker::UnqualifiedForecast)
            );
            assert_eq!(
                outcome.frontier,
                Vec::<norn_checker::decision::Alternative>::new()
            );
        }
    }
    Ok(())
}
