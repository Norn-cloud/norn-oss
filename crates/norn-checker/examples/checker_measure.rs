use std::collections::BTreeMap;
use std::hint::black_box;
use std::io::{self, Write as _};
use std::time::Instant;

use norn_checker::formal::octagon::{OctagonConstraint, OctagonDomain, VarId};
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{ConsumptionMode, ObjectTypeName, PropertyId};
use norn_mc::{
    ActionModel, FairnessMode, FieldDomain, FieldSpec, FieldValue, McConfig, McModel, McOutcome,
    McProgram, ObjectTypeModel, Update, Write, check,
};

const VARIABLES: usize = 8;
const CONSTRAINTS: usize = 24;
const OCTAGON_DOMAINS: u32 = 250;
const MODEL_CHECKS: u32 = 100;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn bounded_model() -> Result<McModel, Box<dyn std::error::Error>> {
    let object_type = ObjectTypeName("measure.Account".to_owned());
    let object = ClaimRef {
        object_type: object_type.clone(),
        object_id: "account-1".to_owned(),
    };
    let balance = PropertyId("balance".to_owned());
    let alias = "account";
    let read = ValueId::from_raw(0);
    let limit = ValueId::from_raw(1);
    let test = ValueId::from_raw(2);
    let guard_core = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: read,
                    ty: CoreType::Int(IntRange { lo: 0, hi: 2 }),
                    op: Op::Read {
                        path: ReadPath {
                            alias: alias.to_owned(),
                            hops: Vec::new(),
                            property: balance.clone(),
                        },
                    },
                },
                Let {
                    id: limit,
                    ty: CoreType::Int(IntRange { lo: 2, hi: 2 }),
                    op: Op::Const {
                        value: Literal::Int(2),
                    },
                },
                Let {
                    id: test,
                    ty: CoreType::Bool,
                    op: Op::Bin {
                        fun: BinOp::Lt,
                        lhs: read,
                        rhs: limit,
                    },
                },
            ],
            result: test,
        },
    };
    let guard = McProgram::admit(guard_core, &[alias])?;
    let object_model = ObjectTypeModel {
        consumption: ConsumptionMode::Unrestricted,
        lifecycle: None,
        fields: BTreeMap::from([(
            balance.clone(),
            FieldSpec {
                domain: FieldDomain::Int { lo: 0, hi: 2 },
                initial: FieldValue::Int(0),
            },
        )]),
    };
    let action = ActionModel {
        name: "increment_until_limit".to_owned(),
        bindings: BTreeMap::from([(alias.to_owned(), object.clone())]),
        guard: Some(guard),
        writes: vec![Write {
            target: ReadPath {
                alias: alias.to_owned(),
                hops: Vec::new(),
                property: balance.clone(),
            },
            update: Update::Add(1),
        }],
        ..ActionModel::default()
    };
    Ok(McModel {
        types: BTreeMap::from([(object_type, object_model)]),
        initial: BTreeMap::from([(object, BTreeMap::from([(balance, FieldValue::Int(0))]))]),
        actions: vec![action],
        laws: Vec::new(),
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let names: Vec<String> = (0..VARIABLES).map(|index| format!("x{index}")).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let setup_start = Instant::now();
    for _ in 0..OCTAGON_DOMAINS {
        let domain = OctagonDomain::with_vars(&name_refs)
            .map_err(|error| format!("octagon variable setup failed: {error:?}"))?;
        if domain.var_count() != VARIABLES {
            return Err(invalid("octagon variable setup returned an unexpected count").into());
        }
        black_box(domain);
    }
    let setup_ns = setup_start.elapsed().as_nanos();

    let octagon_start = Instant::now();
    let mut entailed = 0_u64;
    let mut satisfiable = 0_u64;
    for _ in 0..OCTAGON_DOMAINS {
        let mut domain = OctagonDomain::with_vars(&name_refs)
            .map_err(|error| format!("octagon variable setup failed: {error:?}"))?;
        let mut constraints = Vec::with_capacity(CONSTRAINTS);
        for index in 0..VARIABLES {
            let var = VarId(index);
            constraints.push(OctagonConstraint::UpperBound { var, bound: 100 });
            constraints.push(OctagonConstraint::LowerBound { var, bound: 0 });
        }
        constraints.extend([
            OctagonConstraint::DiffLe {
                lhs: VarId(0),
                rhs: VarId(1),
                bound: 20,
            },
            OctagonConstraint::SumLe {
                lhs: VarId(1),
                rhs: VarId(2),
                bound: 100,
            },
            OctagonConstraint::NegSumLe {
                lhs: VarId(2),
                rhs: VarId(3),
                bound: 0,
            },
            OctagonConstraint::EqualOffset {
                lhs: VarId(3),
                rhs: VarId(4),
                offset: 0,
            },
            OctagonConstraint::DiffLe {
                lhs: VarId(4),
                rhs: VarId(5),
                bound: 20,
            },
            OctagonConstraint::SumLe {
                lhs: VarId(5),
                rhs: VarId(6),
                bound: 100,
            },
            OctagonConstraint::NegSumLe {
                lhs: VarId(6),
                rhs: VarId(7),
                bound: 0,
            },
            OctagonConstraint::EqualOffset {
                lhs: VarId(7),
                rhs: VarId(0),
                offset: 0,
            },
        ]);
        if constraints.len() != CONSTRAINTS {
            return Err(invalid("octagon workload constraint count mismatch").into());
        }
        for constraint in constraints.iter().copied() {
            domain
                .add_constraint(constraint)
                .map_err(|error| format!("octagon constraint insertion failed: {error:?}"))?;
        }
        if !domain.is_satisfiable() {
            return Err(invalid("mixed relational octagon workload must be satisfiable").into());
        }
        satisfiable = satisfiable.saturating_add(1);
        for constraint in constraints {
            if !domain.entails(constraint) {
                return Err(
                    invalid("octagon closure failed to entail an inserted constraint").into(),
                );
            }
            entailed = entailed.saturating_add(1);
        }
        black_box(domain);
    }
    let octagon_ns = octagon_start.elapsed().as_nanos();

    let model = bounded_model()?;
    let config = McConfig {
        max_depth: 4,
        max_states: 16,
        enable_por: false,
        fairness: FairnessMode::None,
    };
    let model_start = Instant::now();
    let initial = check(&model, &config)?;
    let model_prepare_ns = model_start.elapsed().as_nanos();
    if !matches!(initial.outcome, McOutcome::VerifiedBounded { .. })
        || initial.stats.states_explored != 3
        || initial.stats.edges_explored != 2
    {
        return Err(
            invalid("bounded account model did not close at 3 states and 2 transitions").into(),
        );
    }
    let model_hot_start = Instant::now();
    for _ in 0..MODEL_CHECKS {
        let report = check(&model, &config)?;
        if !matches!(report.outcome, McOutcome::VerifiedBounded { .. })
            || report.stats.states_explored != 3
            || report.stats.edges_explored != 2
        {
            return Err(
                invalid("bounded account model check returned an unexpected result").into(),
            );
        }
        black_box(report);
    }
    let model_hot_ns = model_hot_start.elapsed().as_nanos();
    let expected_entailments = u64::from(OCTAGON_DOMAINS)
        .checked_mul(u64::try_from(CONSTRAINTS)?)
        .ok_or_else(|| invalid("entailment count overflow"))?;
    if entailed != expected_entailments {
        return Err(invalid("octagon entailment count mismatch").into());
    }
    let metrics = serde_json::json!({
        "benchmark": "norn-checker-octagon-and-bounded-model-v1",
        "octagon_variables_per_domain": VARIABLES,
        "octagon_constraints_per_domain": CONSTRAINTS,
        "octagon_domains": OCTAGON_DOMAINS,
        "octagon_setup_ns_per_domain": setup_ns.checked_div(u128::from(OCTAGON_DOMAINS)).ok_or_else(|| invalid("octagon setup count must be nonzero"))?,
        "octagon_constraints_applied": u64::from(OCTAGON_DOMAINS).checked_mul(u64::try_from(CONSTRAINTS)?).ok_or_else(|| invalid("constraint count overflow"))?,
        "octagon_entailments": entailed,
        "octagon_satisfiable_domains": satisfiable,
        "octagon_closure_and_entailment_ns_per_domain": octagon_ns.checked_div(u128::from(OCTAGON_DOMAINS)).ok_or_else(|| invalid("octagon domain count must be nonzero"))?,
        "octagon_domains_per_second": u128::from(OCTAGON_DOMAINS).checked_mul(1_000_000_000_u128).ok_or_else(|| invalid("octagon rate overflow"))?.checked_div(octagon_ns.max(1)).ok_or_else(|| invalid("octagon duration must be nonzero"))?,
        "octagon_elapsed_ns": octagon_ns,
        "model_kind": "bounded_account_increment_guarded_by_admitted_core",
        "model_max_depth": config.max_depth,
        "model_max_states": config.max_states,
        "model_checks": MODEL_CHECKS,
        "model_states_per_check": initial.stats.states_explored,
        "model_edges_per_check": initial.stats.edges_explored,
        "model_max_depth_reached": initial.stats.max_depth_reached,
        "model_preparation_check_ns": model_prepare_ns,
        "model_check_ns_per_run": model_hot_ns.checked_div(u128::from(MODEL_CHECKS)).ok_or_else(|| invalid("model check count must be nonzero"))?,
        "model_checks_per_second": u128::from(MODEL_CHECKS).checked_mul(1_000_000_000_u128).ok_or_else(|| invalid("model rate overflow"))?.checked_div(model_hot_ns.max(1)).ok_or_else(|| invalid("model duration must be nonzero"))?,
        "model_elapsed_ns": model_hot_ns,
    });
    let mut stdout = io::stdout().lock();
    stdout.write_all(&serde_json::to_vec(&metrics)?)?;
    stdout.write_all(b"\n")?;
    Ok(())
}
