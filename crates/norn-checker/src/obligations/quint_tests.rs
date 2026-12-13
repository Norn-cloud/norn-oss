//! Declaration lowering correspondence, not solver evidence.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded test fixtures"
)]
use super::explicit::expr::{self as explicit_expr, Type as ExprType, Val as ExprVal};
use super::quint::*;
use super::transition::{Affine, AssignmentOrigin, CreateRelation, project};
use super::*;
use norn_core::{
    AdmittedCore, CoreEnv, Dec, EvalExit, ValidatedInputs, Value as CoreValue, admit_core, eval,
};
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Literal, Op, ReadSource, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use proptest::prelude::*;
const WIDE0: &str = "79228162514264337593543950335";
const WIDE2: &str = "792281625142643375935439503.35";
fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("typed test fixture")
}
fn dec_ty(scale: u8, lo: &str, hi: &str) -> CoreType {
    from_json(json!({"kind": "decimal", "scale": scale, "lo": lo, "hi": hi}))
}
fn d0(wide: bool) -> CoreType {
    let hi = if wide { WIDE0 } else { "1000000" };
    dec_ty(0, &format!("-{hi}"), hi)
}
fn d2(wide: bool) -> CoreType {
    let hi = if wide { WIDE2 } else { "1000.00" };
    dec_ty(2, &format!("-{hi}"), hi)
}
struct CoreBuilder(Vec<Let>);
impl CoreBuilder {
    fn bind(&mut self, ty: CoreType, op: Op) -> ValueId {
        let id = ValueId::from_raw(u32::try_from(self.0.len()).expect("core id"));
        self.0.push(Let { id, ty, op });
        id
    }
    fn op(&mut self, ty: CoreType, op: Value) -> ValueId {
        self.bind(ty, from_json(op))
    }
    fn read(&mut self, alias: &str, property: &str, ty: CoreType) -> ValueId {
        let path = json!({"alias": alias, "property": property});
        self.op(ty, json!({"kind": "read", "path": path}))
    }
    fn amount_remaining(&mut self, alias: &str, ty: &CoreType) -> (ValueId, ValueId) {
        let amount = self.read(alias, "amount", ty.clone());
        (amount, self.read(alias, "remaining", ty.clone()))
    }
    fn dec(&mut self, text: &str, ty: CoreType) -> ValueId {
        let value = json!({"kind": "decimal", "value": text});
        self.op(ty, json!({"kind": "const", "value": value}))
    }
    fn bin(&mut self, fun: BinOp, lhs: ValueId, rhs: ValueId, ty: CoreType) -> ValueId {
        self.bind(ty, Op::Bin { fun, lhs, rhs })
    }
}
fn core_prog(build: impl FnOnce(&mut CoreBuilder) -> ValueId) -> CoreProgram {
    let mut builder = CoreBuilder(Vec::new());
    let result = build(&mut builder);
    from_json(json!({"params": [], "body": {"lets": builder.0, "result": result}}))
}
fn difference(read: &CoreType) -> CoreProgram {
    core_prog(|cb| {
        let (amount, remaining) = cb.amount_remaining("input", read);
        cb.bin(BinOp::Sub, amount, remaining, d0(true))
    })
}
fn remaining_within_amount(read: CoreType) -> CoreProgram {
    core_prog(|cb| {
        let remaining = cb.read("input", "remaining", read.clone());
        let amount = cb.read("input", "amount", read);
        cb.bin(BinOp::Le, remaining, amount, CoreType::Bool)
    })
}
fn balance(difference: CoreType) -> CoreProgram {
    core_prog(|cb| {
        let (amount, remaining) = cb.amount_remaining("self", &d0(false));
        let difference = cb.read("self", "difference", difference);
        let sum = cb.bin(BinOp::Add, remaining, difference, d0(true));
        cb.bin(BinOp::Eq, amount, sum, CoreType::Bool)
    })
}
fn overflow(unused: bool) -> CoreProgram {
    core_prog(|cb| {
        let (amount, remaining) = cb.amount_remaining("input", &d0(false));
        let max = cb.dec(WIDE0, dec_ty(0, WIDE0, WIDE0));
        let shifted = cb.bin(BinOp::Add, amount, max, d0(true));
        let restored = cb.bin(BinOp::Sub, shifted, max, d0(true));
        let live = cb.bin(BinOp::Sub, amount, remaining, d0(true));
        if unused { live } else { restored }
    })
}
fn scaled_difference() -> CoreProgram {
    core_prog(|cb| {
        let (lhs, rhs) = cb.amount_remaining("input", &d0(false));
        let op = json!({"kind": "scaled-binary", "fun": "subtract", "lhs": lhs, "rhs": rhs,
            "scale": 0, "rounding": "half_even"});
        cb.op(d0(true), op)
    })
}
fn admit_program(program: &CoreProgram, alias: &str, source: ReadSource) -> AdmittedCore {
    let (aliases, budget) = (BTreeMap::from([(alias.to_owned(), source)]), 10_000);
    admit_core(program.clone(), &CoreEnv { aliases, budget }).expect("admitted Core program")
}
fn eval_admitted(admitted: &AdmittedCore, alias: &str, values: &[(&str, CoreValue)]) -> CoreValue {
    let mut reads = BTreeMap::new();
    for path in admitted.read_types().keys() {
        assert!(path.alias == alias && path.hops.is_empty(), "{path:?}");
        let bound = values.iter().find(|(name, _)| *name == path.property.0);
        reads.insert(path.clone(), bound.expect("bound Core read").1.clone());
    }
    let inputs = ValidatedInputs::new(admitted, Vec::new(), reads).expect("validated inputs");
    let exit = eval(admitted, &inputs).expect("Core evaluation").exit;
    let EvalExit::Value(value) = exit else {
        return Option::None.expect("Core exited without value");
    };
    value
}
fn eval_lowered(source: &str, values: &[(&str, i128)], expected: ExprType) -> ExprVal {
    let mut symbols = BTreeMap::new();
    for (index, (name, _)) in values.iter().enumerate() {
        symbols.insert((*name).to_owned(), index);
    }
    let env: Vec<i128> = values.iter().map(|(_, value)| *value).collect();
    let node = explicit_expr::compile(source, &symbols, expected).expect("compiled lowering");
    explicit_expr::eval(&node, &env).expect("lowered evaluation")
}
fn lowered_int(source: &str, values: &[(&str, i128)]) -> i128 {
    let ExprVal::Int(value) = eval_lowered(source, values, ExprType::Int) else {
        return Option::None.expect("lowered Int");
    };
    value
}
fn predicate(expression: CoreProgram) -> Value {
    serde_json::to_value(norn_ir::LawResponse::Predicate { expression }).expect("response")
}
fn derive(field: &str, input_required: bool, expression: CoreProgram) -> Value {
    json!({"field": field, "inputRequired": input_required, "expression": expression})
}
fn envelope(artifact_id: &str, kind: &str, payload: Value) -> Value {
    let entity = json!({"artifactId": "erpnext.SalesOrder.entity", "kind": "entity", "required": true, "version": "0.1.0"});
    let (namespace, name, dependencies) = match kind {
        "law" => ("erpnext", "Synthetic finite law.", vec![entity]),
        "action" => ("retail", "Synthetic create action", vec![]),
        _ => ("erpnext", kind, vec![]),
    };
    json!({
        "irVersion": "0.1", "artifactId": artifact_id, "kind": kind, "namespace": namespace,
        "name": name, "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": dependencies,
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    })
}
fn synthetic_law(artifact_id: &str, id: &str, expression: CoreProgram) -> Value {
    let law: norn_ir::LawIR = from_json(json!({
        "lawVersion": "0.1", "id": id, "owner": "erpnext.controls", "severity": "error",
        "rationale": "Synthetic typed finite-lowering law.", "provenance": {"source": "authoring_sdk"},
        "scope": {"root": {"kind": "entity", "id": "erpnext.SalesOrder"}, "objectTypes": ["erpnext.SalesOrder"]},
        "subject": "erpnext.SalesOrder", "modality": {"kind": "always"}, "response": predicate(expression)
    }));
    assert!(law.condition.is_none());
    let payload = serde_json::to_value(law).expect("law payload");
    envelope(artifact_id, "law", payload)
}
pub(super) fn fixture() -> Vec<Value> {
    let entity: norn_ir::EntityRootV2 = from_json(json!({
        "entityVersion": "2.0", "objectType": {"name": "erpnext.SalesOrder", "properties": [
            {"id": "id", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 0}},
            {"id": "remaining", "type": {"kind": "decimal", "scale": 0}},
            {"id": "difference", "type": {"kind": "decimal", "scale": 0}, "default": "0"}
        ]}
    }));
    let action: norn_ir::ActionRoot = from_json(json!({
        "actionId": "test.create", "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true,
        "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
            "id": {"type": "string"},
            "amount": {"type": "number", "nornType": {"kind": "decimal", "scale": 0}},
            "remaining": {"type": "number", "nornType": {"kind": "decimal", "scale": 0}},
            "difference": {"type": "number", "nornType": {"kind": "decimal", "scale": 0}}
        }, "required": ["id", "amount", "remaining"]},
        "outputSchema": {"type": "object", "additionalProperties": false, "properties": {"id": {"type": "string"}}, "required": ["id"]},
        "derive": [derive("difference", false, difference(&d0(false)))],
        "preconditions": [remaining_within_amount(d0(false))],
        "writes": [{"entityKind": "erpnext.SalesOrder", "change": "created"}],
        "effectProgram": {"kind": "upsert_input_object", "objectIdField": "id", "objectKind": "erpnext.SalesOrder",
            "entityArtifactId": "erpnext.SalesOrder.entity", "entityArtifactVersion": "0.1.0", "writeMode": {"kind": "create_only"}}
    }));
    let entity = serde_json::to_value(entity).expect("entity payload");
    let action = serde_json::to_value(action).expect("action payload");
    let generated = include_str!("../../../../fixtures/ir/retail-reorder.action.json");
    let generated: Value = serde_json::from_str(generated).expect("generated action");
    let action_id = generated["artifactId"].as_str().expect("identity");
    let (law_id, balance) = ("erpnext.no_unpaid_ship", balance(d0(false)));
    vec![
        envelope("erpnext.SalesOrder.entity", "entity", entity),
        synthetic_law(&format!("{law_id}.law"), law_id, balance),
        envelope(action_id, "action", action),
    ]
}
pub(super) fn bounds(artifacts: &[Value]) -> Bounds {
    Bounds {
        action: artifacts[2]["artifactId"].as_str().expect("id").into(),
        inputs: BTreeMap::from([
            ("amount".into(), ("2".into(), "12".into())),
            ("remaining".into(), ("1".into(), "12".into())),
        ]),
        identity: "one".into(),
        seed: 0,
    }
}
pub(super) fn source(artifacts: &[Value]) -> DefinitionSource {
    DefinitionSource::parse(&serde_json::to_string(artifacts).expect("source"), "[]")
        .expect("source")
}
struct Harness {
    authority: ApprovedContract,
    profile: Bounds,
}
impl Harness {
    fn new(artifacts: &[Value]) -> (Self, DefinitionSource) {
        let original = source(artifacts);
        let (expr, store) = (json!({"expr": "core"}), json!({"store": "empty"}));
        let level = json!({"level": "bounded"});
        let authority = ApprovedContract::approve(&original, &BTreeSet::new(), expr, store, level);
        let (authority, profile) = (authority.expect("admitted"), bounds(artifacts));
        (Self { authority, profile }, original)
    }
    fn finite(&self, source: &DefinitionSource) -> Result<super::finite::Batch, ChallengeError> {
        ApprovedContract::finite(&self.authority, source, &BTreeSet::new(), &self.profile)
    }
    fn quint(&self, source: &DefinitionSource) -> Result<Batch, ChallengeError> {
        ApprovedContract::quint(&self.authority, source, &BTreeSet::new(), &self.profile)
    }
}
fn without_derive(artifacts: &[Value]) -> DefinitionSource {
    let mut changed = artifacts.to_vec();
    changed[2]["payload"]["derive"] = json!([]);
    source(&changed)
}
fn first_ok<T>(goals: &[Result<T, String>]) -> &T {
    goals.iter().find_map(|g| g.as_ref().ok()).expect("ok goal")
}
fn governing_law(body: &Value, index: usize) -> &Value {
    let law = body["obligations"][index]["law"].as_u64();
    &body["lawStatements"][usize::try_from(law.expect("law")).expect("index")]["artifactId"]
}
#[test]
fn original_mutant_restore_and_visible_unknown_inventory() {
    let artifacts = fixture();
    let typed: Vec<norn_ir::ArtifactEnvelope> = artifacts.iter().cloned().map(from_json).collect();
    let registry = BTreeSet::new();
    let context = crate::EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let diagnostics = crate::check_artifact_set(&typed, &context);
    assert_eq!(diagnostics, [], "{diagnostics:?}");
    let (h, original) = Harness::new(&artifacts);
    let good = h.quint(&original).expect("lowered");
    let modules: Vec<_> = good.goals.iter().filter_map(|g| g.as_ref().ok()).collect();
    assert_eq!(modules.len(), 3, "{:?}", good.goals);
    assert_eq!(good.goals.len(), 10);
    assert_eq!(good.goals.iter().filter(|goal| goal.is_err()).count(), 7);
    assert!(modules[0].contains(" - "));
    let bad = h.quint(&without_derive(&artifacts)).expect("mutant");
    assert_ne!(bad.challenge.sha256(), good.challenge.sha256());
    assert_ne!(bad.goals, good.goals);
    if let Some(directory) = std::env::var_os("NORN_GENERATED_QUINT_DIR") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).expect("generated model directory");
        for (name, batch) in [("original.qnt", &good), ("mutant.qnt", &bad)] {
            let model = first_ok(&batch.goals);
            std::fs::write(directory.join(name), model).expect("generated model");
        }
    }
    assert_eq!(h.quint(&original).expect("restore").goals, good.goals);
    let mut outside = bounds(&artifacts);
    let unknown = ("unknown".into(), ("0".into(), "1".into()));
    outside.inputs.extend([unknown]);
    let unknown = h.authority.quint(&original, &registry, &outside);
    let unknown = unknown.expect("unknown bounds");
    assert!(unknown.goals.iter().all(Result::is_err));
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn exact_decimal_lowering_agrees_with_native_arithmetic(a in 0..100_i64, b in 0..100_i64) {
        let fields = BTreeMap::from([("amount".into(), "a".into()), ("remaining".into(), "b".into())]);
        let amount = CoreValue::Dec(Dec::parse(&format!("0.{a:02}")).expect("decimal"));
        let remaining = CoreValue::Dec(Dec::parse(&format!("0.{b:02}")).expect("decimal"));
        for (alias, kind) in [("input", ReadSource::Input), ("self", ReadSource::Snapshot)] {
            let program = core_prog(|cb| {
                let (amt, rem) = cb.amount_remaining(alias, &d2(false));
                let diff = cb.bin(BinOp::Sub, amt, rem, d2(true));
                let offset = cb.dec("0.250", d2(false));
                cb.bin(BinOp::Add, diff, offset, d2(true))
            });
            let lowered = super::finite::expression(&program, &fields, 2, alias).expect("lower");
            let admitted = admit_program(&program, alias, kind);
            let native = eval_admitted(&admitted, alias, &[("amount", amount.clone()), ("remaining", remaining.clone())]);
            let scaled = lowered_int(&lowered, &[("a", i128::from(a)), ("b", i128::from(b))]);
            prop_assert_eq!(native, CoreValue::Dec(Dec::new(scaled, 2).expect("scaled dec")));
        }
    }
}
#[test]
fn unsupported_syntax_and_inexact_literals_are_visible_refusals() {
    let fields = BTreeMap::from([
        ("amount".into(), "a".into()),
        ("remaining".into(), "b".into()),
    ]);
    let amount_op = |rhs: &str, rhs_ty: CoreType, ty: CoreType, op: &str| {
        core_prog(|cb| {
            let amount = cb.read("input", "amount", d2(false));
            let rhs = cb.dec(rhs, rhs_ty);
            let bin = json!({"kind": "bin", "fun": op, "lhs": amount, "rhs": rhs});
            let div = json!({"kind": "div", "num": amount, "den": rhs, "rounding": "half_even", "scale": 2});
            cb.op(ty, if op == "div" { div } else { bin })
        })
    };
    let listed = |cb: &mut CoreBuilder| {
        let amount = cb.read("input", "amount", d2(false));
        let list_ty = from_json(json!({"kind": "list", "elem": d2(false), "maxLen": 1}));
        cb.op(list_ty, json!({"kind": "list", "items": [amount]}))
    };
    let fold = core_prog(|cb| {
        let (list, init) = (listed(cb), cb.dec("0.00", d2(false)));
        let [acc, elem, sum] = [10, 11, 12].map(ValueId::from_raw);
        let add = json!({"kind": "bin", "fun": "add", "lhs": acc, "rhs": elem});
        let step = json!({"lets": [{"id": sum, "ty": d2(true), "op": add}], "result": sum});
        let fold = json!({"kind": "fold", "list": list, "init": init, "acc": acc, "elem": elem, "step": step});
        cb.op(dec_ty(2, "-10000.00", "10000.00"), fold)
    });
    let constant = core_prog(|cb| {
        let (amount, remaining) = cb.amount_remaining("input", &d0(false));
        let live = cb.bin(BinOp::Sub, amount, remaining, d0(true));
        let max = cb.dec(WIDE0, dec_ty(0, WIDE0, WIDE0));
        let doubled = cb.bin(BinOp::Add, max, max, d0(true));
        cb.bin(BinOp::Lt, live, doubled, CoreType::Bool)
    });
    let (two, mil) = (dec_ty(0, "2", "2"), dec_ty(3, "0.001", "0.001"));
    let mul = amount_op("2", d0(false), d2(true), "mul");
    let div = amount_op("2", two, d2(true), "div");
    let inexact = amount_op("0.001", mil, dec_ty(3, "-10000.000", "10000.000"), "add");
    let unused = Some("unused Core binding may overflow");
    let overflows = Some("constant Core expression may overflow");
    let scale_mismatch = Some("read field scale mismatch");
    let unsupported = Some("unsupported Core operation in exact affine lowering");
    let (mismatch, scaled) = (remaining_within_amount(d2(false)), scaled_difference());
    let mut cases = vec![
        ("input", 2, "mul", mul, None),
        ("input", 2, "div", div, None),
        ("input", 2, "inexact_literal", inexact, None),
        ("input", 2, "list_aggregate", core_prog(listed), None),
        ("input", 2, "fold", fold, None),
        ("input", 0, "unused", overflow(true), unused),
        ("input", 0, "constant", constant, overflows),
        ("input", 0, "scale", mismatch, scale_mismatch),
        ("input", 0, "scaled_binary", scaled, unsupported),
    ];
    for (scope, label, alias, hops, property) in [
        ("input", "wrong_alias_actor", "actor", &[][..], "id"),
        ("input", "wrong_alias_self", "self", &[], "amount"),
        ("self", "wrong_alias_input", "input", &[], "amount"),
        ("input", "unknown_field", "input", &[], "amounts"),
        ("input", "hop_read", "input", &["amount"], "first"),
    ] {
        let path =
            json!({"kind": "read", "path": {"alias": alias, "hops": hops, "property": property}});
        let read = core_prog(|cb| cb.op(d2(false), path));
        cases.push((scope, 2, label, read, None));
    }
    for (alias, scale, label, program, refusal) in &cases {
        let lowered = super::finite::expression(program, &fields, *scale, alias);
        let expected = refusal.map_or(lowered.is_err(), |r| lowered == Err(r.to_owned()));
        assert!(expected, "{label}: {lowered:?}");
    }
}
#[test]
fn bounded_lowering_accepts_safe_intervals_and_refuses_unsafe_reads_and_operations() {
    let base = fixture();
    let (h, _) = Harness::new(&base);
    let derivation = |program| json!([derive("difference", false, program)]);
    for (field, value) in [
        ("derive", derivation(overflow(false))),
        ("derive", derivation(overflow(true))),
        ("preconditions", json!([remaining_within_amount(d2(false))])),
    ] {
        let mut changed = base.clone();
        changed[2]["payload"][field] = value;
        let refused = h.finite(&source(&changed)).map(|batch| batch.goals);
        assert_eq!(refused, Err(ChallengeError::NotAdmitted), "{field}");
    }
    let law = |lo: &str| predicate(balance(dec_ty(0, lo, "11")));
    let read_range = Some("finite bounds exceed declared Core read range");
    let unsupported = Some("unsupported Core operation in exact affine lowering");
    for (artifact, field, value, refusal) in [
        (2, "derive", derivation(difference(&d0(true))), None),
        (1, "response", law("-10"), None),
        (1, "response", law("-9"), read_range),
        (2, "derive", derivation(scaled_difference()), unsupported),
    ] {
        let mut changed = base.clone();
        changed[artifact]["payload"][field] = value;
        let (variant, changed) = Harness::new(&changed);
        let goals = variant.finite(&changed).expect("admitted variant").goals;
        assert_eq!(goals.len(), 10, "{field}");
        let reasons: Vec<_> = goals.iter().filter_map(|g| g.as_ref().err()).collect();
        match refusal {
            None => assert_eq!(reasons.len(), 7, "{field}: {reasons:?}"),
            Some(refusal) => assert_eq!(reasons, vec![refusal; 10], "{field}"),
        }
    }
}
#[test]
fn finite_relation_is_backend_neutral() {
    let artifacts = fixture();
    let (h, original) = Harness::new(&artifacts);
    let digest = |batch: &Batch| format!("{:x}", Sha256::digest(first_ok(&batch.goals)));
    let neutral = h.finite(&original).expect("finite relation");
    let quint = h.quint(&original).expect("projection");
    assert_eq!(neutral.challenge.sha256(), quint.challenge.sha256());
    assert_eq!(neutral.bounds, quint.bounds);
    assert_eq!(neutral.goals.len(), quint.goals.len());
    for (relation, module) in neutral.goals.iter().zip(&quint.goals) {
        assert_eq!(relation.is_ok(), module.is_ok());
        if let (Err(left), Err(right)) = (relation, module) {
            assert_eq!(left, right);
        }
    }
    let original_module = "4ff478be0ab3a6f1cae1f144f0c748061d16c96c8a9c37cf287fcbff285e23df";
    assert_eq!(digest(&quint), original_module);
    let relation = first_ok(&neutral.goals);
    assert_eq!(relation.writer_artifact, h.profile.action);
    assert_eq!(relation.identity, h.profile.identity);
    let state: Vec<_> = relation.state.iter().map(|f| f.property.as_str()).collect();
    assert_eq!(state, ["amount", "difference", "remaining"]);
    let mut inputs = Vec::new();
    for input in &relation.inputs {
        inputs.push((input.property.as_str(), input.lower, input.upper));
    }
    assert_eq!(inputs, [("amount", 2, 12), ("remaining", 1, 12)]);
    let difference = relation.state.iter().find(|f| f.property.0 == "difference");
    let difference = &difference.expect("declaration").symbol;
    let update = |model: &CreateRelation| {
        let write = model.updates.iter().find(|(s, _)| s == difference);
        write.expect("write").1.as_str().to_owned()
    };
    assert!(update(relation).contains(" - "));
    let mutated = without_derive(&artifacts);
    let mutant_module = "c9bf44daf2c25703b36a77da1c28029c75d705e3bacc3c15797ce2b5cd4ad0d3";
    let projection = h.quint(&mutated).expect("mutant projection");
    assert_eq!(digest(&projection), mutant_module);
    let mutant = h.finite(&mutated).expect("mutant");
    let mutant = first_ok(&mutant.goals);
    assert_eq!(update(mutant), "0");
    assert_eq!(relation.inputs, mutant.inputs);
    assert_eq!(relation.state, mutant.state);
    let derived = &relation.origins[difference];
    assert_eq!(*derived, AssignmentOrigin::Derivation(0));
    let absent = vec![norn_ir::PropertyId("difference".into())];
    assert_eq!(relation.absent_inputs, absent);
    assert_eq!(mutant.absent_inputs, relation.absent_inputs);
    let defaulted = &mutant.origins[difference];
    assert_eq!(*defaulted, AssignmentOrigin::DefaultAbsentInput);
    let symbolic = project(relation);
    let residual = symbolic.law_equality.expect("affine equality");
    let mut coefficients = BTreeMap::<String, i128>::new();
    for (symbol, delta) in &symbolic.deltas {
        for (input, value) in &delta.as_ref().expect("affine delta").coefficients {
            let contribution = residual.coefficients[symbol].checked_mul(*value);
            let coefficient = coefficients.entry(input.clone()).or_default();
            let sum = coefficient.checked_add(contribution.expect("bounded coefficient"));
            *coefficient = sum.expect("bounded sum");
        }
    }
    assert!(coefficients.values().all(|value| *value == 0));
    let deltas = project(mutant).deltas;
    let delta = deltas.into_iter().find(|(symbol, _)| symbol == difference);
    let delta = delta.expect("property").1.expect("delta");
    assert_eq!(delta, Affine::default());
}
#[test]
fn affine_relation_retains_derivation_order_and_input_requirements() {
    let mut artifacts = fixture();
    let read_difference = core_prog(|cb| cb.read("input", "difference", d0(false)));
    artifacts[2]["payload"]["derive"] = json!([
        derive("difference", false, difference(&d0(false))),
        derive("remaining", true, read_difference),
    ]);
    let (h, original) = Harness::new(&artifacts);
    let batch = h.finite(&original).expect("batch");
    let model = first_ok(&batch.goals);
    assert_eq!(model.derivations.len(), 2);
    assert!(!model.derivations[0].input_required);
    assert!(model.derivations[1].input_required);
    let symbolic = project(model);
    assert!(symbolic.derivations[0].is_ok());
    assert_eq!(symbolic.derivations[0], symbolic.derivations[1]);
    let mut unbound = model.clone();
    unbound.inputs.clear();
    assert!(project(&unbound).derivations[0].is_err());
    let target = model.state.iter().find(|f| f.property.0 == "remaining");
    let origin = &model.origins[&target.expect("target").symbol];
    assert_eq!(*origin, AssignmentOrigin::Derivation(1));
    artifacts[2]["payload"]["derive"][1]["field"] = json!("difference");
    let duplicate = h.finite(&source(&artifacts));
    assert!(matches!(duplicate, Err(ChallengeError::NotAdmitted)));
}
#[test]
fn affine_unknown_is_explicit_for_opaque_nonlinear_and_non_equality_parts() {
    use super::transition::{affine, equality};
    let symbols = BTreeSet::from(["x".into(), "y".into()]);
    let opaque = [
        "x * y", "x / 2", "x + z", "x + 0.1", "f(x)", "x y", "(x", "x == y",
    ];
    for source in opaque {
        assert!(affine(source, &symbols).is_err(), "{source}");
    }
    let comparisons = ["x < y", "x == y and x == 0", "not(x == y)", "x == y == 0"];
    let non_affine = ["true == false", "x == true", "x == y or false", "true"];
    for source in comparisons.into_iter().chain(non_affine) {
        assert!(equality(source, &symbols).is_err(), "{source}");
    }
    let parenthesized = equality("((x == (y + 2)))", &symbols).expect("equality");
    assert_eq!(parenthesized.constant, -2);
    assert!(affine(&format!("{} + 1", i128::MAX), &symbols).is_err());
    assert!(affine(&format!("{}x{}", "(".repeat(65), ")".repeat(65)), &symbols).is_err());
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn affine_projection_agrees_with_native_expression(x in -1000..1000_i64, y in -1000..1000_i64, c in 0..1000_i64) {
        let source = format!("-(x - y) + x - (y + {c}) + x");
        let affine = super::transition::affine(&source, &BTreeSet::from(["x".into(), "y".into()])).expect("affine");
        let result = [("x", x), ("y", y)].into_iter().try_fold(affine.constant, |sum, (symbol, value)| {
            sum.checked_add(affine.coefficients.get(symbol).copied().unwrap_or(0).checked_mul(i128::from(value))?)
        }).expect("bounded evaluation");
        let int_read = CoreType::Int(IntRange { lo: -10_000, hi: 10_000 });
        let int_wide = CoreType::Int(IntRange { lo: -100_000, hi: 100_000 });
        let program = core_prog(|cb| {
            let (vx, vy) = (cb.read("self", "x", int_read.clone()), cb.read("self", "y", int_read));
            let vc = cb.bind(CoreType::Int(IntRange { lo: c, hi: c }), Op::Const { value: Literal::Int(c) });
            let diff_xy = cb.bin(BinOp::Sub, vx, vy, int_wide.clone());
            let neg_diff = cb.bind(int_wide.clone(), Op::Un { fun: UnOp::Neg, arg: diff_xy });
            let plus_x1 = cb.bin(BinOp::Add, neg_diff, vx, int_wide.clone());
            let y_plus_c = cb.bin(BinOp::Add, vy, vc, int_wide.clone());
            let minus_yc = cb.bin(BinOp::Sub, plus_x1, y_plus_c, int_wide.clone());
            cb.bin(BinOp::Add, minus_yc, vx, int_wide)
        });
        let admitted = admit_program(&program, "self", ReadSource::Snapshot);
        let native = eval_admitted(&admitted, "self", &[("x", CoreValue::Int(x)), ("y", CoreValue::Int(y))]);
        prop_assert_eq!(native, CoreValue::Int(i64::try_from(result).expect("bounded i64")));
    }
}
fn law_failures(artifacts: &[Value], batch: &finite::Batch, mutated: bool) -> BTreeSet<String> {
    let mut failures = BTreeSet::new();
    let dec = |value: i64| CoreValue::Dec(Dec::new(i128::from(value), 0).expect("dec"));
    let oracle = from_json(artifacts[2]["payload"]["derive"][0]["expression"].clone());
    let oracle = (!mutated).then(|| admit_program(&oracle, "input", ReadSource::Input));
    for (index, relation) in batch.goals.iter().enumerate() {
        let Ok(relation) = relation else { continue };
        let law_artifact = &relation.law_artifact;
        assert_eq!(*governing_law(batch.challenge.body(), index), *law_artifact);
        let law = artifacts.iter().find(|a| a["artifactId"] == *law_artifact);
        let response = &law.expect("governing law")["payload"]["response"]["expression"];
        let response = admit_program(&from_json(response.clone()), "self", ReadSource::Snapshot);
        for amount in 2_i64..=12 {
            for remaining in 1_i64..=amount {
                let inputs = [("amount", dec(amount)), ("remaining", dec(remaining))];
                let derived = oracle.as_ref().map(|d| eval_admitted(d, "input", &inputs));
                let difference = ("difference", derived.unwrap_or_else(|| dec(0)));
                let [amount_in, remaining_in] = inputs;
                let expected =
                    eval_admitted(&response, "self", &[amount_in, remaining_in, difference]);
                let chosen = BTreeMap::from([("amount", amount), ("remaining", remaining)]);
                let mut choices = Vec::new();
                for field in &relation.inputs {
                    let value = chosen[field.property.as_str()];
                    choices.push((field.symbol.as_str(), i128::from(value)));
                }
                let mut post = Vec::new();
                for (symbol, update) in &relation.updates {
                    post.push((symbol.as_str(), lowered_int(update.as_str(), &choices)));
                }
                let response = eval_lowered(relation.response.as_str(), &post, ExprType::Bool);
                let holds = response == ExprVal::Bool(true);
                let at = format!("{law_artifact} at {amount}/{remaining}");
                assert_eq!(CoreValue::Bool(holds), expected, "{at}");
                if !holds {
                    failures.insert(law_artifact.clone());
                }
            }
        }
    }
    failures
}
fn two_laws() -> Vec<Value> {
    let mut artifacts = fixture();
    let nonnegative = core_prog(|cb| {
        let difference = cb.read("self", "difference", d0(false));
        let zero = cb.dec("0", d0(false));
        cb.bin(BinOp::Ge, difference, zero, CoreType::Bool)
    });
    let artifact = "erpnext_nonnegative_difference_law";
    let id = "erpnext.nonnegative_difference";
    artifacts.push(synthetic_law(artifact, id, nonnegative));
    artifacts
}
#[test]
fn multiple_governing_laws_keep_distinct_goals_and_mutant_semantics() {
    let artifacts = two_laws();
    let (h, original) = Harness::new(&artifacts);
    let good = h.finite(&original).expect("original");
    assert_eq!(good.goals.len(), 20);
    assert_eq!(good.goals.iter().filter(|goal| goal.is_ok()).count(), 6);
    let rendered = h.quint(&original).expect("Quint projection");
    assert_eq!(rendered.goals.len(), good.goals.len());
    for (relation, model) in good.goals.iter().zip(&rendered.goals) {
        assert_eq!(relation.is_ok(), model.is_ok());
        if let (Ok(relation), Ok(model)) = (relation, model) {
            assert!(model.contains(relation.response.as_str()));
        }
    }
    let mutant = h.finite(&without_derive(&artifacts)).expect("mutant");
    assert_ne!(good.challenge.sha256(), mutant.challenge.sha256());
    let restored = h.finite(&original).expect("restored");
    assert_eq!(good.challenge.sha256(), restored.challenge.sha256());
    assert_eq!(good.goals, restored.goals);
    let first = BTreeSet::from([artifacts[1]["artifactId"].as_str().expect("law").to_owned()]);
    assert_eq!(law_failures(&artifacts, &good, false), BTreeSet::new());
    assert_eq!(law_failures(&artifacts, &mutant, true), first);
}
#[test]
fn an_unsupported_governing_law_does_not_suppress_supported_laws() {
    let mut artifacts = two_laws();
    let nonlinear = core_prog(|cb| {
        let amount = cb.read("self", "amount", d0(false));
        let one = cb.dec("1", d0(false));
        let product = cb.bin(BinOp::Mul, amount, one, d0(true));
        let zero = cb.dec("0", d0(false));
        cb.bin(BinOp::Ge, product, zero, CoreType::Bool)
    });
    artifacts[3]["payload"]["response"] = predicate(nonlinear);
    let (h, original) = Harness::new(&artifacts);
    let batch = h.finite(&original).expect("complete inventory");
    assert_eq!(batch.goals.len(), 20);
    assert_eq!(batch.goals.iter().filter(|goal| goal.is_ok()).count(), 3);
    for (index, goal) in batch.goals.iter().enumerate() {
        if governing_law(batch.challenge.body(), index) == "erpnext_nonnegative_difference_law" {
            let reason = goal.as_ref().expect_err("opaque law remains Unknown");
            assert_eq!(reason, "unsupported binary Core operation");
        }
    }
}
