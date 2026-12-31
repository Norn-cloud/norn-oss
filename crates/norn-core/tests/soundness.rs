use super::programs::{Gen, env, value_of};
use norn_core::{
    AdmittedCore, EvalExit, EvalReport, EvalScratch, ReadSet, Totality, ValidatedInputs, Value,
    admit_core, eval, eval_batch, eval_batch_bound, eval_bound, eval_bound_with_scratch,
    eval_elided, eval_reference, eval_with_budget, eval_with_scratch,
};
use norn_ir::v2::core::{CoreProgram, ElisionCertificate, Footprint, ReadPath, TrapKind};
use norn_ir::v2::ty::CoreType;
use norn_testkit::hegel::generators as gs;
use norn_testkit::hegel::{Hegel, Settings};
use std::collections::{BTreeMap, BTreeSet};
fn admitted(seed: u64) -> (Gen, CoreProgram, AdmittedCore) {
    let mut generator = Gen::new(seed);
    let prog = generator.program();
    let budget = generator.src.choose(&[40, 400, u64::MAX]);
    let core = admit_core(prog.clone(), &env(budget))
        .unwrap_or_else(|err| panic!("seed {seed}: {err}\n{prog:#?}"));
    (generator, prog, core)
}
fn sample_inputs(
    generator: &mut Gen,
    prog: &CoreProgram,
) -> (Vec<Value>, BTreeMap<ReadPath, Value>) {
    let params = prog
        .params
        .iter()
        .map(|param| value_of(&mut generator.src, &param.ty))
        .collect();
    let mut reads = BTreeMap::new();
    for (path, ty) in generator.reads.clone() {
        let ty = match ty {
            CoreType::Option { inner } => generator.src.flip().then_some(*inner),
            ty => Some(ty),
        };
        reads.extend(ty.map(|ty| (path, value_of(&mut generator.src, &ty))));
    }
    for path in generator.exists.clone() {
        if generator.src.flip() {
            reads.entry(path).or_insert(Value::Bool(true));
        }
    }
    (params, reads)
}
fn within(inner: &ReadSet, outer: &ReadSet) -> bool {
    let mut all = Footprint::default();
    for fp in inner.by_source.values() {
        all.reads.extend(fp.reads.iter().cloned());
        all.exists.extend(fp.exists.iter().cloned());
    }
    outer.covers(&all) && inner.whole_aliases.is_subset(&outer.whole_aliases)
}
fn check_budget(seed: u64, core: &AdmittedCore, inputs: &ValidatedInputs, report: &EvalReport) {
    let cap = if report.exit == EvalExit::OutOfFuel {
        core.budget()
    } else {
        report.fuel_used
    };
    for (label, limit) in [("budget cap", u64::MAX), ("exact budget", cap)] {
        assert_eq!(
            eval_with_budget(core, inputs, limit).unwrap(),
            *report,
            "seed {seed}: {label}"
        );
    }
    let zero = eval_with_budget(core, inputs, 0).unwrap();
    assert_eq!(zero.exit, EvalExit::OutOfFuel, "seed {seed}: zero budget");
    assert_eq!(zero.executed_reads, Footprint::default());
    assert!(zero.fuel_used > 0 && zero.fuel_used <= report.fuel_used);
    let limit = cap.saturating_sub(1);
    let tight = eval_with_budget(core, inputs, limit).unwrap();
    assert_eq!(tight.exit, EvalExit::OutOfFuel, "seed {seed}: tight budget");
    assert!(tight.fuel_used > limit && tight.fuel_used <= report.fuel_used);
    let (got, base) = (&tight.executed_reads, &report.executed_reads);
    assert!(got.reads.is_subset(&base.reads) && got.exists.is_subset(&base.exists));
}
fn assert_sound(seed: u64) -> (BTreeSet<TrapKind>, bool) {
    let (mut generator, prog, core) = admitted(seed);
    let decoded: CoreProgram =
        serde_json::from_str(&serde_json::to_string(&prog).unwrap()).unwrap();
    assert_eq!(decoded, prog, "seed {seed}: JSON");
    let (params, reads) = sample_inputs(&mut generator, &prog);
    let inputs = ValidatedInputs::new(&core, params, reads).unwrap();
    let report = eval(&core, &inputs).unwrap();
    assert_eq!(eval(&core, &inputs).unwrap(), report, "seed {seed}: det");
    assert_eq!(
        eval_reference(&core, &inputs, u64::MAX).unwrap(),
        report,
        "seed {seed}: flat vm vs reference parity"
    );
    let mut scratch = EvalScratch::new();
    assert_eq!(
        eval_with_scratch(&core, &inputs, &mut scratch).unwrap(),
        report,
        "seed {seed}: scratch reuse"
    );
    check_budget(seed, &core, &inputs, &report);
    let bound = core.report();
    let elided = |cert: &ElisionCertificate| eval_elided(&core, &inputs, cert);
    let mut cert = core.elision_certificate();
    assert_eq!(elided(&cert), Ok(report.clone()));
    let bound_elision = core.bind_elision(&cert).unwrap();
    assert_eq!(
        eval_bound(&core, &inputs, &bound_elision),
        Ok(report.clone())
    );
    assert_eq!(
        eval_bound_with_scratch(&core, &inputs, &bound_elision, &mut scratch),
        Ok(report.clone())
    );
    let mut batch_rows = vec![inputs.clone()];
    let mut expected = vec![report.clone()];
    for _ in 1..4 {
        let (params, reads) = sample_inputs(&mut generator, &prog);
        let row = ValidatedInputs::new(&core, params, reads).unwrap();
        expected.push(eval_reference(&core, &row, u64::MAX).unwrap());
        batch_rows.push(row);
    }
    assert_eq!(
        eval_batch(&core, &batch_rows).unwrap(),
        expected,
        "seed {seed}: batch parity"
    );
    assert_eq!(
        eval_batch_bound(&core, &batch_rows, &bound_elision).unwrap(),
        expected,
        "seed {seed}: batch bound parity"
    );
    let mut sites = cert.proven_elidable.clone();
    sites.extend(bound.traps.iter().map(|site| site.at));
    let forged = ElisionCertificate::seal(core.digest(), sites);
    assert_eq!(elided(&forged).is_err(), !bound.traps.is_empty());
    cert.digest.clear();
    let foreign = ElisionCertificate::seal(&[0; 32], BTreeSet::new());
    assert!(elided(&cert).is_err() && elided(&foreign).is_err());
    assert!(report.fuel_used <= bound.cost_bound, "seed {seed}: fuel");
    let prefetch = &core.footprints().prefetch;
    assert!(
        prefetch.covers(&report.executed_reads),
        "seed {seed}: reads"
    );
    assert!(
        within(&core.footprints().output, prefetch),
        "seed {seed}: out"
    );
    let total = core.totality() == Totality::Total;
    match &report.exit {
        EvalExit::Value(val) => assert!(core.range().contains(val), "seed {seed}: range"),
        EvalExit::Trap(site) => assert!(!total && bound.traps.contains(site), "seed {seed}: trap"),
        EvalExit::OutOfFuel => assert!(bound.cost_bound > core.budget(), "seed {seed}: fuel"),
    }
    (bound.traps.iter().map(|site| site.kind).collect(), total)
}
#[test]
fn admitted_programs_are_sound() {
    Hegel::new(|tc| {
        assert_sound(tc.draw(gs::integers::<u64>()));
    })
    .settings(
        Settings::new()
            .test_cases(3000)
            .derandomize(true)
            .database(None),
    )
    .run();
}
#[test]
fn generator_reaches_every_trap_kind_and_total_programs() {
    use TrapKind::{
        DateOverflow, DivByZero, ListTooLong, OutOfRange, Overflow, RoundingRequired, UnwrapNone,
    };
    let (mut kinds, mut totals) = (BTreeSet::new(), 0_usize);
    super::check_property(0_u64..3000, |seed| {
        let (seen, total) = assert_sound(seed);
        kinds.extend(seen);
        totals = totals.saturating_add(usize::from(total));
    });
    let expected = BTreeSet::from([
        Overflow,
        DivByZero,
        UnwrapNone,
        OutOfRange,
        RoundingRequired,
        DateOverflow,
        ListTooLong,
    ]);
    assert!(expected.is_subset(&kinds), "{kinds:?}");
    assert!(totals > 100, "{totals} total programs");
}

#[test]
fn branch_observations_follow_the_selected_source_path() {
    use super::programs::{int, ite, row, v};
    use norn_ir::v2::core::{Block, Let, Op};
    use norn_ir::v2::idx::IdxVec;

    let read = |id, path| Block {
        lets: vec![Let {
            id: v(id),
            ty: int(-64, 64),
            op: Op::Read { path },
        }],
        result: v(id),
    };
    let source = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: v(7),
                    ty: CoreType::Bool,
                    op: Op::Exists {
                        path: row("present"),
                    },
                },
                Let {
                    id: v(3),
                    ty: int(-64, 64),
                    op: ite(v(7), read(19, row("upper")), read(11, row("lower"))),
                },
            ],
            result: v(3),
        },
    };
    let core = admit_core(source, &env(6)).unwrap();
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    let mut scratch = EvalScratch::new();
    super::check_property(0_i64..=64, |lane| {
        let mut values = BTreeMap::from([
            (row("upper"), Value::Int(lane)),
            (row("lower"), Value::Int(lane.saturating_neg())),
        ]);
        if lane.rem_euclid(2) == 0 {
            values.insert(row("present"), Value::Bool(false));
        }
        let selected = if values.contains_key(&row("present")) {
            row("upper")
        } else {
            row("lower")
        };
        let value = values[&selected].clone();
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let mut paths = Footprint::default();
        for limit in 0_u64..=6 {
            if limit == 2 {
                paths.exists.insert(row("present"));
            }
            if limit == 6 {
                paths.reads.insert(selected.clone());
            }
            let report = eval_with_budget(&core, &data, limit).unwrap();
            assert_eq!(report.executed_reads, paths);
            assert_eq!(
                report.fuel_used,
                match limit {
                    0 | 1 => 2,
                    2 | 3 => 4,
                    _ => 6,
                }
            );
            assert_eq!(
                report.exit,
                if limit < 6 {
                    EvalExit::OutOfFuel
                } else {
                    EvalExit::Value(value.clone())
                }
            );
            if limit == 6 {
                assert_eq!(
                    eval_with_scratch(&core, &data, &mut scratch).unwrap(),
                    report
                );
                expected.push(report);
            }
        }
        batch.push(data);
    });
    assert_eq!(eval_batch(&core, &batch).unwrap(), expected);
    assert_eq!(
        eval_batch_bound(&core, &batch, &core.bind_proven_elision()).unwrap(),
        expected
    );
}
