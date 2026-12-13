//! Soundness of admission against evaluation on generated programs
//! (`sampled`): totality, trap sites, fuel, ranges, footprints, determinism
//! and canonical JSON round-trip.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{
    AdmittedCore, CoreEnv, EvalExit, ReadSet, Totality, ValidatedInputs, Value, admit_core, eval,
    eval_elided,
};
use norn_ir::v2::core::ElisionCertificate;
use norn_ir::v2::core::{CoreProgram, Footprint, ReadPath, ReadSource, TrapKind};
use norn_ir::v2::ty::CoreType;
use norn_testkit::proptest::prelude::*;

use crate::programs::{Gen, value_of};

fn admitted(seed: u64) -> (Gen, CoreProgram, AdmittedCore) {
    let mut generator = Gen::new(seed);
    let program = generator.program();
    let budget = generator.src.choose(&[40, 400, u64::MAX]);
    let env = CoreEnv {
        aliases: BTreeMap::from([("row".to_owned(), ReadSource::Snapshot)]),
        budget,
    };
    let core = admit_core(program.clone(), &env)
        .unwrap_or_else(|error| panic!("seed {seed}: {error}\n{program:#?}"));
    (generator, program, core)
}

fn inputs(generator: &mut Gen, program: &CoreProgram) -> (Vec<Value>, BTreeMap<ReadPath, Value>) {
    let params = program
        .params
        .iter()
        .map(|param| value_of(&mut generator.src, &param.ty))
        .collect();
    let mut reads = BTreeMap::new();
    for (path, ty) in generator.reads.clone() {
        match ty {
            CoreType::Option { inner } if generator.src.flip() => {
                reads.insert(path, value_of(&mut generator.src, &inner));
            }
            CoreType::Option { .. } => {}
            ty => {
                reads.insert(path, value_of(&mut generator.src, &ty));
            }
        }
    }
    for path in generator.exists.clone() {
        if generator.src.flip() {
            reads.entry(path).or_insert(Value::Bool(true));
        }
    }
    (params, reads)
}

fn within(inner: &ReadSet, outer: &ReadSet) -> bool {
    let flat = |set: &ReadSet| {
        let mut all = Footprint::default();
        for footprint in set.by_source.values() {
            all.reads.extend(footprint.reads.iter().cloned());
            all.exists.extend(footprint.exists.iter().cloned());
        }
        all
    };
    outer.covers(&flat(inner)) && inner.whole_aliases.is_subset(&outer.whole_aliases)
}

fn check(seed: u64) -> (BTreeSet<TrapKind>, bool) {
    let (mut generator, program, core) = admitted(seed);
    let json = serde_json::to_string(&program).unwrap();
    let back: CoreProgram = serde_json::from_str(&json).unwrap();
    assert_eq!(back, program, "seed {seed}: JSON round-trip");
    let (params, reads) = inputs(&mut generator, &program);
    let inputs = ValidatedInputs::new(&core, params, reads).unwrap();
    let report = eval(&core, &inputs).unwrap();
    assert_eq!(
        eval(&core, &inputs).unwrap(),
        report,
        "seed {seed}: determinism"
    );
    let bound = core.report();
    let elided = |cert: &ElisionCertificate| eval_elided(&core, &inputs, cert);
    let mut certificate = core.elision_certificate();
    assert_eq!(elided(&certificate), Ok(report.clone()));
    let mut sites = certificate.proven_elidable.clone();
    sites.extend(bound.traps.iter().map(|site| site.at));
    let forged = ElisionCertificate::seal(core.digest(), sites);
    assert_eq!(elided(&forged).is_err(), !bound.traps.is_empty());
    certificate.digest.clear();
    let foreign = ElisionCertificate::seal(&[0; 32], BTreeSet::new());
    assert!(elided(&certificate).is_err() && elided(&foreign).is_err());
    assert!(
        report.fuel_used <= bound.cost_bound,
        "seed {seed}: fuel {report:?} > {bound:?}"
    );
    let prefetch = &core.footprints().prefetch;
    assert!(
        prefetch.covers(&report.executed_reads),
        "seed {seed}: reads {report:?}"
    );
    assert!(
        within(&core.footprints().output, prefetch),
        "seed {seed}: output footprint"
    );
    let total = core.totality() == Totality::Total;
    match &report.exit {
        EvalExit::Value(value) => {
            assert!(
                core.range().contains(value),
                "seed {seed}: {value:?} ∉ {:?}",
                core.range()
            );
        }
        EvalExit::Trap(site) => {
            assert!(!total, "seed {seed}: total program trapped at {site:?}");
            assert!(
                bound.traps.contains(site),
                "seed {seed}: unreported trap {site:?}"
            );
        }
        EvalExit::OutOfFuel => {
            assert!(
                bound.cost_bound > core.budget(),
                "seed {seed}: fuel within bound"
            );
        }
    }
    (bound.traps.iter().map(|site| site.kind).collect(), total)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    #[test]
    fn admitted_programs_are_sound(seed in any::<u64>()) {
        check(seed);
    }
}

#[test]
fn generator_reaches_every_trap_kind_and_total_programs() {
    let mut kinds = BTreeSet::new();
    let mut totals = 0_usize;
    crate::check_property([0_u64, 1000, 2000], |start| {
        for offset in 0..1000 {
            let (seen, total) = check(start + offset);
            kinds.extend(seen);
            totals = totals.saturating_add(usize::from(total));
        }
    });
    let expected = BTreeSet::from([
        TrapKind::Overflow,
        TrapKind::DivByZero,
        TrapKind::UnwrapNone,
        TrapKind::OutOfRange,
        TrapKind::RoundingRequired,
        TrapKind::DateOverflow,
        TrapKind::ListTooLong,
    ]);
    assert!(expected.is_subset(&kinds), "{kinds:?}");
    assert!(totals > 100, "{totals} total programs");
}
