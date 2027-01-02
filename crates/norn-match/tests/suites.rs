#![cfg(not(target_arch = "wasm32"))]

#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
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
    use norn_match::decimal::{Round, format_units, rescale_exact, to_units, to_units_exact};
    use norn_match::lower_jdm::{CellReason, LowerError, lower_decision_table, lower_graph};
    use norn_match::{
        DEFAULT_BUDGET, DEFAULT_MAX_NODES, EvalStep, MatchCursor, MatchError, MatchScrutinee,
        Value, analyze_match, check_exhaustiveness, compile_match, eval_match, eval_match_all,
        step_match,
    };
    use norn_testkit::hegel::{Hegel, generators as gs, tuples};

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
    fn assert_match_table(raw: &[RawArm], policy: HitPolicyV3) {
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
        let b = gs::booleans;
        let n = |hi: i64| gs::integers().min_value(0).max_value(hi);
        let u = |hi: u8| gs::integers().min_value(0).max_value(hi);
        let span = || gs::integers::<i128>().min_value(0).max_value(169);
        let iv = || gs::optional(tuples!(span(), span()));
        let arm = tuples!(b(), n(7), n(7), u(8), u(4), iv(), b());
        Hegel::new(|tc| {
            let raw: Vec<RawArm> = tc.draw(gs::vecs(&arm).max_size(6));
            assert_match_table(
                &raw,
                tc.draw(gs::sampled_from(vec![First, Unique, Collect])),
            );
        })
        .settings(norn_testkit::hegel_settings(64))
        .run();
    }
    fn interval(scale: u8, lo: &str, hi: &str) -> Pat {
        Pat::DecInterval {
            scale,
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
        let missing = |pat| X::Missing {
            rows: vec![vec![pat]],
        };
        let at_sc = |sc| {
            let a0 = arm(vec![interval(2, "0", "1.00")], false);
            let a1 = arm(vec![interval(2, "1.01", "2")], false);
            tbl(P::First, vec![dec_col(sc, "0", "2")], vec![a0, a1])
        };
        let w = interval(3, "1.005", "1.005");
        assert_eq!(ex(&at_sc(2)), X::Exhaustive);
        assert_eq!(ex(&at_sc(3)), missing(w));
        let dag = compile_match(&at_sc(3), DEFAULT_MAX_NODES).unwrap();
        let bad0 = Err(M::BadValue { column: 0 });
        norn_testkit::finite::check_property(
            [
                ("1.005", Ok(None)),
                ("1.010", Ok(Some(id(1)))),
                ("1.0005", bad0.clone()),
            ],
            |(s, want)| assert_eq!(eval_match(&dag, &[Value::Decimal(dec(s))], |_| true), want),
        );
        let lits = |ns: &[&str]| Pat::TextIn {
            values: ns.iter().map(|n| (*n).into()).collect(),
        };
        let txt = |mb, ps: Vec<Pat>| {
            let arms = ps.into_iter().map(|p| arm(vec![p], false)).collect();
            tbl(P::First, vec![CoreType::Text { max_bytes: mb }], arms)
        };
        let open = txt(8, vec![lits(&["", "a", "b"])]);
        assert_eq!(ex(&open), missing(lits(&["c"])));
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
        assert_eq!(ex(&only_g), missing(Pat::IntRange(irng(3, 3))));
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
            vec![interval(2, "0.00", "99.99"), ts(&["gold"])],
            vec![interval(2, "100.00", "499.99"), Pat::Wild],
            vec![interval(2, "500.00", "1000.00"), ts(&["gold", "silver"])],
        ];
        assert_eq!(lowered.rows, ["r0", "r1", "r2"]);
        assert_eq!(arm_pats(&lowered.table), want);
        let miss = vec![vec![interval(2, "49.99", "49.99"), ts(&["silver"])]];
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
        let unrepresentable = |raw| {
            assert!(is_r(
                bad_c(&[Some(cmp(&cols[0], B::Eq, dv(raw))), None]),
                R::Unrepresentable
            ));
        };
        norn_testkit::finite::check_property(
            [
                "01",
                "01.25",
                "0.00000000000000000000000000001",
                "79228162514264337593543950336",
            ],
            unrepresentable,
        );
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

    fn drive_cursor(
        cursor: &mut MatchCursor<'_>,
        mut guard: impl FnMut(ArmId) -> bool,
    ) -> Result<Option<ArmId>, MatchError> {
        let mut answer = None;
        loop {
            match step_match(cursor, answer)? {
                EvalStep::Guard(arm) => answer = Some(guard(arm)),
                EvalStep::Selected(arm) => return Ok(Some(arm)),
                EvalStep::NoMatch => return Ok(None),
            }
        }
    }

    #[test]
    fn scrutinee_large_domains_ranges_and_decimal_paths_match_oracle() {
        use HitPolicyV3::{Collect, First, Unique};
        let wide_enums: Vec<String> = (0..10_usize).map(|i| format!("variant_{i:02}")).collect();
        let wide_texts: Vec<String> = (0..10_usize)
            .map(|i| format!("code_{i:02}_suffix"))
            .collect();
        let enum_col = CoreType::Enum {
            values: wide_enums.iter().cloned().collect(),
        };
        let text_col = CoreType::Text { max_bytes: 16 };
        let int_col_wide = CoreType::Int(irng(-50, 50));
        let dec64_col = dec_col(2, "-1000.00", "1000.00");
        let dec128_col = dec_col(2, "-100000000000000000000.00", "100000000000000000000.00");
        let opt_col = CoreType::Option {
            inner: Box::new(CoreType::Bool),
        };
        let cols = vec![
            enum_col,
            text_col,
            int_col_wide,
            dec64_col,
            dec128_col,
            opt_col,
        ];
        let big_base: i128 = 100_000_000_000_000_000_000;
        let bit10 = || gs::integers::<u16>().min_value(0).max_value(1024);
        let ir = || gs::integers::<i64>().min_value(-50).max_value(50);
        let d64 = || gs::integers::<i64>().min_value(-100_000).max_value(100_000);
        let d128 = || gs::integers::<i64>().min_value(-50).max_value(50);
        let opt_g = || gs::integers::<u8>().min_value(0).max_value(4);
        let arm_g = tuples!(
            bit10(),
            bit10(),
            gs::optional(tuples!(ir(), ir())),
            gs::optional(tuples!(d64(), d64())),
            gs::optional(tuples!(d128(), d128())),
            opt_g(),
            gs::booleans()
        );
        let sample_g = tuples!(
            gs::integers::<usize>().min_value(0).max_value(9),
            gs::integers::<usize>().min_value(0).max_value(11),
            ir(),
            d64(),
            gs::sampled_from(vec![2_u8, 3, 4]),
            d128(),
            gs::integers::<u8>().min_value(0).max_value(2)
        );
        Hegel::new(|tc| {
            let raw_arms = tc.draw(gs::vecs(&arm_g).max_size(8));
            let policy = tc.draw(gs::sampled_from(vec![First, Unique, Collect]));
            let samples = tc.draw(gs::vecs(&sample_g).min_size(4).max_size(16));
            let arms: Vec<Arm> = raw_arms
                .iter()
                .map(|&(eb, tb, irng_opt, d64_opt, d128_opt, o, g)| {
                    let e_pat = if eb == 1024 {
                        Pat::Wild
                    } else {
                        Pat::EnumIn {
                            values: wide_enums
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| (eb >> i) & 1 != 0)
                                .map(|(_, v)| v.clone())
                                .collect(),
                        }
                    };
                    let t_pat = if tb == 1024 {
                        Pat::Wild
                    } else {
                        Pat::TextIn {
                            values: wide_texts
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| (tb >> i) & 1 != 0)
                                .map(|(_, v)| v.clone())
                                .collect(),
                        }
                    };
                    let i_pat = irng_opt.map_or(Pat::Wild, |(a, b)| Pat::IntRange(irng(a, b)));
                    let d64_pat = d64_opt.map_or(Pat::Wild, |(a, b)| Pat::DecInterval {
                        scale: 2,
                        lo: format_units(i128::from(a), 2),
                        hi: format_units(i128::from(b), 2),
                    });
                    let d128_pat = d128_opt.map_or(Pat::Wild, |(a, b)| Pat::DecInterval {
                        scale: 2,
                        lo: format_units(i128::from(a) * big_base, 2),
                        hi: format_units(i128::from(b) * big_base, 2),
                    });
                    let o_pat = match o {
                        0 => Pat::Wild,
                        1 => Pat::None,
                        2 => Pat::Some {
                            inner: Box::new(Pat::Bool { value: false }),
                        },
                        3 => Pat::Some {
                            inner: Box::new(Pat::Bool { value: true }),
                        },
                        _ => Pat::Some {
                            inner: Box::new(Pat::Wild),
                        },
                    };
                    arm(vec![e_pat, t_pat, i_pat, d64_pat, d128_pat, o_pat], g)
                })
                .collect();
            let t = tbl(policy, cols.clone(), arms);
            let report = analyze_match(&t, DEFAULT_BUDGET).unwrap();
            if let Exhaustiveness::Missing { rows } = &report.exhaustiveness {
                for row in rows {
                    let rep: Vec<Value> = row.iter().map(replay).collect();
                    let covered = t
                        .arms
                        .iter()
                        .any(|a| a.guard.is_none() && arm_holds(a, &rep));
                    assert!(!covered);
                }
            }
            let dag = compile_match(&t, DEFAULT_MAX_NODES).unwrap();
            for (case, &(ei, ti, iv, d64v, dsc, d128v, ov)) in samples.iter().enumerate() {
                let text = if ti < wide_texts.len() {
                    wide_texts[ti].clone()
                } else {
                    format!("fresh_{ti}")
                };
                let d128_units = i128::from(d128v) * big_base;
                let vals = vec![
                    Value::Enum(wide_enums[ei].clone()),
                    Value::Text(text.clone()),
                    Value::Int(iv),
                    Value::Decimal(format_units(i128::from(d64v), 2)),
                    Value::Decimal(format_units(d128_units, 2)),
                    match ov {
                        0 => Value::Absent,
                        1 => Value::Present(Box::new(Value::Bool(false))),
                        _ => Value::Present(Box::new(Value::Bool(true))),
                    },
                ];
                let oracle_guard =
                    |a: ArmId| !(usize::try_from(a.raw()).unwrap() + case).is_multiple_of(3);
                let linear_all: Vec<ArmId> = t
                    .arms
                    .iter()
                    .enumerate()
                    .filter(|(at, a)| {
                        arm_holds(a, &vals) && (a.guard.is_none() || oracle_guard(id(*at)))
                    })
                    .map(|(at, _)| id(at))
                    .collect();
                let expected_all: Vec<ArmId> = if policy == Collect {
                    linear_all
                } else {
                    linear_all.first().copied().into_iter().collect()
                };
                assert_eq!(
                    eval_match_all(&dag, &vals, oracle_guard).unwrap(),
                    expected_all
                );
                let mult = match dsc {
                    3 => 10_i128,
                    4 => 100_i128,
                    _ => 1_i128,
                };
                let opt_inner_false = MatchScrutinee::Bool(false);
                let opt_inner_true = MatchScrutinee::Bool(true);
                let scruts = [
                    MatchScrutinee::Enum(wide_enums[ei].as_str()),
                    MatchScrutinee::Text(text.as_str()),
                    MatchScrutinee::Int(iv),
                    MatchScrutinee::Dec(i128::from(d64v) * mult, dsc),
                    MatchScrutinee::Dec(d128_units * mult, dsc),
                    match ov {
                        0 => MatchScrutinee::Absent,
                        1 => MatchScrutinee::Present(&opt_inner_false),
                        _ => MatchScrutinee::Present(&opt_inner_true),
                    },
                ];
                if policy == Collect {
                    assert_eq!(
                        eval_match(&dag, &vals, oracle_guard),
                        Err(MatchError::CollectPolicy)
                    );
                    assert_eq!(
                        MatchCursor::from_scrutinees(&dag, &scruts).err(),
                        Some(MatchError::CollectPolicy)
                    );
                    let cands = dag
                        .collect_candidates_from_atoms(|c, col| match c {
                            0 => col.atom_of_enum(wide_enums[ei].as_str()),
                            1 => col.atom_of_text(text.as_str()),
                            2 => col.atom_of_int(iv),
                            3 => col.atom_of_dec(i128::from(d64v) * mult, dsc),
                            4 => col.atom_of_dec(d128_units * mult, dsc),
                            5 => match ov {
                                0 => col.atom_of_absent(),
                                1 => col.opt_inner()?.atom_of_bool(false)?.checked_add(1),
                                _ => col.opt_inner()?.atom_of_bool(true)?.checked_add(1),
                            },
                            _ => None,
                        })
                        .unwrap();
                    let collected: Vec<ArmId> = cands
                        .iter()
                        .filter(|&&(a, g)| !g || oracle_guard(a))
                        .map(|&(a, _)| a)
                        .collect();
                    assert_eq!(collected, expected_all);
                } else {
                    let expected_one = expected_all.first().copied();
                    assert_eq!(eval_match(&dag, &vals, oracle_guard).unwrap(), expected_one);
                    let mut c1 = MatchCursor::new(&dag, &vals).unwrap();
                    assert_eq!(drive_cursor(&mut c1, oracle_guard).unwrap(), expected_one);
                    let mut c2 = MatchCursor::from_scrutinees(&dag, &scruts).unwrap();
                    assert_eq!(drive_cursor(&mut c2, oracle_guard).unwrap(), expected_one);
                    let mut c3 = MatchCursor::from_atoms(&dag, |c, col| match c {
                        0 => col.atom_of_enum(wide_enums[ei].as_str()),
                        1 => col.atom_of_text(text.as_str()),
                        2 => col.atom_of_int(iv),
                        3 => col.atom_of_dec(i128::from(d64v) * mult, dsc),
                        4 => col.atom_of_dec(d128_units * mult, dsc),
                        5 => match ov {
                            0 => col.atom_of_absent(),
                            1 => col.opt_inner()?.atom_of_bool(false)?.checked_add(1),
                            _ => col.opt_inner()?.atom_of_bool(true)?.checked_add(1),
                        },
                        _ => None,
                    })
                    .unwrap();
                    assert_eq!(drive_cursor(&mut c3, oracle_guard).unwrap(), expected_one);
                }
            }
            let bad_multi = vec![
                Value::Enum(wide_enums[0].clone()),
                Value::Text("this text exceeds sixteen bytes!".into()),
                Value::Int(9999),
                Value::Decimal(dec("0.00")),
                Value::Decimal(dec("0.00")),
                Value::Absent,
            ];
            assert_eq!(
                eval_match_all(&dag, &bad_multi, |_| true),
                Err(MatchError::BadValue { column: 1 })
            );
        })
        .settings(norn_testkit::hegel_settings(48))
        .run();

        let dense_arms: Vec<Arm> = (0..270_i64)
            .map(|i| arm(vec![Pat::IntRange(irng(i * 2, i * 2 + 1))], false))
            .collect();
        let dense_tbl = tbl(First, vec![CoreType::Int(irng(0, 539))], dense_arms);
        let dense_dag = compile_match(&dense_tbl, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property(-2..=542_i64, |x| {
            let want = if (0..=539).contains(&x) {
                Ok(Some(id(usize::try_from(x / 2).unwrap())))
            } else {
                Err(MatchError::BadValue { column: 0 })
            };
            assert_eq!(eval_match(&dense_dag, &[Value::Int(x)], |_| true), want);
        });
        let mut oob_dense = MatchCursor::from_atoms(&dense_dag, |_, _| Some(9999)).unwrap();
        assert_eq!(
            step_match(&mut oob_dense, None),
            Err(MatchError::BadValue { column: 0 })
        );

        let mut sparse_arms: Vec<Arm> = Vec::new();
        for i in 0..270_i64 {
            sparse_arms.push(arm(
                vec![
                    Pat::IntRange(irng(i * 2, i * 2 + 1)),
                    Pat::Bool { value: i % 2 == 0 },
                ],
                false,
            ));
        }
        let sparse_tbl = tbl(
            First,
            vec![CoreType::Int(irng(0, 539)), CoreType::Bool],
            sparse_arms,
        );
        let sparse_dag = compile_match(&sparse_tbl, DEFAULT_MAX_NODES).unwrap();
        let mut oob_bool =
            MatchCursor::from_atoms(&sparse_dag, |c, _| Some(if c == 0 { 0 } else { 2 })).unwrap();
        assert_eq!(
            step_match(&mut oob_bool, None),
            Err(MatchError::BadValue { column: 1 })
        );

        let mut wide_sparse_arms: Vec<Arm> = (0..265_i64)
            .map(|i| {
                arm(
                    vec![
                        Pat::IntRange(irng(i * 2, i * 2 + 1)),
                        Pat::Bool { value: false },
                    ],
                    false,
                )
            })
            .collect();
        wide_sparse_arms.push(arm(
            vec![Pat::IntRange(irng(0, 100)), Pat::Bool { value: true }],
            false,
        ));
        wide_sparse_arms.push(arm(
            vec![Pat::IntRange(irng(200, 300)), Pat::Bool { value: true }],
            false,
        ));
        wide_sparse_arms.push(arm(
            vec![Pat::IntRange(irng(400, 529)), Pat::Bool { value: true }],
            false,
        ));
        let wide_sparse_tbl = tbl(
            First,
            vec![CoreType::Int(irng(0, 529)), CoreType::Bool],
            wide_sparse_arms,
        );
        let wide_sparse_dag = compile_match(&wide_sparse_tbl, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property(0..=529_i64, |x| {
            let want = if (0..=100).contains(&x) {
                Some(id(265))
            } else if (200..=300).contains(&x) {
                Some(id(266))
            } else if (400..=529).contains(&x) {
                Some(id(267))
            } else {
                None
            };
            assert_eq!(
                eval_match(
                    &wide_sparse_dag,
                    &[Value::Int(x), Value::Bool(true)],
                    |_| true
                )
                .unwrap(),
                want
            );
        });
        let mut oob_ranges =
            MatchCursor::from_atoms(&wide_sparse_dag, |c, _| Some(if c == 0 { 999 } else { 1 }))
                .unwrap();
        assert_eq!(
            step_match(&mut oob_ranges, None),
            Err(MatchError::BadValue { column: 0 })
        );

        norn_testkit::finite::check_property(
            [
                ("-1.5", 0_u8, Some(-2_i128), Some(-1_i128), None),
                ("1.5", 0, Some(1), Some(2), None),
                ("-2.0", 0, Some(-2), Some(-2), Some(-2)),
                ("-0.00", 2, Some(0), Some(0), Some(0)),
                (
                    "0000000000000000000012.340",
                    2,
                    Some(1234),
                    Some(1234),
                    Some(1234),
                ),
                (
                    "100000000000000000000.05",
                    2,
                    Some(10_000_000_000_000_000_000_005),
                    Some(10_000_000_000_000_000_000_005),
                    Some(10_000_000_000_000_000_000_005),
                ),
                (
                    "-100000000000000000000.055",
                    2,
                    Some(-10_000_000_000_000_000_000_006),
                    Some(-10_000_000_000_000_000_000_005),
                    None,
                ),
                ("", 2, None, None, None),
                ("-", 2, None, None, None),
                (".5", 2, None, None, None),
                ("5.", 2, None, None, None),
                ("1.2.3", 2, None, None, None),
                ("0", 40, None, None, None),
                (
                    "-170141183460469231731687303715884105728",
                    0,
                    None,
                    None,
                    None,
                ),
            ],
            |(raw, sc, floor_w, ceil_w, exact_w)| {
                assert_eq!(to_units(raw, sc, Round::Floor), floor_w, "{raw}");
                assert_eq!(to_units(raw, sc, Round::Ceil), ceil_w, "{raw}");
                assert_eq!(to_units_exact(raw, sc), exact_w, "{raw}");
            },
        );
        norn_testkit::finite::check_property(
            [
                (123_400_i128, 4_u8, 2_u8, Some(1234_i128)),
                (123_405, 4, 2, None),
                (-123_400, 4, 2, Some(-1234)),
                (
                    10_000_000_000_000_000_000_500,
                    4,
                    2,
                    Some(100_000_000_000_000_000_005),
                ),
                (10_000_000_000_000_000_000_501, 4, 2, None),
                (1234, 2, 4, Some(123_400)),
                (0, 10, 0, Some(0)),
            ],
            |(m, from_s, to_s, want)| {
                assert_eq!(rescale_exact(m, from_s, to_s), want);
            },
        );
    }

    fn test_hash_bytes(bytes: &[u8]) -> usize {
        let mut h: u64 = 0x9e37_79b9_7f4a_7c15 ^ u64::try_from(bytes.len()).unwrap_or(0);
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &arr in chunks {
            h = (h ^ u64::from_le_bytes(arr)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        if !rem.is_empty() {
            let len = rem.len();
            let tail = if len >= 4 {
                let lo = rem
                    .get(..4)
                    .and_then(|s| <[u8; 4]>::try_from(s).ok())
                    .map_or(0, u32::from_le_bytes);
                let hi = rem
                    .get(len.saturating_sub(4)..)
                    .and_then(|s| <[u8; 4]>::try_from(s).ok())
                    .map_or(0, u32::from_le_bytes);
                (u64::from(hi).wrapping_shl(32)) | u64::from(lo)
            } else {
                let b0 = rem.first().copied().unwrap_or(0);
                let b1 = rem.get(len.wrapping_shr(1)).copied().unwrap_or(0);
                let b2 = rem.last().copied().unwrap_or(0);
                u64::from(b0) | (u64::from(b1).wrapping_shl(8)) | (u64::from(b2).wrapping_shl(16))
            };
            h = (h ^ tail).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        h ^= h.wrapping_shr(32);
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h.wrapping_shr(32);
        usize::try_from(h & 0xffff_ffff).unwrap_or(0)
    }

    fn mine_ascii16_bucket(
        mask: usize,
        bucket: usize,
        count: usize,
        start_nonce: &mut u64,
    ) -> Vec<String> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let n = *start_nonce;
            *start_nonce = n.wrapping_add(1);
            let candidate = format!("k{n:015}");
            assert_eq!(candidate.len(), 16);
            if (test_hash_bytes(candidate.as_bytes()) & mask) == bucket {
                out.push(candidate);
            }
        }
        out
    }

    #[test]
    fn cursor_guard_false_then_bad_value_never_reenters_guard() {
        use HitPolicyV3::First;

        let branch2_tbl = tbl(
            First,
            vec![CoreType::Bool, CoreType::Bool],
            vec![
                arm(vec![Pat::Wild, Pat::Wild], true),
                arm(vec![Pat::Wild, Pat::Bool { value: false }], false),
                arm(vec![Pat::Wild, Pat::Bool { value: true }], false),
            ],
        );
        let branch2_dag = compile_match(&branch2_tbl, DEFAULT_MAX_NODES).unwrap();

        let table_tbl = tbl(
            First,
            vec![CoreType::Bool, CoreType::Int(irng(0, 3))],
            vec![
                arm(vec![Pat::Wild, Pat::Wild], true),
                arm(vec![Pat::Wild, Pat::IntRange(irng(0, 0))], false),
                arm(vec![Pat::Wild, Pat::IntRange(irng(1, 1))], false),
                arm(vec![Pat::Wild, Pat::IntRange(irng(2, 3))], false),
            ],
        );
        let table_dag = compile_match(&table_tbl, DEFAULT_MAX_NODES).unwrap();

        let mut ranges_arms = vec![
            arm(vec![Pat::Bool { value: false }, Pat::Wild], true),
            arm(
                vec![Pat::Bool { value: false }, Pat::IntRange(irng(0, 100))],
                false,
            ),
            arm(
                vec![Pat::Bool { value: false }, Pat::IntRange(irng(200, 300))],
                false,
            ),
            arm(
                vec![Pat::Bool { value: false }, Pat::IntRange(irng(400, 539))],
                false,
            ),
        ];
        for i in 0..270_i64 {
            ranges_arms.push(arm(
                vec![
                    Pat::Bool { value: true },
                    Pat::IntRange(irng(i * 2, i * 2 + 1)),
                ],
                false,
            ));
        }
        let ranges_tbl = tbl(
            First,
            vec![CoreType::Bool, CoreType::Int(irng(0, 539))],
            ranges_arms,
        );
        let ranges_dag = compile_match(&ranges_tbl, DEFAULT_MAX_NODES).unwrap();

        let chained_tbl = tbl(
            First,
            vec![CoreType::Bool, CoreType::Int(irng(0, 3))],
            vec![
                arm(vec![Pat::Wild, Pat::Wild], true),
                arm(vec![Pat::Wild, Pat::Wild], true),
                arm(vec![Pat::Wild, Pat::IntRange(irng(0, 0))], false),
                arm(vec![Pat::Wild, Pat::IntRange(irng(1, 1))], false),
                arm(vec![Pat::Wild, Pat::IntRange(irng(2, 3))], false),
            ],
        );
        let chained_dag = compile_match(&chained_tbl, DEFAULT_MAX_NODES).unwrap();

        norn_testkit::finite::check_property(0..4_usize, |case| {
            let (dag, bad_atom, second_guard) = match case {
                0 => (&branch2_dag, 2_u32, false),
                1 => (&table_dag, 99_u32, false),
                2 => (&ranges_dag, 999_u32, false),
                _ => (&chained_dag, 99_u32, true),
            };
            let mut cur =
                MatchCursor::from_atoms(dag, |col, _| Some(if col == 0 { 0 } else { bad_atom }))
                    .unwrap();
            assert_eq!(step_match(&mut cur, None), Ok(EvalStep::Guard(id(0))));
            if second_guard {
                assert_eq!(
                    step_match(&mut cur, Some(false)),
                    Ok(EvalStep::Guard(id(1)))
                );
            }
            assert_eq!(
                step_match(&mut cur, Some(false)),
                Err(MatchError::BadValue { column: 1 })
            );
            assert_eq!(
                step_match(&mut cur, None),
                Err(MatchError::BadValue { column: 1 })
            );
            assert_eq!(
                step_match(&mut cur, None),
                Err(MatchError::BadValue { column: 1 })
            );
            assert_eq!(
                step_match(&mut cur, Some(true)),
                Err(MatchError::GuardProtocol)
            );

            let mut ok_cur = MatchCursor::from_atoms(dag, |_, _| Some(0)).unwrap();
            assert_eq!(step_match(&mut ok_cur, None), Ok(EvalStep::Guard(id(0))));
            if second_guard {
                assert_eq!(
                    step_match(&mut ok_cur, Some(false)),
                    Ok(EvalStep::Guard(id(1)))
                );
                assert_eq!(
                    step_match(&mut ok_cur, Some(false)),
                    Ok(EvalStep::Selected(id(2)))
                );
            } else {
                assert_eq!(
                    step_match(&mut ok_cur, Some(false)),
                    Ok(EvalStep::Selected(id(1)))
                );
            }
        });
    }

    #[test]
    fn classes_adversarial_bitplanes_and_parity_non_quadratic() {
        use HitPolicyV3::First;
        use std::collections::BTreeSet;

        let bits = 11_u32;
        let n = 1_usize << bits;
        let names: Vec<String> = (0..n).map(|i| format!("v{i:04}")).collect();
        let all_variants: BTreeSet<String> = names.iter().cloned().collect();

        let make_set = |pred: &dyn Fn(usize) -> bool| -> BTreeSet<String> {
            (0..n)
                .filter(|&x| pred(x))
                .map(|x| names[x].clone())
                .collect()
        };

        let mut high_to_low_arms = Vec::new();
        for bit in (1..bits).rev() {
            let values = make_set(&|x| ((x >> bit) & 1) == 1);
            high_to_low_arms.push(arm(vec![Pat::EnumIn { values }], false));
        }
        for shift in 0..8_usize {
            let values = make_set(&|x| {
                let pair = x >> 1;
                pair > 0 && ((pair + shift) % 2 == 0) && pair != shift + 1
            });
            high_to_low_arms.push(arm(vec![Pat::EnumIn { values }], false));
        }
        let odd_values = make_set(&|x| (x & 1) == 1);
        high_to_low_arms.push(arm(vec![Pat::EnumIn { values: odd_values }], false));

        let mut low_to_high_arms = Vec::new();
        for bit in 0..bits {
            let values = make_set(&|x| ((x >> bit) & 1) == 1);
            low_to_high_arms.push(arm(vec![Pat::EnumIn { values }], false));
        }
        for shift in 0..8_usize {
            let values = make_set(&|x| {
                let pair = x >> 1;
                pair > 0 && ((pair + shift) % 2 == 1) && pair != shift + 2
            });
            low_to_high_arms.push(arm(vec![Pat::EnumIn { values }], false));
        }

        let high_tbl = tbl(
            First,
            vec![CoreType::Enum {
                values: all_variants.clone(),
            }],
            high_to_low_arms,
        );
        let low_tbl = tbl(
            First,
            vec![CoreType::Enum {
                values: all_variants,
            }],
            low_to_high_arms,
        );

        let want_missing = Exhaustiveness::Missing {
            rows: vec![vec![Pat::EnumIn {
                values: BTreeSet::from([names[0].clone()]),
            }]],
        };

        assert_eq!(
            check_exhaustiveness(&high_tbl, DEFAULT_BUDGET).unwrap(),
            want_missing
        );
        let high_report = analyze_match(&high_tbl, DEFAULT_BUDGET).unwrap();
        assert_eq!(high_report.exhaustiveness, want_missing);
        assert_eq!(high_report.unreachable.len(), 8);

        assert_eq!(
            check_exhaustiveness(&low_tbl, DEFAULT_BUDGET).unwrap(),
            want_missing
        );
        let low_report = analyze_match(&low_tbl, DEFAULT_BUDGET).unwrap();
        assert_eq!(low_report.exhaustiveness, want_missing);
        assert_eq!(low_report.unreachable.len(), 8);

        let high_dag = compile_match(&high_tbl, DEFAULT_MAX_NODES).unwrap();
        let low_dag = compile_match(&low_tbl, DEFAULT_MAX_NODES).unwrap();
        norn_testkit::finite::check_property(0..n, |x| {
            let v = [Value::Enum(names[x].clone())];
            let want_high = high_tbl
                .arms
                .iter()
                .enumerate()
                .find_map(|(i, row)| arm_holds(row, &v).then_some(id(i)));
            let want_low = low_tbl
                .arms
                .iter()
                .enumerate()
                .find_map(|(i, row)| arm_holds(row, &v).then_some(id(i)));
            assert_eq!(eval_match(&high_dag, &v, |_| true).unwrap(), want_high);
            assert_eq!(eval_match(&low_dag, &v, |_| true).unwrap(), want_low);
        });
    }

    #[test]
    fn string_table_adversarial_hash_collisions_fallback_to_binary_search() {
        use HitPolicyV3::First;
        use std::collections::BTreeSet;

        let mut nonce = 0_u64;
        let colliding_all = mine_ascii16_bucket(255, 0, 80, &mut nonce);
        let members = colliding_all[..64].to_vec();
        let colliding_misses = colliding_all[64..].to_vec();
        let plain_misses: Vec<String> = (0..16_usize)
            .map(|i| format!("miss_plain_{i:05}"))
            .collect();

        let sorted_members: Vec<String> = {
            let set: BTreeSet<String> = members.iter().cloned().collect();
            set.into_iter().collect()
        };
        assert_eq!(sorted_members.len(), 64);

        let enum_arms: Vec<Arm> = sorted_members
            .iter()
            .map(|s| {
                arm(
                    vec![Pat::EnumIn {
                        values: BTreeSet::from([s.clone()]),
                    }],
                    false,
                )
            })
            .collect();
        let enum_tbl = tbl(
            First,
            vec![CoreType::Enum {
                values: sorted_members.iter().cloned().collect(),
            }],
            enum_arms,
        );
        let enum_report = analyze_match(&enum_tbl, DEFAULT_BUDGET).unwrap();
        assert_eq!(enum_report.exhaustiveness, Exhaustiveness::Exhaustive);
        assert_eq!(enum_report.unreachable, Vec::<ArmId>::new());
        let enum_dag = compile_match(&enum_tbl, DEFAULT_MAX_NODES).unwrap();

        let mut text_arms: Vec<Arm> = sorted_members
            .iter()
            .map(|s| {
                arm(
                    vec![Pat::TextIn {
                        values: BTreeSet::from([s.clone()]),
                    }],
                    false,
                )
            })
            .collect();
        text_arms.push(arm(vec![Pat::Wild], false));
        let text_tbl = tbl(First, vec![CoreType::Text { max_bytes: 16 }], text_arms);
        let text_report = analyze_match(&text_tbl, DEFAULT_BUDGET).unwrap();
        assert_eq!(text_report.exhaustiveness, Exhaustiveness::Exhaustive);
        assert_eq!(text_report.unreachable, Vec::<ArmId>::new());
        let text_dag = compile_match(&text_tbl, DEFAULT_MAX_NODES).unwrap();

        let mut wide_variants: BTreeSet<String> = sorted_members[..40].iter().cloned().collect();
        let long_variant = "z".repeat(65_536);
        wide_variants.insert(long_variant);
        let wide_sorted: Vec<String> = wide_variants.iter().cloned().collect();
        let wide_arms: Vec<Arm> = wide_sorted
            .iter()
            .map(|s| {
                arm(
                    vec![Pat::EnumIn {
                        values: BTreeSet::from([s.clone()]),
                    }],
                    false,
                )
            })
            .collect();
        let wide_tbl = tbl(
            First,
            vec![CoreType::Enum {
                values: wide_variants,
            }],
            wide_arms,
        );
        let wide_dag = compile_match(&wide_tbl, DEFAULT_MAX_NODES).unwrap();

        let wrap_hi = mine_ascii16_bucket(127, 110, 18, &mut nonce);
        let wrap_lo = mine_ascii16_bucket(127, 0, 18, &mut nonce);
        let wrap_variants: BTreeSet<String> = wrap_hi.iter().chain(&wrap_lo).cloned().collect();
        let wrap_sorted: Vec<String> = wrap_variants.iter().cloned().collect();
        let wrap_arms: Vec<Arm> = wrap_sorted
            .iter()
            .map(|s| {
                arm(
                    vec![Pat::EnumIn {
                        values: BTreeSet::from([s.clone()]),
                    }],
                    false,
                )
            })
            .collect();
        let wrap_tbl = tbl(
            First,
            vec![CoreType::Enum {
                values: wrap_variants,
            }],
            wrap_arms,
        );
        let wrap_dag = compile_match(&wrap_tbl, DEFAULT_MAX_NODES).unwrap();

        norn_testkit::finite::check_property(0..sorted_members.len(), |idx| {
            let key = &sorted_members[idx];
            let expected = Some(id(idx));
            assert_eq!(
                eval_match(&enum_dag, &[Value::Enum(key.clone())], |_| true).unwrap(),
                expected
            );
            let mut c_scrut =
                MatchCursor::from_scrutinees(&enum_dag, &[MatchScrutinee::Enum(key.as_str())])
                    .unwrap();
            assert_eq!(drive_cursor(&mut c_scrut, |_| true).unwrap(), expected);
            let mut c_atom =
                MatchCursor::from_atoms(&enum_dag, |_, col| col.atom_of_enum(key.as_str()))
                    .unwrap();
            assert_eq!(drive_cursor(&mut c_atom, |_| true).unwrap(), expected);

            assert_eq!(
                eval_match(&text_dag, &[Value::Text(key.clone())], |_| true).unwrap(),
                expected
            );
            let mut t_scrut =
                MatchCursor::from_scrutinees(&text_dag, &[MatchScrutinee::Text(key.as_str())])
                    .unwrap();
            assert_eq!(drive_cursor(&mut t_scrut, |_| true).unwrap(), expected);
            let mut t_atom =
                MatchCursor::from_atoms(&text_dag, |_, col| col.atom_of_text(key.as_str()))
                    .unwrap();
            assert_eq!(drive_cursor(&mut t_atom, |_| true).unwrap(), expected);
        });

        norn_testkit::finite::check_property(0..colliding_misses.len(), |idx| {
            for miss in [&colliding_misses[idx], &plain_misses[idx]] {
                assert_eq!(
                    eval_match(&enum_dag, &[Value::Enum(miss.clone())], |_| true),
                    Err(MatchError::BadValue { column: 0 })
                );
                assert_eq!(
                    MatchCursor::from_scrutinees(&enum_dag, &[MatchScrutinee::Enum(miss.as_str())])
                        .err(),
                    Some(MatchError::BadValue { column: 0 })
                );
                assert_eq!(
                    MatchCursor::from_atoms(&enum_dag, |_, col| col.atom_of_enum(miss.as_str()))
                        .err(),
                    Some(MatchError::BadValue { column: 0 })
                );

                assert_eq!(
                    eval_match(&text_dag, &[Value::Text(miss.clone())], |_| true).unwrap(),
                    Some(id(64))
                );
                let mut t_scrut =
                    MatchCursor::from_scrutinees(&text_dag, &[MatchScrutinee::Text(miss.as_str())])
                        .unwrap();
                assert_eq!(drive_cursor(&mut t_scrut, |_| true).unwrap(), Some(id(64)));
            }
        });

        norn_testkit::finite::check_property(0..wide_sorted.len(), |idx| {
            let key = &wide_sorted[idx];
            assert_eq!(
                eval_match(&wide_dag, &[Value::Enum(key.clone())], |_| true).unwrap(),
                Some(id(idx))
            );
        });
        assert_eq!(
            eval_match(
                &wide_dag,
                &[Value::Enum(colliding_misses[0].clone())],
                |_| true
            ),
            Err(MatchError::BadValue { column: 0 })
        );

        norn_testkit::finite::check_property(0..wrap_sorted.len(), |idx| {
            let key = &wrap_sorted[idx];
            assert_eq!(
                eval_match(&wrap_dag, &[Value::Enum(key.clone())], |_| true).unwrap(),
                Some(id(idx))
            );
        });
        assert_eq!(
            eval_match(
                &wrap_dag,
                &[Value::Enum(colliding_misses[0].clone())],
                |_| true
            ),
            Err(MatchError::BadValue { column: 0 })
        );
    }
}
