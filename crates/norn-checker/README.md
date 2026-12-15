# norn-checker

Portable admission for typed IR, including artifact, ontology, policy and execution checks. See the [Rust API](src/lib.rs), [published diagnostic codes](conformance/diagnostics/mod.rs) and [runnable status checks](../norn-skeleton-guard/src/release.rs).

## Verification stack

- **Ring-0 Rust provers:** exact rational conservation certificates (`obligations::conservation`), transition-frame induction (`obligations::induction`), finite lifecycle soundness (`soundness`, `obligations::lifecycle`), and explicit finite-state checks (`obligations::explicit`, `obligations::prove`).
- **Bounded model checking:** v2 domain claims, lifecycles, and invariants are checked via `norn-mc` / Spock.
- **Legacy Quint retirement:** the legacy `norn-proof-quint` binary, Quint obligation emitter, and `tools/norn-proof-runner` Quint/Veil driver have been retired in favor of `norn-mc` / Spock and Ring-0 Rust provers.
