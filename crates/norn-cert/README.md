# norn-cert

Ring-0 proof-certificate checker. Untrusted solvers emit `norn_ir::v2::proof::Certificate`s; `verify` re-checks one against an explicit `CertGoal` and the `CertBinding` it was issued under, inside a `CertBudget`, with exact `i128` integer arithmetic and no solver dependency. It returns an opaque `VerifiedCertificate` or a fail-closed `CertError`.

- `FarkasLra`: canonical reduced multipliers, non-negative, cancelling every variable column, with a strictly negative constant.
- `FiniteEnumeration`: the case count must equal the goal's domain size.
- `ExternalKernel`: refused in Ring 0.

The binding (goal hash, definition digest, semantics version, arithmetic scale) rejects certificate substitution. Farkas soundness, binding and fail-closed limits are proved in Verus in [src/cert_core.rs](src/cert_core.rs). [src/proof_log.rs](src/proof_log.rs) records proof roots, source hashes, axioms and unstable flags. See the [crate boundary](../norn-skeleton-guard/src/boundaries/registry.rs).
