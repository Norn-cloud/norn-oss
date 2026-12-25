# norn-checker

Portable Ring-0 admission for v2 typed IR (`norn-core`, `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), including artifact, ontology, policy, and execution checks. See the [Rust API](src/lib.rs), [published diagnostic codes](conformance/diagnostics/mod.rs) and [runnable status checks](../norn-skeleton-guard/src/release.rs).

## Verification stack

- **Ring-0 Rust provers and certificates** include an in-process linear solver and certificate checks via [`norn-cert`](../norn-cert/README.md) on the `certify_infeasible` path.
- **Native Ring-0 Datalog:** stratified relational analysis via [`norn-datalog`](../norn-datalog/README.md).
- **Bounded model checking & formal proofs:** v2 domain claims, lifecycles, and invariants checked via [`norn-mc`](../norn-mc/README.md) alongside Spock specs and Verus proofs.
