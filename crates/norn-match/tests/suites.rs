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
    use norn_ir::entity_v2::property::DecimalLiteral;
    use norn_ir::jdm::{
        JdmDecisionTableContent, JdmGraph, JdmHitPolicy, JdmNode, JdmTableInput, JdmTableOutput,
        JdmTableRow,
    };
    use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, UnOp};
    use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ParamId, ValueId};
    use norn_ir::v2::matching::{Arm, Exhaustiveness, HitPolicyV3, MatchTable, Pat};
    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
    use norn_match::decimal::{format_units, to_units_exact};
    use norn_match::lower_jdm::{CellReason, LowerError, lower_decision_table, lower_graph};
    use norn_match::{
        DEFAULT_BUDGET, DEFAULT_MAX_NODES, EvalStep, MatchCursor, MatchError, Value, analyze_match,
        compile_match, eval_match, eval_match_all, step_match,
    };
    use norn_testkit::hegel::generators as gs;
    use norn_testkit::hegel::{Hegel, Settings, tuples};

    const ENUM: [&str; 3] = ["a", "b", "c"];
    type RawArm = (bool, i64, i64, u8, u8, Option<(i128, i128)>, bool);

    fn id(at: usize) -> ArmId {
        ArmId::from_raw(u32::try_from(at).unwrap())
    }
    fn vid(raw: u32) -> ValueId {
        ValueId::from_raw(raw)
    }
    fn dec(text: &str) -> DecimalLiteral {
        DecimalLiteral(text.to_owned())
    }
    fn irng(lo: i64, hi: i64) -> IntRange {
        IntRange { lo, hi }
    }
    fn dec_col(scale: u8, lo: &str, hi: &str) -> CoreType {
        let ty = DecimalTy {
            scale,
            lo: dec(lo),
            hi: dec(hi),
            rounding: None,
        };
        CoreType::Decimal(Box::new(ty))
    }
    fn int_col() -> Vec<CoreType> {
        vec![CoreType::Int(irng(0, 7))]
    }
    fn arm(pats: Vec<Pat>, guarded: bool) -> Arm {
        let body = Block {
            lets: Vec::new(),
            result: vid(0),
        };
        let guard = guarded.then(|| body.clone());
        Arm { pats, guard, body }
    }
    fn tbl(hit_policy: HitPolicyV3, columns: Vec<CoreType>, arms: Vec<Arm>) -> MatchTable {
        let mut ids = IdxVec::new();
        for item in arms {
            ids.push(item).unwrap();
        }
        MatchTable {
            hit_policy,
            columns,
            arms: ids,
        }
    }
    fn holds(pat: &Pat, value: &Value) -> bool {
        let u = |t: &DecimalLiteral| to_units_exact(t.as_str(), 9).expect("fits");
        match (pat, value) {
            (Pat::Wild, _) | (Pat::None, Value::Absent) => true,
            (Pat::Bool { value: w }, Value::Bool(g)) => w == g,
            (Pat::IntRange(r), Value::Int(g)) => (r.lo..=r.hi).contains(g),
            (Pat::DecInterval { lo, hi, .. }, Value::Decimal(g)) => (u(lo)..=u(hi)).contains(&u(g)),
            (Pat::EnumIn { values }, Value::Enum(g)) | (Pat::TextIn { values }, Value::Text(g)) => {
                values.contains(g)
            }
            (Pat::Some { inner }, Value::Present(g)) => holds(inner, g),
            _ => false,
        }
    }
    fn arm_holds(row: &Arm, values: &[Value]) -> bool {
        row.pats.iter().zip(values).all(|(p, v)| holds(p, v))
    }
    fn one(values: &std::collections::BTreeSet<String>) -> String {
        assert_eq!(values.len(), 1);
        values.first().unwrap().clone()
    }
    fn replay(pat: &Pat) -> Value {
        match pat {
            Pat::Bool { value } => Value::Bool(*value),
            Pat::IntRange(r) => {
                assert_eq!(r.lo, r.hi);
                Value::Int(r.lo)
            }
            Pat::DecInterval { lo, hi, .. } => {
                assert_eq!(lo, hi);
                Value::Decimal(lo.clone())
            }
            Pat::EnumIn { values } => Value::Enum(one(values)),
            Pat::TextIn { values } => Value::Text(one(values)),
            Pat::None => Value::Absent,
            Pat::Some { inner } => Value::Present(Box::new(replay(inner))),
            Pat::Wild => panic!("missing rows are concrete"),
        }
    }
    fn raw_arm(raw: &RawArm) -> Arm {
        let (ranged, lo, hi, set, opt, iv, guarded) = raw;
        let some = |inner| Pat::Some {
            inner: Box::new(inner),
        };
        let int = if *ranged {
            Pat::IntRange(irng(*lo, *hi))
        } else {
            Pat::Wild
        };
        let enumerated = if *set == 8 {
            Pat::Wild
        } else {
            let bits = ENUM.iter().zip([1_u8, 2, 4]).filter(|(_, b)| set & b != 0);
            Pat::EnumIn {
                values: bits.map(|(n, _)| (*n).to_owned()).collect(),
            }
        };
        let optional = match opt {
            0 => Pat::Wild,
            1 => Pat::None,
            2 => some(Pat::Bool { value: true }),
            3 => some(Pat::Bool { value: false }),
            _ => some(Pat::Wild),
        };
        let decimal = iv.map_or(Pat::Wild, |(a, b)| Pat::DecInterval {
            scale: 2,
            lo: format_units(a, 2),
            hi: format_units(b, 2),
        });
        arm(vec![int, enumerated, optional, decimal], *guarded)
    }
    fn check_table(raw: &[RawArm], policy: HitPolicyV3) {
        let enums = ENUM.iter().map(|n| (*n).to_owned()).collect();
        let opt = CoreType::Option {
            inner: Box::new(CoreType::Bool),
        };
        let cols = vec![
            CoreType::Int(irng(0, 7)),
            CoreType::Enum { values: enums },
            opt,
            dec_col(1, "0", "1.5"),
        ];
        let t = tbl(policy, cols, raw.iter().map(raw_arm).collect());
        let some = |f| Value::Present(Box::new(Value::Bool(f)));
        let doms = vec![
            (0..8).map(Value::Int).collect::<Vec<_>>(),
            ENUM.iter().map(|n| Value::Enum((*n).to_owned())).collect(),
            vec![Value::Absent, some(false), some(true)],
            (0..=15)
                .map(|u| Value::Decimal(format_units(u, 1)))
                .collect(),
        ];
        let mut pts = vec![Vec::new()];
        for dom in &doms {
            pts = pts
                .iter()
                .flat_map(|p| (0..dom.len()).map(move |at| [p.as_slice(), &[at]].concat()))
                .collect();
        }
        let vals: Vec<Vec<Value>> = pts
            .iter()
            .map(|p| p.iter().zip(&doms).map(|(at, d)| d[*at].clone()).collect())
            .collect();
        let guarded: Vec<bool> = t.arms.iter().map(|a| a.guard.is_some()).collect();
        let matched: Vec<Vec<bool>> = vals
            .iter()
            .map(|v| t.arms.iter().map(|a| arm_holds(a, v)).collect())
            .collect();
        let cov = |r: &Vec<bool>, n| r.iter().zip(&guarded).take(n).any(|(h, g)| *h && !*g);
        let report = analyze_match(&t, DEFAULT_BUDGET).unwrap();
        let count = guarded.len();
        match &report.exhaustiveness {
            Exhaustiveness::Exhaustive => assert!(matched.iter().all(|r| cov(r, count))),
            Exhaustiveness::Missing { rows } => {
                for row in rows {
                    let rep: Vec<Value> = row.iter().map(replay).collect();
                    assert!(vals.contains(&rep), "{row:?}");
                    let hit = t
                        .arms
                        .iter()
                        .zip(&guarded)
                        .any(|(a, g)| !*g && arm_holds(a, &rep));
                    assert!(!hit);
                }
            }
            Exhaustiveness::TooLarge { bound } => panic!("small tables fit {bound} steps"),
        }
        let reach = |a| {
            matched
                .iter()
                .any(|r| r[a] && (policy == HitPolicyV3::Collect || !cov(r, a)))
        };
        let unreach: Vec<ArmId> = (0..count).filter(|a| !reach(*a)).map(id).collect();
        assert_eq!(report.unreachable, unreach);
        let mut overlaps = Vec::new();
        if policy == HitPolicyV3::Unique {
            for a in 0..count {
                for b in a + 1..count {
                    if matched.iter().any(|r| r[a] && r[b]) {
                        overlaps.push([id(a), id(b)]);
                    }
                }
            }
        }
        assert_eq!(report.overlaps, overlaps);
        let dag = compile_match(&t, DEFAULT_MAX_NODES).unwrap();
        let collect = policy == HitPolicyV3::Collect;
        let mut outcomes = Vec::with_capacity(vals.len());
        for (case, val) in vals.iter().enumerate() {
            let oracle = |a: usize| !(a + case).is_multiple_of(3);
            let got = eval_match_all(&dag, val, |a| oracle(usize::try_from(a.raw()).unwrap()));
            let hits = (0..count).filter(|at| matched[case][*at] && (!guarded[*at] || oracle(*at)));
            let linear: Vec<ArmId> = hits.take(if collect { count } else { 1 }).map(id).collect();
            assert_eq!(got.unwrap(), linear);
            if !collect {
                let first = (0..count)
                    .find(|&at| matched[case][at] && (!guarded[at] || at % 2 == 0))
                    .map(id);
                outcomes.push(first);
            }
        }
        for (pt, outcome) in pts.iter().zip(&outcomes) {
            let seen = dag.inspected_columns(*outcome);
            for (col, dom) in doms.iter().enumerate() {
                if seen.contains(&col) {
                    continue;
                }
                for alt in 0..dom.len() {
                    let mut moved = pt.clone();
                    moved[col] = alt;
                    let idx = moved
                        .iter()
                        .zip(&doms)
                        .fold(0, |acc, (at, d)| acc * d.len() + at);
                    assert_eq!(outcomes[idx], *outcome, "column {col}");
                }
            }
        }
    }
    #[test]
    fn dag_and_report_agree_with_first_match() {
        use HitPolicyV3::{Collect, First, Unique};
        let (b, n) = (gs::booleans, |hi: i64| {
            gs::integers().min_value(0).max_value(hi)
        });
        let u = |hi: u8| gs::integers().min_value(0).max_value(hi);
        let span = || gs::integers::<i128>().min_value(0).max_value(169);
        let iv = || gs::optional(tuples!(span(), span()));
        let arm = tuples!(b(), n(7), n(7), u(8), u(4), iv(), b());
        let settings = Settings::new().test_cases(64).derandomize(true);
        Hegel::new(|tc| {
            let raw: Vec<RawArm> = tc.draw(gs::vecs(&arm).max_size(6));
            check_table(
                &raw,
                tc.draw(gs::sampled_from(vec![First, Unique, Collect])),
            );
        })
        .settings(settings)
        .run();
    }
    fn interval(lo: &str, hi: &str) -> Pat {
        Pat::DecInterval {
            scale: 2,
            lo: dec(lo),
            hi: dec(hi),
        }
    }
    fn ex(t: &MatchTable) -> Exhaustiveness {
        analyze_match(t, DEFAULT_BUDGET).unwrap().exhaustiveness
    }
    #[test]
    fn decimal_gaps_text_budgets_and_guards() {
        use {Exhaustiveness as X, HitPolicyV3 as P, MatchError as M};
        let at_sc = |sc| {
            let a0 = arm(vec![interval("0", "1.00")], false);
            let a1 = arm(vec![interval("1.01", "2")], false);
            tbl(P::First, vec![dec_col(sc, "0", "2")], vec![a0, a1])
        };
        let w = Pat::DecInterval {
            scale: 3,
            lo: dec("1.005"),
            hi: dec("1.005"),
        };
        assert_eq!(ex(&at_sc(2)), X::Exhaustive);
        assert_eq!(
            ex(&at_sc(3)),
            X::Missing {
                rows: vec![vec![w]]
            }
        );
        let dag = compile_match(&at_sc(3), DEFAULT_MAX_NODES).unwrap();
        let bad0 = Err(M::BadValue { column: 0 });
        for (s, want) in [
            ("1.005", Ok(None)),
            ("1.010", Ok(Some(id(1)))),
            ("1.0005", bad0.clone()),
        ] {
            assert_eq!(eval_match(&dag, &[Value::Decimal(dec(s))], |_| true), want);
        }
        let lits = |ns: &[&str]| Pat::TextIn {
            values: ns.iter().map(|n| (*n).into()).collect(),
        };
        let txt = |mb, ps: Vec<Pat>| {
            let arms = ps.into_iter().map(|p| arm(vec![p], false)).collect();
            tbl(P::First, vec![CoreType::Text { max_bytes: mb }], arms)
        };
        let open = txt(8, vec![lits(&["", "a", "b"])]);
        assert_eq!(
            ex(&open),
            X::Missing {
                rows: vec![vec![lits(&["c"])]]
            }
        );
        assert_eq!(ex(&txt(8, vec![lits(&["a"]), Pat::Wild])), X::Exhaustive);
        assert_eq!(ex(&txt(0, vec![lits(&[""])])), X::Exhaustive);
        let dag = compile_match(&open, DEFAULT_MAX_NODES).unwrap();
        for (s, want) in [
            ("c", Ok(None)),
            ("zzz", Ok(None)),
            ("a", Ok(Some(id(0)))),
            ("too many bytes", bad0),
        ] {
            assert_eq!(eval_match(&dag, &[Value::Text(s.into())], |_| true), want);
        }
        let arms = (0..48_i64)
            .map(|at| {
                let mut ps = vec![Pat::Wild; 6];
                ps[usize::try_from(at % 6).unwrap()] = Pat::IntRange(irng(at, at + 15));
                arm(ps, at % 2 == 0)
            })
            .collect();
        let adv = tbl(P::Unique, vec![CoreType::Int(irng(0, 63)); 6], arms);
        for b in [1_usize, 32] {
            let want = Err(M::TooLarge {
                bound: u64::try_from(b).unwrap(),
            });
            assert_eq!(compile_match(&adv, b), want);
        }
        for (b, big) in [(10, true), (DEFAULT_BUDGET, false)] {
            let got = analyze_match(&adv, b).unwrap().exhaustiveness;
            assert_eq!(matches!(got, X::TooLarge { .. }), big);
        }
        let guarded = tbl(
            P::First,
            int_col(),
            vec![arm(vec![Pat::Wild], true), arm(vec![Pat::Wild], false)],
        );
        assert_eq!(ex(&guarded), X::Exhaustive);
        let dag = compile_match(&guarded, DEFAULT_MAX_NODES).unwrap();
        let mut cur = MatchCursor::new(&dag, &[Value::Int(3)]).unwrap();
        let (pr, sel) = (Err(M::GuardProtocol), Ok(EvalStep::Selected(id(1))));
        let g0 = Ok(EvalStep::Guard(id(0)));
        for (a, e) in [
            (Some(true), pr.clone()),
            (None, g0),
            (None, pr),
            (Some(false), sel.clone()),
            (None, sel),
        ] {
            assert_eq!(step_match(&mut cur, a), e);
        }
        let only_g = tbl(P::First, int_col(), vec![arm(vec![Pat::Wild], true)]);
        assert_eq!(
            ex(&only_g),
            X::Missing {
                rows: vec![vec![Pat::IntRange(irng(3, 3))]]
            }
        );
        assert_eq!(
            MatchCursor::new(&dag, &[Value::Int(8)]).err(),
            Some(M::BadValue { column: 0 })
        );
        assert_eq!(
            MatchCursor::new(&dag, &[]).err(),
            Some(M::ValueCount {
                expected: 1,
                found: 0
            })
        );
        let (a0, c0, z) = (id(0), 0, "z".to_owned());
        let enums = vec![CoreType::Enum {
            values: ["a".into()].into(),
        }];
        let chk = |cs, ps, e| {
            assert_eq!(
                analyze_match(&tbl(P::First, cs, vec![arm(ps, false)]), DEFAULT_BUDGET),
                Err(e)
            );
        };
        chk(int_col(), vec![Pat::Wild; 2], M::Arity { arm: a0 });
        chk(
            int_col(),
            vec![Pat::Bool { value: true }],
            M::PatternType {
                arm: a0,
                column: c0,
            },
        );
        chk(
            enums,
            vec![Pat::EnumIn {
                values: [z.clone()].into(),
            }],
            M::UnknownVariant {
                arm: a0,
                column: c0,
                variant: z,
            },
        );
        chk(
            vec![CoreType::Date],
            vec![Pat::Wild],
            M::UnsupportedColumn { column: c0 },
        );
    }

    fn lit_ty(value: &Literal) -> CoreType {
        match value {
            Literal::Int(n) => CoreType::Int(irng(*n, *n)),
            Literal::Text(t) => CoreType::Text {
                max_bytes: u32::try_from(t.len()).unwrap(),
            },
            Literal::Decimal(r) => {
                let sc = r.as_str().split_once('.').map_or(0, |(_, f)| f.len());
                dec_col(u8::try_from(sc).unwrap(), r.as_str(), r.as_str())
            }
            Literal::Bool(_) | Literal::Enum(_) | Literal::Date(_) | Literal::None => {
                CoreType::Bool
            }
        }
    }
    fn mk_prog(param: Option<&CoreType>, ops: &[Op]) -> CoreProgram {
        let (mut params, mut lets) = (IdxVec::new(), Vec::new());
        if let Some(ty) = param {
            params
                .push(Param {
                    name: "$".into(),
                    ty: ty.clone(),
                })
                .unwrap();
            let op = Op::Param {
                param: ParamId::from_raw(0),
            };
            lets.push(Let {
                id: vid(0),
                ty: ty.clone(),
                op,
            });
        }
        for op in ops {
            let ty = if let Op::Const { value } = op {
                lit_ty(value)
            } else if matches!(op, Op::Unwrap { .. }) {
                if let Some(CoreType::Option { inner }) = param {
                    (**inner).clone()
                } else {
                    CoreType::Bool
                }
            } else {
                CoreType::Bool
            };
            lets.push(Let {
                id: vid(u32::try_from(lets.len()).unwrap()),
                ty,
                op: op.clone(),
            });
        }
        let body = Block {
            result: vid(u32::try_from(lets.len() - 1).unwrap()),
            lets,
        };
        CoreProgram {
            params,
            tables: IdxVec::new(),
            body,
        }
    }
    fn cc(value: Literal) -> CoreProgram {
        mk_prog(None, &[Op::Const { value }])
    }
    fn cmp(ty: &CoreType, fun: BinOp, value: Literal) -> CoreProgram {
        mk_prog(
            Some(ty),
            &[
                Op::Const { value },
                Op::Bin {
                    fun,
                    lhs: vid(0),
                    rhs: vid(1),
                },
            ],
        )
    }
    fn jtbl(
        hp: JdmHitPolicy,
        fs: &[&str],
        rs: &[&[Option<CoreProgram>]],
    ) -> JdmDecisionTableContent {
        let inp = |f: &&str| JdmTableInput {
            id: (*f).into(),
            name: None,
            field: Some((*f).into()),
            column_type: None,
        };
        let row = |(at, cs): (usize, &&[Option<CoreProgram>])| {
            let cells = fs
                .iter()
                .zip(*cs)
                .filter_map(|(f, c)| c.clone().map(|p| ((*f).into(), p)));
            JdmTableRow {
                id: format!("r{at}"),
                description: None,
                cells: cells.collect(),
            }
        };
        JdmDecisionTableContent {
            hit_policy: hp,
            inputs: fs.iter().map(inp).collect(),
            outputs: Vec::new(),
            rules: rs.iter().enumerate().map(row).collect(),
            input_field: None,
            output_path: None,
            execution_mode: None,
            pass_through: None,
        }
    }
    fn arm_pats(t: &MatchTable) -> Vec<Vec<Pat>> {
        t.arms.iter().map(|a| a.pats.clone()).collect()
    }
    #[test]
    fn jdm_tables_lower_and_refuse_invalid_cells() {
        use {
            BinOp as B, CellReason as R, CoreType as T, JdmHitPolicy as H, Literal as L,
            LowerError as E,
        };
        let tier = T::Enum {
            values: ["gold".into(), "silver".into()].into(),
        };
        let cols = vec![dec_col(2, "0", "1000"), tier];
        let (fs, dv) = (["amount", "tier"], |s: &str| L::Decimal(dec(s)));
        let bin = |fun, lhs, rhs| Op::Bin {
            fun,
            lhs: vid(lhs),
            rhs: vid(rhs),
        };
        let lit = |value: Literal| Op::Const { value };
        let (gold, silver) = (L::Text("gold".into()), L::Text("silver".into()));
        let pair = |ty: &T, (o1, v1), (o2, v2), join| {
            mk_prog(
                Some(ty),
                &[
                    lit(v1),
                    bin(o1, 0, 1),
                    lit(v2),
                    bin(o2, 0, 3),
                    bin(join, 2, 4),
                ],
            )
        };
        let r0 = [
            Some(cmp(&cols[0], B::Lt, dv("100"))),
            Some(cmp(&cols[1], B::Eq, gold.clone())),
        ];
        let r1 = [
            Some(pair(
                &cols[0],
                (B::Ge, dv("100")),
                (B::Lt, dv("500")),
                B::And,
            )),
            None,
        ];
        let r2 = [
            Some(cmp(&cols[0], B::Ge, dv("500"))),
            Some(pair(&cols[1], (B::Eq, gold), (B::Eq, silver), B::Or)),
        ];
        let content = jtbl(H::First, &fs, &[&r0, &r1, &r2]);
        let lowered = lower_decision_table(&content, &cols).unwrap();
        let ts = |ns: &[&str]| Pat::EnumIn {
            values: ns.iter().map(|n| (*n).into()).collect(),
        };
        let want = [
            vec![interval("0.00", "99.99"), ts(&["gold"])],
            vec![interval("100.00", "499.99"), Pat::Wild],
            vec![interval("500.00", "1000.00"), ts(&["gold", "silver"])],
        ];
        assert_eq!(lowered.rows, ["r0", "r1", "r2"]);
        assert_eq!(arm_pats(&lowered.table), want);
        let miss = vec![vec![interval("49.99", "49.99"), ts(&["silver"])]];
        assert_eq!(ex(&lowered.table), Exhaustiveness::Missing { rows: miss });
        let dag = compile_match(&lowered.table, DEFAULT_MAX_NODES).unwrap();
        for (a, t, e) in [
            ("120.50", "silver", Ok(Some(id(1)))),
            ("49.99", "silver", Ok(None)),
            ("600.00", "gold", Ok(Some(id(2)))),
        ] {
            let pts = [Value::Decimal(dec(a)), Value::Enum(t.into())];
            assert_eq!(eval_match(&dag, &pts, |_| true), e);
        }
        let types = fs.map(String::from).into_iter().zip(cols.clone()).collect();
        let node = JdmNode::DecisionTableNode {
            id: "t".into(),
            name: "t".into(),
            position: None,
            content,
        };
        let graph = JdmGraph {
            content_type: None,
            nodes: vec![node],
            edges: Vec::new(),
            imports: Vec::new(),
            settings: None,
        };
        assert_eq!(lower_graph(&graph, &types), [("t".into(), Ok(lowered))]);
        let opt = T::Option {
            inner: Box::new(T::Int(irng(0, 9))),
        };
        let un = |fun, arg| Op::Un { fun, arg: vid(arg) };
        let null_c = mk_prog(Some(&opt), &[un(UnOp::IsSome, 0), un(UnOp::Not, 1)]);
        let s_ops = [
            un(UnOp::IsSome, 0),
            Op::Unwrap { value: vid(0) },
            lit(L::Int(2)),
            bin(B::Gt, 2, 3),
            lit(L::Int(5)),
            bin(B::Le, 2, 5),
            bin(B::And, 4, 6),
            bin(B::And, 1, 7),
        ];
        let opt_r = [&[Some(null_c)][..], &[Some(mk_prog(Some(&opt), &s_ops))]];
        let opt_l = lower_decision_table(&jtbl(H::Unique, &["n"], &opt_r), &[opt]).unwrap();
        let some_p = Pat::Some {
            inner: Box::new(Pat::IntRange(irng(3, 5))),
        };
        assert_eq!(arm_pats(&opt_l.table), [vec![Pat::None], vec![some_p]]);
        let lt = |t: &JdmDecisionTableContent, c: &[T]| lower_decision_table(t, c);
        let bad_c = |r: &[Option<CoreProgram>]| lt(&jtbl(H::First, &fs, &[r]), &cols).unwrap_err();
        let is_r = |e, w| matches!(e, E::UnsupportedCell { reason, .. } if reason == w);
        assert!(is_r(bad_c(&[None, Some(cc(L::Bool(true)))]), R::NotLiteral));
        for raw in [
            "01",
            "01.25",
            "0.00000000000000000000000000001",
            "79228162514264337593543950336",
        ] {
            assert!(is_r(
                bad_c(&[Some(cmp(&cols[0], B::Eq, dv(raw))), None]),
                R::Unrepresentable
            ));
        }
        let ty = [T::Bool];
        let out = |i: &str, f: &str| JdmTableOutput {
            id: i.into(),
            field: f.into(),
            name: None,
            column_type: None,
        };
        let bt = cmp(&ty[0], B::Eq, L::Bool(true));
        let bf = cmp(&ty[0], B::Eq, L::Bool(false));
        for f in ["n + 1", "f(x)", "$", "#", "a..b", "true", "1a"] {
            let t = jtbl(H::First, &[f], &[&[Some(bt.clone())]]);
            assert_eq!(lt(&t, &ty), Err(E::ExpressionColumn { input: f.into() }));
        }
        let mut t = jtbl(H::First, &["r.flag"], &[&[Some(bt.clone())]]);
        t.outputs.push(out("out", "result"));
        let mut bad = t.clone();
        bad.rules[0].cells = [("r.falg".into(), bf.clone())].into();
        assert!(matches!(lt(&bad, &ty), Err(E::UnknownColumn { .. })));
        for cid in ["r.flag", "_id", "_description", " "] {
            t.outputs[0].id = cid.into();
            assert!(matches!(lt(&t, &ty), Err(E::InvalidOutput { .. })));
        }
        t.outputs[0] = out("out", "result");
        let mut lo = |p| {
            t.rules[0].cells.insert("out".into(), p);
            lt(&t, &ty)
        };
        for val in [
            L::Text("a.b,c".into()),
            dv("7922816251426433759354395033.5"),
            dv("-7922816251426433759354395033.5"),
            dv("0.0000000000000000000000000001"),
        ] {
            let arms = lo(cc(val.clone())).unwrap().table.arms;
            assert_eq!(arms.get(id(0)).unwrap().body.lets[0].op, lit(val));
        }
        for raw in include_str!("fixtures/invalid-outputs.txt").lines().skip(3) {
            assert!(matches!(lo(cc(dv(raw))), Err(E::UnsupportedCell { .. })));
        }
        assert!(matches!(lo(bt.clone()), Err(E::UnsupportedCell { .. })));
        let mut t = jtbl(H::First, &["r.flag"], &[&[Some(bt)], &[Some(bf)]]);
        t.outputs = vec![out("out", "result"), out("fee", "amount")];
        let amts = ["2.50", "0.75"];
        for (row, amt) in t.rules.iter_mut().zip(amts) {
            row.cells.insert("out".into(), cc(L::Bool(true)));
            row.cells.insert("fee".into(), cc(dv(amt)));
        }
        for (idx, arm) in lt(&t, &ty).unwrap().table.arms.iter().enumerate() {
            let sl = |off| vid(u32::try_from(idx * 3 + off).unwrap());
            let amt = amts[idx];
            let m = [
                ("result".into(), T::Bool),
                ("amount".into(), dec_col(2, amt, amt)),
            ]
            .into();
            let f = [("result".into(), sl(0)), ("amount".into(), sl(1))].into();
            assert_eq!(arm.body.lets[1].op, lit(dv(amt)));
            assert_eq!(arm.body.lets[2].ty, T::Record { members: m });
            assert_eq!(
                (arm.body.result, &arm.body.lets[2].op),
                (sl(2), &Op::Record { fields: f })
            );
        }
        let bad_f = ["result", " result ", "a.b", "fee[]", ""].map(|f| ("fee", f));
        for (cid, fld) in bad_f
            .into_iter()
            .chain([("out", "amount"), ("r.flag", "amount")])
        {
            t.outputs[1] = out(cid, fld);
            assert!(matches!(lt(&t, &ty), Err(E::InvalidOutput { .. })));
        }
    }
}
