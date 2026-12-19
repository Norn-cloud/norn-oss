use norn_checker::decision::{Blocker, evaluate};
use norn_ir::v2::decision::{CapacityGoal, Recourse};
use norn_ir::v2::view::ViewIrV2;
use serde_json::{Value, json};

fn compare_submitted_plans(
    goal: &CapacityGoal,
    view: &ViewIrV2,
    rows: &[serde_json::Map<String, Value>],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut frontier_goal = goal.clone();
    frontier_goal.max_cost = 60;
    frontier_goal.current = vec![1, 1];
    frontier_goal.committed = vec![None, None];
    frontier_goal.alternatives = vec![vec![2, 1], vec![2, 2], vec![1, 2], vec![2, 3]];
    let mut measured = Vec::new();
    for (index, units) in frontier_goal.alternatives.iter().enumerate() {
        let mut single = frontier_goal.clone();
        single.alternatives = vec![units.clone()];
        let mut alternative = evaluate(&single, view, rows)
            .map_err(|b| format!("{b:?}"))?
            .frontier
            .into_iter()
            .next()
            .ok_or("missing feasible alternative")?;
        alternative.index = u16::try_from(index)?;
        measured.push(alternative);
    }
    let dominates = |a: &norn_checker::decision::Alternative,
                     b: &norn_checker::decision::Alternative| {
        a.cost <= b.cost
            && a.changes <= b.changes
            && a.uncovered <= b.uncovered
            && a.worst_shortfall <= b.worst_shortfall
            && a.covered_paths >= b.covered_paths
            && (a.cost < b.cost
                || a.changes < b.changes
                || a.uncovered < b.uncovered
                || a.worst_shortfall < b.worst_shortfall
                || a.covered_paths > b.covered_paths)
    };
    let expected_frontier = measured
        .iter()
        .filter(|candidate| {
            !measured
                .iter()
                .any(|other| other.index != candidate.index && dominates(other, candidate))
        })
        .map(|candidate| candidate.index)
        .collect::<Vec<_>>();
    let planned = evaluate(&frontier_goal, view, rows).map_err(|b| format!("{b:?}"))?;
    assert_eq!(planned.feasible, 4);
    assert_eq!(expected_frontier, [0, 1, 2]);
    assert_eq!(
        planned.frontier.iter().map(|a| a.index).collect::<Vec<_>>(),
        expected_frontier
    );
    let [first, better, tied, worse] = measured.as_slice() else {
        return Err("missing submitted alternatives".into());
    };
    let mut same_index = tied.clone();
    same_index.index = first.index;
    assert_eq!(first, &same_index);
    assert!(dominates(better, worse));
    let mut bounded_goal = frontier_goal;
    bounded_goal.alternatives = vec![vec![2, 3]];
    let bounded = evaluate(&bounded_goal, view, rows).map_err(|b| format!("{b:?}"))?;
    let mut expanded_goal = bounded_goal;
    expanded_goal.alternatives = vec![vec![2, 2], vec![2, 3]];
    let expanded = evaluate(&expanded_goal, view, rows).map_err(|b| format!("{b:?}"))?;
    let ([omitted], [submitted]) = (expanded.frontier.as_slice(), bounded.frontier.as_slice())
    else {
        return Err("expected one efficient plan per request".into());
    };
    assert!(dominates(omitted, submitted));
    assert_eq!(submitted.index, 0);
    assert_eq!(omitted.index, 0);
    Ok(())
}

fn attendance_goal() -> CapacityGoal {
    CapacityGoal {
        target: None,
        population: "demo.Admission".into(),
        period: "period".into(),
        count: "people".into(),
        through: 10,
        horizon: 2,
        history_blocks: 5,
        max_mae: 5,
        min_coverage_bps: 6000,
        advance: false,
        capacity_per_unit: 10,
        unit_cost: 10,
        change_cost: 1,
        max_cost: 44,
        current: vec![2, 1],
        committed: vec![Some(2), None],
        alternatives: vec![vec![2, 1], vec![2, 2], vec![2, 3], vec![1, 1]],
        recourse: vec![],
    }
}

#[test]
fn scoped_counts_to_rolling_capacity_frontier() -> Result<(), Box<dyn std::error::Error>> {
    let view: ViewIrV2 = serde_json::from_value(json!({
        "viewId":"demo.attendance", "from":"demo.Admission", "groupBy":["period"],
        "select":[
            {"name":"period","ty":{"kind":"int","lo":0,"hi":9999},"value":{"kind":"field","path":{"property":"period"}}},
            {"name":"people","ty":{"kind":"int","lo":0,"hi":9999},"value":{"kind":"aggregate","fun":"count"}}
        ],
        "orderBy":[{"column":"period","direction":"desc"}],"defaultLimit":20,"maxLimit":20
    }))?;
    let mut goal = attendance_goal();
    let mut rows = (1..=10)
        .rev()
        .map(|period| {
            let people = if period <= 2 { 20 } else { 10 };
            serde_json::Map::from_iter([
                ("period".into(), Value::from(period)),
                ("people".into(), Value::from(people)),
            ])
        })
        .collect::<Vec<_>>();
    let mut warm = norn_checker::decision::DecisionCache::default();
    let original = warm
        .evaluate(&goal, &view, &rows)
        .map_err(|b| format!("{b:?}"))?;
    assert_eq!(
        original
            .frontier
            .iter()
            .map(|a| (a.index, a.covered_paths, a.cost))
            .collect::<Vec<_>>(),
        [(0, 4, 30), (1, 5, 41)]
    );
    compare_submitted_plans(&goal, &view, &rows)?;
    assert_eq!(original.paths[0], [20, 20]);
    rows.reverse();
    assert_eq!(evaluate(&goal, &view, &rows), Ok(original));
    for count in [11, 18, 20, 20] {
        rows[0].insert("people".into(), count.into());
        assert_eq!(
            warm.evaluate(&goal, &view, &rows),
            evaluate(&goal, &view, &rows)
        );
    }
    goal.population = "demo.Scan".into();
    assert_eq!(
        evaluate(&goal, &view, &rows),
        Err(Blocker::PopulationMismatch)
    );
    goal.population = "demo.Admission".into();
    assert_eq!(
        evaluate(&goal, &view, &rows[1..]),
        Err(Blocker::IncompleteHistory)
    );
    rows.push(rows[0].clone());
    assert_eq!(evaluate(&goal, &view, &rows), Err(Blocker::AmbiguousPeriod));
    rows.pop();
    goal.recourse = vec![
        Some(Recourse {
            after: 1,
            at_least: 15,
            units: vec![1, 2],
        }),
        None,
        None,
        None,
    ];
    assert_eq!(
        evaluate(&goal, &view, &rows),
        Err(Blocker::AnticipatoryPlan)
    );
    goal.recourse[0] = Some(Recourse {
        after: 1,
        at_least: 15,
        units: vec![2, 2],
    });
    let result = evaluate(&goal, &view, &rows).map_err(|b| format!("{b:?}"))?;
    assert_eq!(result.frontier[0].covered_paths, 5);
    goal.max_cost = 30;
    assert_eq!(
        evaluate(&goal, &view, &rows).map(|v| v.blocker),
        Ok(Some(Blocker::NoFeasiblePlan))
    );
    goal.advance = true;
    assert_eq!(evaluate(&goal, &view, &rows), Err(Blocker::InvalidGoal));
    goal.committed.fill(None);
    rows.push(serde_json::from_value(json!({"period":11,"people":200}))?);
    rows.reverse();
    let shifted = evaluate(&goal, &view, &rows).map_err(|b| format!("{b:?}"))?;
    assert_eq!(shifted.through, 11);
    assert_eq!(shifted.blocker, Some(Blocker::UnqualifiedForecast));
    assert_eq!(
        shifted.frontier,
        Vec::<norn_checker::decision::Alternative>::new()
    );
    Ok(())
}
