use super::{Clause, Contract, Map, Param, Section};

pub(super) const CONTRACT: Contract = Contract {
    spec_version: 1,
    semantics_version: Some("1.0"),
    title: "Ordered-fold semantics",
    sections: &[
        Section {
            id: "scope",
            title: "Scope",
            description: Some(
                r#"Status: bounded runtime execution with declaration-driven oracle conformance.
Ordinary JDM loop mode is not an implementation. This extends an existing RuleIR decisionNode, whose key
retains the existing required dependency and sub-decision closure rules.
"#,
            ),
            evidence: Some(&[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-checker/src/jdm_profile.rs",
            ]),
            core_requirement_ids: None,
        },
        Section {
            id: "transition",
            title: "Declaration and transition relation",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
        Section {
            id: "conformance",
            title: "Required conformance scenarios",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
        Section {
            id: "scaled-vm",
            title: "Scaled VM correspondence (A2 arithmetic cut)",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
        Section {
            id: "execution",
            title: "Execution correspondence and oracle scope",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
        Section {
            id: "core-correspondence",
            title: "Core specification correspondence",
            description: Some(
                r#"The core query and compute requirements COMPUTE-DETERMINISTIC-1, FOLD-ORDER-1
and FOLD-BOUNDS-1 correspond to FOLD-SCHEDULE, FOLD-ORDER, FOLD-STATE,
FOLD-ARITHMETIC and FOLD-NO-PARTIAL in this contract. FOLD-ALLOCATE and
COMPLETE-ALLOCATE use the retained CP1 FIFO declaration; FOLD-CAPACITY
and COMPLETE-ALLOCATE also run grants 2 and 3, demand 4, allocations 2 and 2,
residual 1, under both input enumerations through the same evaluator.
The core spec's diagnostic identifiers are target contracts; this cut retains
existing typed admission/evaluation errors and rule.validation.ordered_fold_invalid.
Three-engine queries, freshness envelopes and commit effects remain outside A2.
"#,
            ),
            evidence: Some(&[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
                "tools/norn-ts/fixtures/jewelry/cp1-inventory.source.ts",
            ]),
            core_requirement_ids: Some(&[
                "COMPUTE-DETERMINISTIC-1",
                "FOLD-ORDER-1",
                "FOLD-BOUNDS-1",
                "FOLD-ALLOCATE",
                "COMPLETE-ALLOCATE",
                "FOLD-CAPACITY",
            ]),
        },
        Section {
            id: "engine-proofs",
            title: "Engine proof correspondence",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
        Section {
            id: "cp3",
            title: "CP3 allocation declarations",
            description: None,
            evidence: None,
            core_requirement_ids: None,
        },
    ],
    rules: &[
        Clause {
            id: "FOLD-ORDER",
            description: r#"inputField selects the complete finite item collection. Every item
satisfies itemSchema. Sort ascending lexicographically by the declared required
non-null string/integer properties. Strings use canonical NFC scalar order;
integers compare numerically, never by decimal spelling. The final key is
identity, a stable unique string. Duplicate canonical identities, missing keys,
nulls and wrong types refuse. Enumeration order cannot break ties.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("transition"),
            params: Map(&[
                ("key_types", Param::Strs(&["string", "integer"])),
                ("identity_type", Param::Str("string")),
                ("string_order", Param::Str("nfc_scalar")),
            ]),
        },
        Clause {
            id: "FOLD-STATE",
            description: r#"Evaluate initial exactly once in the node input scope. The initial
state and every subsequent state satisfy the closed accumulatorSchema. The
existing sub-decision receives exactly {accumulator, item, index}; index is
the zero-based sorted position. Its complete output is the next accumulator.
The step input schema must match those three types; its output schema must match
the accumulator. Residual quantities, allocation identities and provenance are
ordinary declared accumulator members, with no reserved application fields.
An empty collection returns the initial state. The last state is the node result,
using existing outputPath/passThrough composition, never a new effect engine.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/src/schema.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("transition"),
            params: Map(&[
                (
                    "step_input_fields",
                    Param::Strs(&["accumulator", "item", "index"]),
                ),
                ("index_base", Param::Int(0)),
            ]),
        },
        Clause {
            id: "FOLD-BOUNDS",
            description: r#"MaxItems is positive and at most 4096; the canonical encoded initial
and subsequent accumulator is at most maxAccumulatorBytes (positive, at most
1048576). The admitted resource profile may narrow these ceilings. Check bounds
before each step and charge all evaluation, comparison and state materialization
to the caller's shared deterministic fuel. Never truncate, reset fuel per item,
or accept an incomplete collection. Recursion and nested folds are unsupported.
"#,
            evidence: &[
                "crates/norn-checker/src/jdm_profile.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/src/decision/fold.rs",
            ],
            section: Some("transition"),
            params: Map(&[
                ("max_items", Param::Int(4096)),
                ("max_accumulator_bytes", Param::Int(1048576)),
                ("allows_recursion", Param::Bool(false)),
                ("allows_nested_folds", Param::Bool(false)),
            ]),
        },
        Clause {
            id: "FOLD-ARITHMETIC",
            description: r#"Numeric leaves retain exact core decimal/scaled-integer values,
compatible with quantity-ledger scale 0..18. Addition, subtraction, multiplication
and rescaling are checked; overflow and unrepresentable values refuse. Division
and quantization use the declared result scale and rounding: refuse rejects
nonzero remainder; toward_zero discards its magnitude; half_even selects the
nearest value and the even coefficient at an exact midpoint;
half_away_from_zero selects the nearest value and increases the absolute
coefficient at an exact midpoint. floor selects the greatest coefficient at
or below the exact quotient. Both nearest modes apply symmetrically to
negative inputs. Division by zero refuses, including zero balance unless a
rule explicitly branches before division. No f64 conversion, implicit rounding,
ordinary ZEN division or nullable arithmetic fallback satisfies this policy.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/scaled.rs",
                "vendor/zen/core/expression/src/vm/vm.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("transition"),
            params: Map(&[
                ("minimum_scale", Param::Int(0)),
                ("maximum_scale", Param::Int(18)),
                (
                    "rounding_modes",
                    Param::Strs(&[
                        "refuse",
                        "toward_zero",
                        "half_even",
                        "half_away_from_zero",
                        "floor",
                    ]),
                ),
            ]),
        },
        Clause {
            id: "FOLD-GENERIC",
            description: r#"Capacities 5 and 5, demand 7 produce allocations 5 and 2 and residual
capacity 3. Reversing enumeration with unchanged keys gives the identical result.
The capacity declaration refuses zero or negative grants, including a bad grant
after a successful step; later positive grants cannot conceal a negative allocation.
"#,
            evidence: &["crates/norn-expr/tests/decision/evaluate.rs"],
            section: Some("conformance"),
            params: Map(&[
                ("capacities", Param::Ints(&[5, 5])),
                ("demand", Param::Int(7)),
                ("allocations", Param::Ints(&[5, 2])),
                ("residual", Param::Int(3)),
            ]),
        },
        Clause {
            id: "FOLD-CP1",
            description: r#"Receipts 2 at 10 and 3 at 20, demand 4 produce value 60 and residual
quantity 1/value 20. These are declarations, never evaluator purpose switches.
Preserve the moving-average, transfer, original-cost partial-return and reversal
oracles associated with the listed issues when enabling execution. Transfers retain
allocation identity; transfer consumption is not a returnable sale. Midpoint
positive/negative values, exact/nonexact division, zero divisor, overflow, empty
input, duplicate identity, equal primary keys, oversized state, exhausted fuel
and a step failing after earlier success are mandatory refusal witnesses.
"#,
            evidence: &[
                "crates/norn-expr/tests/decision/evaluate.rs",
                "tools/norn-ts/fixtures/jewelry/cp1-inventory.source.ts",
            ],
            section: Some("conformance"),
            params: Map(&[
                ("receipt_quantities", Param::Ints(&[2, 3])),
                ("receipt_unit_costs", Param::Ints(&[10, 20])),
                ("demand", Param::Int(4)),
                ("allocated_value", Param::Int(60)),
                ("residual_quantity", Param::Int(1)),
                ("residual_value", Param::Int(20)),
                ("oracle_issue_numbers", Param::Ints(&[271, 274, 275, 278])),
            ]),
        },
        Clause {
            id: "FOLD-ADMISSION",
            description: r#"A structurally unsupported declaration reports rule.validation.ordered_fold_invalid.
The evaluator independently rechecks the closed profile and helper contracts.
The supported fragment is executable; no generated solver proof is claimed.
"#,
            evidence: &[
                "crates/norn-checker/src/jdm_profile.rs",
                "crates/norn-expr/src/decision/admit.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("conformance"),
            params: Map(&[
                (
                    "diagnostic",
                    Param::Str("rule.validation.ordered_fold_invalid"),
                ),
                ("generated_solver_proof", Param::Bool(false)),
            ]),
        },
        Clause {
            id: "FOLD-SCALED",
            description: r#"Every numeric operand must be exactly representable at the declared
scale. Coefficients and all intermediate products use checked signed i128;
results must also fit the core exact 96-bit decimal coefficient. An intermediate
overflow refuses even if algebraic cancellation could fit the final result.
Add/subtract operate on aligned coefficients. Multiply divides their product by
10^scale; divide multiplies the numerator by 10^scale before division. Each
quotient uses the declared rounding and exact remainder, never decimal division.
half_even tests coefficient parity, including negative values. Scale is 0..18.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/scaled.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("scaled-vm"),
            params: Map(&[
                ("intermediate_coefficient_bits", Param::Int(128)),
                ("result_coefficient_bits", Param::Int(96)),
            ]),
        },
        Clause {
            id: "FOLD-STEP-SCHEMA",
            description: r#"Helper contract equality compares parsed schemas, independent
of object or required-member ordering. The checker and runtime admission share
fold_step_schemas; extra, optional, nullable or differently typed step fields
refuse. Each invocation checks its exact input before running any helper node
and its complete output before it becomes state. Nested ordinary calls retain
the fold helper's boundary check. Non-fold helper admission is unchanged.
The checks charge materialization to shared fuel. No schema failure produces
an accumulator or effects.
"#,
            evidence: &[
                "crates/norn-checker/src/jdm_profile.rs",
                "crates/norn-expr/src/schema.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("scaled-vm"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-SCHEDULE",
            description: r#"Inspect the node input under shared fuel, select the array, check
its size/items/unique canonical identities, then sort using metered insertion
sort. Each adjacent lexicographic comparison charges both key vectors: one unit per
integer, or one plus UTF-8 bytes per string. Before inserting canonical identity
number n, charge n times one plus its string bytes, a deterministic conservative
bound on identity-set comparisons. Long shared prefixes cannot evade fuel.
Evaluate initial once in the original node scope, check canonical state size,
then invoke the existing helper for each sorted item. Validate each complete
output and canonicalize it before the next step. Empty input still validates
and returns the initial state. Output composition uses the existing transform.
Fuel is shared by selection, initial, sorting, helper graphs and value copies.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/src/decision/step.rs",
                "vendor/zen/core/expression/src/meter.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("execution"),
            params: Map(&[("sort", Param::Str("metered_insertion"))]),
        },
        Clause {
            id: "FOLD-ORACLES",
            description: r#"The unchanged reference fixtures retain 1,008 FIFO histories and
648 moving-average histories; every average prefix checks allocation and
balance, including repricing, capped partial returns and final residuals.
Integer millionths use scale zero and half-away-from-zero division. CP1 checks
80 received, 60 allocated and one residual worth 20. The capacity declaration
checks 5/2 allocation and residual 3 under both enumerations.
Transfer correspondence retains 147 average and 245 cross-layer FIFO histories,
paired value conservation, nonreturnable transfer identities and dependent
reversal order. Declared guards compare live allocation cost/receipt identities
before admitting a replay with removed originals. These are pure derivation
fixtures; they do not implement application posting, a journal, authorization or
atomic multi-partition effects. Those remain the admitted effect bridge's work.
Values outside the core exact decimal range are refusal vectors, including the
retired u128-maximum examples; no wider numeric parity is claimed.
"#,
            evidence: &[
                "crates/norn-expr/tests/fixtures/decision/fold-fifo-oracle.json",
                "crates/norn-expr/tests/fixtures/decision/fold-average-oracle.json",
                "tools/norn-ts/fixtures/jewelry/cp1-inventory.source.ts",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("execution"),
            params: Map(&[
                ("fifo_histories", Param::Int(1008)),
                ("moving_average_histories", Param::Int(648)),
                ("average_transfer_histories", Param::Int(147)),
                ("fifo_transfer_histories", Param::Int(245)),
                ("integer_millionths_scale", Param::Int(0)),
                (
                    "integer_millionths_rounding",
                    Param::Str("half_away_from_zero"),
                ),
            ]),
        },
        Clause {
            id: "FOLD-PREFLIGHT",
            description: r#"Parse and retain helper/item/state schemas once at admission.
Evaluation checks values against those exact retained contracts; it does not
reparse declaration schemas outside the caller's meter on every invocation.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/admit.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/src/decision/fold.rs",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-ORDER-FUEL",
            description: r#"Sorting charges both key vectors before each comparison (one
per integer, one plus UTF-8 bytes per string). Inserting canonical identity n
charges n times one plus its bytes, conservatively bounding identity searches.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "vendor/zen/core/expression/src/meter.rs",
            ],
            section: Some("execution"),
            params: Map(&[
                ("integer_key_charge", Param::Int(1)),
                ("string_key_base_charge", Param::Int(1)),
            ]),
        },
        Clause {
            id: "FOLD-ORACLE-REFUSALS",
            description: r#"The allocation fixture declares positive demand, positive
source quantities, nonnegative source values and complete satisfaction of demand.
Oversell, zero/negative requests and malformed source amounts refuse through the
declared schema/output guards; none is a privileged evaluator condition.
"#,
            evidence: &[
                "crates/norn-expr/tests/decision/evaluate.rs",
                "tools/norn-ts/fixtures/jewelry/cp1-inventory.source.ts",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-CLOSURE-WORK",
            description: r#"Check each call site once and memoize helper-graph validation
by artifact key and deepest checked depth. Check depth before the memo and bound
its size by the existing closure limit. Equal payload rule IDs never alias.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/admit.rs",
                "crates/norn-expr/src/decision/step.rs",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-PROPERTY",
            description: r#"Generated exact integer operands and scales 0..18 compare aligned
add/subtract with an independent signed-integer reference. Generated fuel limits
and charges check shared policy-clone accounting and sticky exhaustion.
These sampled properties supplement the named boundary scenarios; no exhaustive
proof is claimed. Production fold execution and scaled arithmetic are covered
by these sampled properties and the separately scoped engine harnesses below.
The serialized graph evaluator uses heap-backed dynamic values and host graph
loading, so a standalone proof of that path is not supplied here. The arithmetic
and meter proofs cover only the engine methods and scopes listed below.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/scaled.rs",
                "vendor/zen/core/expression/src/meter.rs",
            ],
            section: Some("core-correspondence"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-RESCALE",
            description: r#"ScaledArithmetic::rescale is an explicit target
quantization site. Source precision may exceed the destination; target scales
are 0..18. Normalize the value, multiply its signed coefficient by the exact
power of ten when increasing scale, or use the existing signed integer quotient
and declared mode when decreasing it. Refuse invalid targets, intermediate i128
overflow and results outside the exact core decimal range. No f64 conversion
or implicit precision reduction is permitted. The canonical declaration mode
is norn_ir::Rounding; existing serialized rounding strings remain unchanged.

Signed midpoint scenarios at scale 2 map ±1.005 to ±1.01 with midpoint-away,
and ±1.00 with half-even/toward-zero; refuse rejects inexact input. Trailing
zeros, zero, precision 28, invalid scale, i128 and core-decimal range boundaries
are explicit scenarios. Binary fold semantics remain as declared above. For
ordinary exact expressions, preserve intermediate precision or refuse it:
scale-3 exact multiplication preserves (1.25 * 0.1) * 100, then an explicit
scale-2 half-even site produces 12.50. Scale-2 refuse rejects the first product.
Destination rounding must not quantize each intermediate multiply to 12.00.

Generated coefficients and source and target scales 0..18 compare
rescale against an independent signed-integer reference. Exhaustive unit tests
check all five rounding modes for i8 coefficients and scales 0..4, plus invalid
u32 targets and full-width decimal overflow witnesses. The Lean scaled proof
covers the extracted rescale core over all inputs.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/scaled.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
                "verification/exact-arith-v1/ScaledProof.lean",
            ],
            section: Some("engine-proofs"),
            params: Map(&[
                ("aliases", Param::Strs(&["VAL-ROUND"])),
                ("minimum_target_scale", Param::Int(0)),
                ("maximum_target_scale", Param::Int(18)),
            ]),
        },
        Clause {
            id: "FOLD-AUTHORING",
            description: r#"Norn.orderedFold(step, {items, initial}, policy) inside a
plain decision callback compiles to one ordered-fold call with a pinned helper.
The callback and helper callback never execute during extraction. Policy records
are closed literal data; item and state schemas derive from the helper's declared
closed schemas. Existing top-level-const sequencing, dependency pinning, compiler
budgets, and Rust fold admission still apply. No raw JDM/unsafeZen is required.
Type mismatches and nonliteral/extra policy inputs refuse compilation; unsupported
bounds, key kinds or helper contracts refuse Rust admission. This compiler adapter
adds no independent execution semantics or per-application solver statements.
"#,
            evidence: &[
                "crates/norn-authoring/src/compiler/def_decision_cb.rs",
                "tools/norn-ts/test/authoring-sdk.test.ts",
                "crates/norn-expr/src/decision/admit.rs",
            ],
            section: Some("engine-proofs"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-AUTHORING-LINEAGE",
            description: r#"Typed array.concat(array) appends one array without
flattening its elements, lowering to existing one-level flatten([left, right]).
Both operands must be arrays with compatible item schemas. This permits declared
allocation lineage to accumulate without a new runtime operator. String/scalar
concat and additional arguments remain outside this authoring form.
"#,
            evidence: &[
                "crates/norn-authoring/src/compiler/expr.rs",
                "crates/norn-authoring/src/compiler/expr_type.rs",
                "tools/norn-ts/test/authoring-sdk.test.ts",
                "tools/norn-ts/fixtures/decisions/ordered-fold.source.ts",
                "crates/norn-expr/tests/fixtures/decision/typed-ordered-fold.json",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("engine-proofs"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-AUTHORING-CORRESPONDENCE",
            description: r#"Rust conformance consumes compiler-generated
RuleIR goldens; TypeScript tests compare those goldens with fresh extraction.
The evaluator tests never spawn a compiler or acquire a process capability.
"#,
            evidence: &[
                "tools/norn-ts/test/authoring-sdk.test.ts",
                "crates/norn-expr/tests/fixtures/decision/typed-ordered-fold.json",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("engine-proofs"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-OPERANDS",
            description: r#"Collection items and initial state must satisfy the helper's
closed contracts during compilation, including through const aliases. Structural
extra fields, missing required fields and incompatible nested schemas refuse
with NORN-FLOW-TYPE. Literal empty arrays receive the declared item schema;
integer inputs may widen to number, and string enums may narrow. Runtime schema
checks remain mandatory for actual values and untrusted artifacts.
"#,
            evidence: &[
                "crates/norn-authoring/src/compiler/def_decision_cb.rs",
                "tools/norn-ts/test/authoring-sdk.test.ts",
                "crates/norn-expr/src/schema.rs",
            ],
            section: Some("engine-proofs"),
            params: Map(&[("compile_diagnostic", Param::Str("NORN-FLOW-TYPE"))]),
        },
        Clause {
            id: "FOLD-CP3",
            description: r#"The CP3 source specializes the existing stock Holding (core.Resource) and
declares normalization, original-cost allocation
and funded conversion helpers. One pure plan applies them in order: sell,
normalize the separate scrap exchange, fund WIP from retained and newly received
holdings, then allocate output, explicit loss and non-fine byproduct. Quantities
are grams, purity per-mille, values USD; exact scale-6 refuse arithmetic is declared.
The opening snapshot retains the inherited Resource fields, separate gram unit
and valuation currency, plus the measured/book fields of the declared subtype.
Its projection into allocation items is written in the same Norn decision.
Source IDs and residual allocations remain data. Initial accumulators derive
from declared zeroes and prior fold results, not caller-supplied partial state.

The compiled TypeScript declarations execute in the generic Rust evaluator:
20 g sale costs 200 and retains 80/800; 25 g at 800 per-mille contributes 20/180;
funding is 100 fine g, 105 gross g and 980; output 99.2/972.16 plus loss 0.8/7.84
and non-fine byproduct 5/0 exhausts all three balances. Reordered output enumeration
produces the same plan. Loss ratio 0.008 exceeds 0.005; exactly 0.005 does not.
The ratio is computed inside the declared exact fold profile; an inexact 1/3
ratio refuses instead of using ordinary unprofiled division. Holding quantities
are checked against their declared gross mass and purity within that profile.

These are pure allocation fixtures. complete and needs_approval are derived
data for the admitted action/law bridge, not authorization or approval evidence.
Missing loss or invalid purity cannot qualify a complete plan; unit/currency
mismatches and unsupported exact arithmetic refuse evaluation. There are no fact
or timer effects. The integrator still owns two independent assays, pinned scope,
settings/approval versions, complete partition fences, actual reservations,
balanced economic effects and atomic posting. No full CP3 runtime or application
proof claim follows from allocation conformance alone.
"#,
            evidence: &[
                "tools/norn-ts/fixtures/jewelry/cp3-folds.source.ts",
                "tools/norn-ts/test/authoring-sdk.test.ts",
                "crates/norn-expr/tests/fixtures/decision/jewelry-folds.json",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("cp3"),
            params: Map(&[
                (
                    "aliases",
                    Param::Strs(&["JEWEL-SELL", "JEWEL-SCRAP", "JEWEL-FUND", "JEWEL-MELT"]),
                ),
                ("quantity_unit", Param::Str("g")),
                ("purity_divisor", Param::Int(1000)),
                ("value_currency", Param::Str("USD")),
                ("scale", Param::Int(6)),
                ("rounding", Param::Str("refuse")),
                (
                    "loss_ratio_threshold",
                    Param::Ratio {
                        numerator: 5,
                        denominator: 1000,
                    },
                ),
            ]),
        },
    ],
    invariants: &[
        Clause {
            id: "FOLD-NO-PARTIAL",
            description: r#"Any schema, order, arithmetic, fuel or bound failure produces no
result and no decision effects. Successful results feed the existing list-valued
RuleIR {facts, commands, timers}. No writes occur during a fold. Solver statement
generation must use this same transition relation and include every refusal
branch, bounds, rounding mode, declaration digest and semantics version.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("transition"),
            params: Map(&[
                ("writes_during_fold", Param::Bool(false)),
                (
                    "effect_fields",
                    Param::Strs(&["facts", "commands", "timers"]),
                ),
            ]),
        },
        Clause {
            id: "FOLD-NUMERIC-CLOSURE",
            description: r#"The scaled VM permits the four arithmetic operators,
negation, comparisons, conditional/list/record construction and the non-arithmetic
len/flatten functions. String-to-string conversion supports compiler-generated
record keys; conversion of numbers or other values is refused. Other numeric functions, methods, modulo and power
refuse rather than escape the declared arithmetic. This policy shares the caller's
fuel counter; it never changes another clone's arithmetic policy. The evaluator
must validate numeric input/output leaves as well as numeric literal operands.
scaled unit correspondence covers exact results, both midpoint signs,
negative divisors, inexact refusal, zero division, scale and overflow boundaries,
and VM dispatch with shared fuel. The scaled policy is scoped to this fold and its helper closure.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/scaled.rs",
                "vendor/zen/core/expression/src/vm/vm.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("scaled-vm"),
            params: Map(&[
                ("arithmetic_operators", Param::Strs(&["+", "-", "*", "/"])),
                ("functions", Param::Strs(&["len", "flatten"])),
            ]),
        },
        Clause {
            id: "FOLD-REFUSALS",
            description: r#"Duplicate canonical identity, missing/null keys, excessive input
or canonical state, exhausted shared fuel, malformed helper contracts, a late
step schema failure, zero division and unsupported numeric functions return no
decision. Later success cannot refund or conceal an exhausted meter. Named
correspondence tests exercise these boundaries after earlier successful steps.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/fold.rs",
                "crates/norn-expr/src/decision/step.rs",
                "vendor/zen/core/expression/src/scaled.rs",
                "crates/norn-expr/tests/decision/evaluate.rs",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-NAMESPACE",
            description: r#"Effective fold owner/node identities must be unambiguous across
the reachable closure; an internal-plan collision refuses before evaluation.
"#,
            evidence: &[
                "crates/norn-expr/src/decision/admit.rs",
                "crates/norn-expr/src/decision/step.rs",
                "crates/norn-expr/src/decision/fold.rs",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-VM-BOUNDARY",
            description: r#"A profiled VM checks numeric leaves in its base scope, locals
and complete result, including identity/negation and nested records/lists. The
iterative walk charges nodes and pending children before allocating traversal
work. No caller can attach a profile and pass excess-precision values through.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/vm/vm.rs",
                "vendor/zen/core/expression/src/scaled.rs",
            ],
            section: Some("execution"),
            params: Map(&[]),
        },
        Clause {
            id: "FOLD-METER-EXACT",
            description: r#"Within the ordered evaluator's sequential charge stream, a
charge is accepted exactly when the mathematical total fits both u64 and the
declared limit. A refusal preserves the accepted total and is sticky across
clones, including local arithmetic-policy clones. Concurrent calls to the public
meter are outside this profile and its exact-charge guarantee; callers sharing
a meter outside the ordered evaluator must serialize those calls.

The inline Verus contracts prove the sequential charge transition (charge_step)
and the two-charge mathematical budget and sticky-refusal theorem over all u64
values. Boundary unit tests exercise the shared atomic Meter.
The Lean quotient and scaled proofs cover the unbounded production
scaled-arithmetic and rounding core extracted by Aeneas. The production
arithmetic tests include exhaustive i8 × i8 rounding, binary arithmetic and
rescale cases, along with boundary cases.
Concurrent atomic interleavings remain unqualified.
No application law or generated-obligation qualification is inferred from these
engine proofs. Results must be recorded against the exact engine source head.

The full-width meter witness first accepts u64::MAX exactly, then refuses an
additional unit and every later charge. The diagnostic total saturates at
u64::MAX when the rejected mathematical total is wider; accepted fuel never wraps.
"#,
            evidence: &[
                "vendor/zen/core/expression/src/meter_core.rs",
                "vendor/zen/core/expression/src/meter.rs",
                "vendor/zen/core/expression/src/scaled.rs",
                "verification/exact-arith-v1/QuotientProof.lean",
                "verification/exact-arith-v1/ScaledProof.lean",
            ],
            section: Some("engine-proofs"),
            params: Map(&[
                ("counter_bits", Param::Int(64)),
                ("concurrent_guarantee", Param::Bool(false)),
            ]),
        },
    ],
};
