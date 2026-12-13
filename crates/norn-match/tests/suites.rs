//! The compiled DAG, the coverage report and the inspected-column set against
//! a naive source-order first-match interpreter.
#![cfg(not(target_arch = "wasm32"))]

#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test oracle and fixtures"
)]
mod cases {
    use norn_ir::ZenExpression;
    use norn_ir::entity_v2::property::DecimalLiteral;
    use norn_ir::jdm::{
        JdmDecisionTableContent, JdmGraph, JdmHitPolicy, JdmNode, JdmTableInput, JdmTableRow,
    };
    use norn_ir::v2::core::{Block, Literal, Op};
    use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ValueId};
    use norn_ir::v2::matching::{Arm, Exhaustiveness, HitPolicyV3, MatchTable, Pat};
    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
    use norn_match::decimal::{format_units, to_units_exact};
    use norn_match::lower_jdm::{CellReason, LowerError, lower_decision_table, lower_graph};
    use norn_match::{
        DEFAULT_BUDGET, DEFAULT_MAX_NODES, EvalStep, MatchCursor, MatchError, Value, analyze_match,
        compile_match, eval_match, eval_match_all, step_match,
    };
    use norn_testkit::hegel::generators as gs;
    use norn_testkit::hegel::{Hegel, Settings, TestCase};

    const ENUM: [&str; 3] = ["a", "b", "c"];

    type RawArm = (bool, i64, i64, u8, u8, Option<(i128, i128)>, bool);

    fn id(at: usize) -> ArmId {
        ArmId::from_raw(u32::try_from(at).unwrap())
    }

    fn dec(text: &str) -> DecimalLiteral {
        DecimalLiteral(text.to_owned())
    }

    fn decimal_column(scale: u8, lo: &str, hi: &str) -> CoreType {
        CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: dec(lo),
            hi: dec(hi),
            rounding: None,
        }))
    }

    fn int_column() -> Vec<CoreType> {
        vec![CoreType::Int(IntRange { lo: 0, hi: 7 })]
    }

    fn arm(pats: Vec<Pat>, guarded: bool) -> Arm {
        let body = Block {
            lets: Vec::new(),
            result: ValueId::from_raw(0),
        };
        Arm {
            pats,
            guard: guarded.then(|| body.clone()),
            body,
        }
    }

    fn table(hit_policy: HitPolicyV3, columns: Vec<CoreType>, arms: Vec<Arm>) -> MatchTable {
        let mut ids = IdxVec::new();
        for arm in arms {
            ids.push(arm).unwrap();
        }
        MatchTable {
            hit_policy,
            columns,
            arms: ids,
        }
    }

    fn holds(pat: &Pat, value: &Value) -> bool {
        let units = |text: &DecimalLiteral| to_units_exact(text.as_str(), 9).expect("fits");
        match (pat, value) {
            (Pat::Wild, _) | (Pat::None, Value::Absent) => true,
            (Pat::Bool { value: want }, Value::Bool(got)) => want == got,
            (Pat::IntRange(range), Value::Int(got)) => (range.lo..=range.hi).contains(got),
            (Pat::DecInterval { lo, hi, .. }, Value::Decimal(got)) => {
                (units(lo)..=units(hi)).contains(&units(got))
            }
            (Pat::EnumIn { values }, Value::Enum(got))
            | (Pat::TextIn { values }, Value::Text(got)) => values.contains(got),
            (Pat::Some { inner }, Value::Present(got)) => holds(inner, got),
            _ => false,
        }
    }

    fn arm_holds(arm: &Arm, values: &[Value]) -> bool {
        arm.pats
            .iter()
            .zip(values)
            .all(|(pat, value)| holds(pat, value))
    }

    fn first_match(
        table: &MatchTable,
        values: &[Value],
        guard: impl Fn(usize) -> bool,
    ) -> Option<ArmId> {
        table
            .arms
            .iter()
            .enumerate()
            .find(|(at, arm)| arm_holds(arm, values) && (arm.guard.is_none() || guard(*at)))
            .map(|(at, _)| id(at))
    }

    fn replay(pat: &Pat) -> Value {
        match pat {
            Pat::Bool { value } => Value::Bool(*value),
            Pat::IntRange(range) => {
                assert_eq!(range.lo, range.hi);
                Value::Int(range.lo)
            }
            Pat::DecInterval { lo, hi, .. } => {
                assert_eq!(lo, hi);
                Value::Decimal(lo.clone())
            }
            Pat::EnumIn { values } => {
                assert_eq!(values.len(), 1);
                Value::Enum(values.first().unwrap().clone())
            }
            Pat::TextIn { values } => {
                assert_eq!(values.len(), 1);
                Value::Text(values.first().unwrap().clone())
            }
            Pat::None => Value::Absent,
            Pat::Some { inner } => Value::Present(Box::new(replay(inner))),
            Pat::Wild => panic!("missing rows are concrete"),
        }
    }

    fn columns() -> Vec<CoreType> {
        vec![
            CoreType::Int(IntRange { lo: 0, hi: 7 }),
            CoreType::Enum {
                values: ENUM.iter().map(|name| (*name).to_owned()).collect(),
            },
            CoreType::Option {
                inner: Box::new(CoreType::Bool),
            },
            decimal_column(1, "0", "1.5"),
        ]
    }

    fn domains() -> Vec<Vec<Value>> {
        let present = |flag| Value::Present(Box::new(Value::Bool(flag)));
        vec![
            (0..8).map(Value::Int).collect(),
            ENUM.iter()
                .map(|name| Value::Enum((*name).to_owned()))
                .collect(),
            vec![Value::Absent, present(false), present(true)],
            (0..=15)
                .map(|units| Value::Decimal(format_units(units, 1)))
                .collect(),
        ]
    }

    fn raw_arm(raw: &RawArm) -> Arm {
        let (ranged, lo, hi, set, optional, interval, guarded) = raw;
        let some = |inner| Pat::Some {
            inner: Box::new(inner),
        };
        let int = if *ranged {
            Pat::IntRange(IntRange { lo: *lo, hi: *hi })
        } else {
            Pat::Wild
        };
        let enumerated = if *set == 8 {
            Pat::Wild
        } else {
            Pat::EnumIn {
                values: ENUM
                    .iter()
                    .zip([1_u8, 2, 4])
                    .filter(|(_, bit)| set & bit != 0)
                    .map(|(name, _)| (*name).to_owned())
                    .collect(),
            }
        };
        let optional = match optional {
            0 => Pat::Wild,
            1 => Pat::None,
            2 => some(Pat::Bool { value: true }),
            3 => some(Pat::Bool { value: false }),
            _ => some(Pat::Wild),
        };
        let decimal = interval.map_or(Pat::Wild, |(lo, hi)| Pat::DecInterval {
            scale: 2,
            lo: format_units(lo, 2),
            hi: format_units(hi, 2),
        });
        arm(vec![int, enumerated, optional, decimal], *guarded)
    }

    fn positions(domains: &[Vec<Value>]) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new()];
        for domain in domains {
            out = out
                .iter()
                .flat_map(|prefix| {
                    (0..domain.len()).map(move |at| {
                        let mut next: Vec<usize> = prefix.clone();
                        next.push(at);
                        next
                    })
                })
                .collect();
        }
        out
    }

    fn index_of(domains: &[Vec<Value>], point: &[usize]) -> usize {
        point
            .iter()
            .zip(domains)
            .fold(0, |acc, (at, domain)| acc * domain.len() + at)
    }

    fn check_table(raw: &[RawArm], policy: HitPolicyV3) {
        let table = table(policy, columns(), raw.iter().map(raw_arm).collect());
        let domains = domains();
        let points = positions(&domains);
        let values: Vec<Vec<Value>> = points
            .iter()
            .map(|point| {
                point
                    .iter()
                    .zip(&domains)
                    .map(|(at, domain)| domain[*at].clone())
                    .collect()
            })
            .collect();
        let guarded: Vec<bool> = table.arms.iter().map(|arm| arm.guard.is_some()).collect();
        let matched: Vec<Vec<bool>> = values
            .iter()
            .map(|value| table.arms.iter().map(|arm| arm_holds(arm, value)).collect())
            .collect();
        let covered = |row: &Vec<bool>, below: usize| {
            row.iter()
                .zip(&guarded)
                .take(below)
                .any(|(hit, guarded)| *hit && !*guarded)
        };
        let report = analyze_match(&table, DEFAULT_BUDGET).unwrap();
        let count = guarded.len();
        match &report.exhaustiveness {
            Exhaustiveness::Exhaustive => assert!(matched.iter().all(|row| covered(row, count))),
            Exhaustiveness::Missing { rows } => {
                for row in rows {
                    let replayed: Vec<Value> = row.iter().map(replay).collect();
                    assert!(values.contains(&replayed), "{row:?} is a domain value");
                    let mut arms = table.arms.iter().zip(&guarded);
                    assert!(!arms.any(|(arm, guarded)| !*guarded && arm_holds(arm, &replayed)));
                }
            }
            Exhaustiveness::TooLarge { bound } => panic!("small tables fit {bound} steps"),
        }
        let reachable = |arm: usize| {
            matched
                .iter()
                .any(|row| row[arm] && (policy == HitPolicyV3::Collect || !covered(row, arm)))
        };
        let unreachable: Vec<ArmId> = (0..count).filter(|arm| !reachable(*arm)).map(id).collect();
        assert_eq!(report.unreachable, unreachable);
        let mut overlaps = Vec::new();
        if policy == HitPolicyV3::Unique {
            for first in 0..count {
                for later in first + 1..count {
                    if matched.iter().any(|row| row[first] && row[later]) {
                        overlaps.push([id(first), id(later)]);
                    }
                }
            }
        }
        assert_eq!(report.overlaps, overlaps);
        let compiled = compile_match(&table, DEFAULT_MAX_NODES).unwrap();
        let collect = policy == HitPolicyV3::Collect;
        let mut outcomes = Vec::with_capacity(values.len());
        for (case, value) in values.iter().enumerate() {
            let oracle = |arm: usize| !(arm + case).is_multiple_of(3);
            let dag = eval_match_all(&compiled, value, |arm| {
                oracle(usize::try_from(arm.raw()).unwrap())
            });
            let hits = (0..count).filter(|at| matched[case][*at] && (!guarded[*at] || oracle(*at)));
            let linear: Vec<ArmId> = hits.take(if collect { count } else { 1 }).map(id).collect();
            assert_eq!(dag.unwrap(), linear);
            if !collect {
                outcomes.push(first_match(&table, value, |arm| arm % 2 == 0));
            }
        }
        for (point, outcome) in points.iter().zip(&outcomes) {
            let inspected = compiled.inspected_columns(*outcome);
            for (column, domain) in domains.iter().enumerate() {
                if inspected.contains(&column) {
                    continue;
                }
                for alternative in 0..domain.len() {
                    let mut moved = point.clone();
                    moved[column] = alternative;
                    assert_eq!(
                        outcomes[index_of(&domains, &moved)],
                        *outcome,
                        "column {column}"
                    );
                }
            }
        }
    }

    fn raw_arms(tc: &TestCase) -> Vec<RawArm> {
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
        (0..count)
            .map(|_| {
                let interval = tc.draw(gs::booleans()).then(|| {
                    let bound = || gs::integers::<i128>().min_value(0).max_value(169);
                    (tc.draw(bound()), tc.draw(bound()))
                });
                (
                    tc.draw(gs::booleans()),
                    tc.draw(gs::integers::<i64>().min_value(0).max_value(7)),
                    tc.draw(gs::integers::<i64>().min_value(0).max_value(7)),
                    tc.draw(gs::integers::<u8>().min_value(0).max_value(8)),
                    tc.draw(gs::integers::<u8>().min_value(0).max_value(4)),
                    interval,
                    tc.draw(gs::booleans()),
                )
            })
            .collect()
    }

    #[test]
    fn dag_and_report_agree_with_first_match() {
        let policies = [
            HitPolicyV3::First,
            HitPolicyV3::Unique,
            HitPolicyV3::Collect,
        ];
        Hegel::new(|tc| {
            let raw = raw_arms(&tc);
            let policy = tc.draw(gs::sampled_from(policies.to_vec()));
            check_table(&raw, policy);
        })
        .settings(
            Settings::new()
                .test_cases(64)
                .derandomize(true)
                .database(None),
        )
        .run();
    }

    fn interval(lo: &str, hi: &str) -> Pat {
        Pat::DecInterval {
            scale: 2,
            lo: dec(lo),
            hi: dec(hi),
        }
    }

    #[test]
    fn decimal_gaps_follow_the_column_scale() {
        let ranges = [interval("0", "1.00"), interval("1.01", "2")];
        norn_testkit::finite::check_property(2..=3, |scale| {
            let arms = ranges.iter().map(|p| arm(vec![p.clone()], false)).collect();
            let cols = vec![decimal_column(scale, "0", "2")];
            let tbl = table(HitPolicyV3::First, cols, arms);
            let report = analyze_match(&tbl, DEFAULT_BUDGET).unwrap();
            let compiled = compile_match(&tbl, DEFAULT_MAX_NODES).unwrap();
            let mut gap = false;
            for i in 0..=2000 {
                let text = format!("{}.{:03}", i / 1000, i % 1000);
                let got = eval_match(&compiled, &[Value::Decimal(dec(&text))], |_| true);
                if scale == 2 && i % 10 != 0 {
                    assert_eq!(got, Err(MatchError::BadValue { column: 0 }));
                    continue;
                }
                let arm = first_match(&tbl, &[Value::Decimal(dec(&text))], |_| true);
                gap |= arm.is_none();
                assert_eq!(got, Ok(arm));
            }
            assert_eq!(
                matches!(report.exhaustiveness, Exhaustiveness::Exhaustive),
                !gap
            );
            assert_eq!(
                eval_match(&compiled, &[Value::Decimal(dec("1.0005"))], |_| true),
                Err(MatchError::BadValue { column: 0 })
            );
        });
    }

    #[test]
    fn text_literals_always_need_a_default() {
        norn_testkit::finite::check_property(0..=8, |max| {
            for default in [true, false] {
                let literals = if max == 0 {
                    vec![""]
                } else {
                    vec!["", "a", "b"]
                };
                let values = literals.into_iter().map(str::to_owned).collect();
                let mut arms = vec![arm(vec![Pat::TextIn { values }], false)];
                if default {
                    arms.push(arm(vec![Pat::Wild], false));
                }
                let max_bytes = max.try_into().unwrap();
                let cols = vec![CoreType::Text { max_bytes }];
                let tbl = table(HitPolicyV3::First, cols, arms);
                let compiled = compile_match(&tbl, DEFAULT_MAX_NODES).unwrap();
                let report = analyze_match(&tbl, DEFAULT_BUDGET).unwrap();
                assert_eq!(
                    matches!(report.exhaustiveness, Exhaustiveness::Exhaustive),
                    default || max == 0
                );
                for unit in ["a", "b", "c", "z", "é"] {
                    for n in 0..=10 {
                        let s = unit.repeat(n);
                        let invalid = s.len() > max;
                        let point = [Value::Text(s)];
                        let expected = if invalid {
                            Err(MatchError::BadValue { column: 0 })
                        } else {
                            Ok(first_match(&tbl, &point, |_| true))
                        };
                        assert_eq!(eval_match(&compiled, &point, |_| true), expected);
                    }
                }
            }
        });
    }

    #[test]
    fn budgets_stop_adversarial_tables() {
        let columns = vec![CoreType::Int(IntRange { lo: 0, hi: 63 }); 6];
        let arms = (0..48_i64)
            .map(|at| {
                let mut pats = vec![Pat::Wild; 6];
                let hi = at + 15;
                let range = IntRange { lo: at, hi };
                pats[usize::try_from(at % 6).unwrap()] = Pat::IntRange(range);
                arm(pats, at % 2 == 0)
            })
            .collect();
        let tbl = table(HitPolicyV3::Unique, columns, arms);
        norn_testkit::finite::check_property(1..=32, |bound| {
            let expected = u64::try_from(bound).unwrap();
            assert_eq!(
                compile_match(&tbl, bound),
                Err(MatchError::TooLarge { bound: expected })
            );
        });
        let too_large = |n| {
            matches!(
                analyze_match(&tbl, n).unwrap().exhaustiveness,
                Exhaustiveness::TooLarge { .. }
            )
        };
        assert!((1..=10).all(too_large));
        assert!(!too_large(DEFAULT_BUDGET));
    }

    #[test]
    fn guards_hand_back_and_errors_are_typed() {
        let guarded = table(
            HitPolicyV3::First,
            int_column(),
            vec![arm(vec![Pat::Wild], true), arm(vec![Pat::Wild], false)],
        );
        let report = analyze_match(&guarded, DEFAULT_BUDGET).unwrap();
        assert_eq!(report.exhaustiveness, Exhaustiveness::Exhaustive);
        let compiled = compile_match(&guarded, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property([true, false], |answer| {
            let mut cursor = MatchCursor::new(&compiled, &[Value::Int(3)]).unwrap();
            assert_eq!(
                step_match(&mut cursor, Some(answer)),
                Err(MatchError::GuardProtocol)
            );
            assert_eq!(step_match(&mut cursor, None), Ok(EvalStep::Guard(id(0))));
            assert_eq!(
                step_match(&mut cursor, None),
                Err(MatchError::GuardProtocol)
            );
            let selected = EvalStep::Selected(id(usize::from(!answer)));
            assert_eq!(step_match(&mut cursor, Some(answer)), Ok(selected));
            assert_eq!(step_match(&mut cursor, None), Ok(selected));
        });
        let arms = vec![arm(vec![Pat::Wild], true)];
        let only_guarded = table(HitPolicyV3::First, int_column(), arms);
        let report = analyze_match(&only_guarded, DEFAULT_BUDGET).unwrap();
        let missing = Exhaustiveness::Missing {
            rows: vec![vec![Pat::IntRange(IntRange { lo: 3, hi: 3 })]],
        };
        assert_eq!(report.exhaustiveness, missing);
        let invalid = |v: &[Value]| MatchCursor::new(&compiled, v).err();
        assert_eq!(
            invalid(&[Value::Int(8)]),
            Some(MatchError::BadValue { column: 0 })
        );
        assert_eq!(
            invalid(&[]),
            Some(MatchError::ValueCount {
                expected: 1,
                found: 0
            })
        );
        for count in 2..6 {
            let bad = table(
                HitPolicyV3::First,
                int_column(),
                vec![arm(vec![Pat::Wild; count], false)],
            );
            assert_eq!(
                analyze_match(&bad, DEFAULT_BUDGET),
                Err(MatchError::Arity { arm: id(0) })
            );
        }
    }

    fn jdm_table(
        hit_policy: JdmHitPolicy,
        fields: &[&str],
        rows: &[&[&str]],
    ) -> JdmDecisionTableContent {
        let inputs = fields
            .iter()
            .map(|field| JdmTableInput {
                id: (*field).to_owned(),
                name: None,
                field: Some((*field).to_owned()),
                column_type: None,
            })
            .collect();
        let rules = rows
            .iter()
            .enumerate()
            .map(|(at, cells)| JdmTableRow {
                id: format!("r{at}"),
                description: None,
                cells: fields
                    .iter()
                    .zip(cells.iter())
                    .map(|(field, cell)| ((*field).to_owned(), ZenExpression((*cell).to_owned())))
                    .collect(),
            })
            .collect();
        JdmDecisionTableContent {
            hit_policy,
            inputs,
            outputs: Vec::new(),
            rules,
            input_field: None,
            output_path: None,
            execution_mode: None,
            pass_through: None,
        }
    }

    #[test]
    fn jdm_literal_tables_lower_to_checked_match_tables() {
        let columns = jdm_columns();
        let rows: [&[&str]; 3] = [
            &["< 100", "\"gold\""],
            &["[100..500)", ""],
            &[">= 500", "'gold', 'silver'"],
        ];
        let fields = ["amount", "tier"];
        let content = jdm_table(JdmHitPolicy::First, &fields, &rows);
        let lowered = lower_decision_table(&content, &columns).unwrap();
        assert_eq!(lowered.rows, ["r0", "r1", "r2"]);
        let compiled = compile_match(&lowered.table, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property(
            (0..=100_000).step_by(50).chain([4999, 9999, 49999]),
            |cents| {
                for tier in ["gold", "silver"] {
                    let amount = format!("{}.{:02}", cents / 100, cents % 100);
                    let values = [Value::Decimal(dec(&amount)), Value::Enum(tier.to_owned())];
                    let selected = match cents {
                        0..=9999 => (tier == "gold").then(|| id(0)),
                        10000..=49999 => Some(id(1)),
                        _ => Some(id(2)),
                    };
                    assert_eq!(eval_match(&compiled, &values, |_| true), Ok(selected));
                }
            },
        );
        let types = fields.map(String::from).into_iter().zip(columns).collect();
        let graph = JdmGraph {
            content_type: None,
            nodes: vec![JdmNode::DecisionTableNode {
                id: "table".to_owned(),
                name: "table".to_owned(),
                position: None,
                content,
            }],
            edges: Vec::new(),
            imports: Vec::new(),
            settings: None,
        };
        let expected = [("table".to_owned(), Ok(lowered))];
        assert_eq!(lower_graph(&graph, &types), expected);
    }

    fn jdm_columns() -> Vec<CoreType> {
        let tier = CoreType::Enum {
            values: ["gold".to_owned(), "silver".to_owned()].into(),
        };
        vec![decimal_column(2, "0", "1000"), tier]
    }

    #[test]
    fn jdm_options_lower_and_non_literal_cells_are_refused() {
        let columns = jdm_columns();
        let inner = Box::new(CoreType::Int(IntRange { lo: 0, hi: 9 }));
        let optional = [CoreType::Option { inner }];
        let cells: [&[&str]; 2] = [&["null"], &["(2..5]"]];
        let option_table = jdm_table(JdmHitPolicy::Unique, &["n"], &cells);
        let lowered = lower_decision_table(&option_table, &optional).unwrap();
        let compiled = compile_match(&lowered.table, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property(0..=9, |n| {
            let val = Value::Present(Box::new(Value::Int(n)));
            assert_eq!(
                eval_match(&compiled, &[val], |_| true),
                Ok((3..=5).contains(&n).then(|| id(1)))
            );
        });
        assert_eq!(
            eval_match(&compiled, &[Value::Absent], |_| true),
            Ok(Some(id(0)))
        );
        let amounts = include_str!("fixtures/invalid-thresholds.txt");
        for (input, cells, reason) in [
            ("tier", "gold", CellReason::NotLiteral),
            ("amount", amounts, CellReason::Unrepresentable),
        ] {
            for cell in cells.lines() {
                let fields = ["amount", "tier"];
                let row = fields.map(|name| if name == input { cell } else { "" });
                let table = jdm_table(JdmHitPolicy::First, &fields, &[&row]);
                let err = lower_decision_table(&table, &columns).unwrap_err();
                assert!(
                    matches!(err, LowerError::UnsupportedCell { row, input: key, cell: raw, reason: why }
                if row == "r0" && key == input && raw == cell && why == reason),
                    "{cell}"
                );
            }
        }
    }

    #[test]
    fn only_direct_paths_and_literal_outputs_lower() {
        let ty = [CoreType::Bool];
        norn_testkit::finite::check_property(
            ["n + 1", "f(x)", "$", "#", "a..b", "true", "1a"],
            |field| {
                let table = jdm_table(JdmHitPolicy::First, &[field], &[&["true"]]);
                let input = field.into();
                let error = LowerError::ExpressionColumn { input };
                assert_eq!(lower_decision_table(&table, &ty), Err(error));
            },
        );
        let mut table = jdm_table(JdmHitPolicy::First, &["r.flag"], &[&["true"]]);
        let output = norn_ir::jdm::JdmTableOutput {
            id: "out".into(),
            field: "result".into(),
            name: None,
            column_type: None,
        };
        table.outputs.push(output.clone());
        for raw in ["", "false"] {
            let mut bad = table.clone();
            bad.rules[0].cells = [("r.falg".into(), ZenExpression(raw.into()))].into();
            let err = lower_decision_table(&bad, &ty).unwrap_err();
            assert!(
                matches!(err, LowerError::UnknownColumn {row, column} if row == "r0" && column == "r.falg")
            );
        }
        for id in ["r.flag", "_id", "_description", " "] {
            table.outputs[0].id = id.into();
            let err = lower_decision_table(&table, &ty).unwrap_err();
            assert!(matches!(err, LowerError::InvalidOutput { .. }));
        }
        table.outputs[0] = output.clone();
        let max = "7922816251426433759354395033.5";
        let min = "-7922816251426433759354395033.5";
        let tiny = "0.0000000000000000000000000001";
        let mut lower = |cell: &str| {
            table.rules[0]
                .cells
                .insert("out".into(), ZenExpression(cell.into()));
            lower_decision_table(&table, &ty)
        };
        for (cell, expected) in [
            ("'a.b,c'", Literal::Text("a.b,c".into())),
            (max, Literal::Decimal(dec(max))),
            (min, Literal::Decimal(dec(min))),
            (tiny, Literal::Decimal(dec(tiny))),
        ] {
            let lowered = lower(cell).unwrap();
            let body = &lowered.table.arms.get(id(0)).unwrap().body;
            assert_eq!(body.lets[0].op, Op::Const { value: expected });
        }
        for cell in include_str!("fixtures/invalid-outputs.txt").lines() {
            let err = lower(cell).unwrap_err();
            assert!(matches!(err, LowerError::UnsupportedCell { .. }));
        }
        let mut table = jdm_table(JdmHitPolicy::First, &["r.flag"], &[&["true"], &["false"]]);
        let mut fee = output.clone();
        (fee.id, fee.field) = ("fee".into(), "amount".into());
        table.outputs = vec![output, fee];
        let amounts = ["2.50", "0.75"];
        for (row, amount) in table.rules.iter_mut().zip(amounts) {
            row.cells.insert("out".into(), ZenExpression("true".into()));
            row.cells.insert("fee".into(), ZenExpression(amount.into()));
        }
        let lowered = lower_decision_table(&table, &ty).unwrap();
        assert_eq!(lowered.rows, ["r0", "r1"]);
        for (i, arm) in lowered.table.arms.iter().enumerate() {
            let slot = |offset: usize| ValueId::from_raw(u32::try_from(i * 3 + offset).unwrap());
            let fields = [("result".into(), slot(0)), ("amount".into(), slot(1))].into();
            let amount = amounts[i];
            let qty = decimal_column(2, amount, amount);
            let members = [("result".into(), CoreType::Bool), ("amount".into(), qty)].into();
            let value = Literal::Decimal(dec(amount));
            assert_eq!(arm.body.lets[1].op, Op::Const { value });
            assert_eq!(arm.body.lets[2].ty, CoreType::Record { members });
            assert_eq!(arm.body.result, slot(2));
            assert_eq!(arm.body.lets[2].op, Op::Record { fields });
        }
        let bad_fields = ["result", " result ", "a.b", "fee[]", ""].map(|field| ("fee", field));
        let bad_ids = [("out", "amount"), ("r.flag", "amount")];
        for (key, field) in bad_fields.into_iter().chain(bad_ids) {
            let bad = &mut table.outputs[1];
            (bad.id, bad.field) = (key.into(), field.into());
            let err = lower_decision_table(&table, &ty).unwrap_err();
            assert!(matches!(err, LowerError::InvalidOutput { .. }));
        }
    }
}
