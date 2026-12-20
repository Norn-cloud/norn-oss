# Composition and observation meta-core

The engine, SDK, CLI and evidence reader work without Lean. Rebuilding the Lean meta-core proofs needs the [pinned Lean toolchain](../kernel-l1/lean-toolchain) and Python. CI checks the Linux distribution by SHA-256. Prepare the library sources once in a new directory outside the checkout, then run the checks with that directory. Only the preparation step uses the network.

```sh
proof_dir="$(mktemp -d)/assurance-libs"
python3 -B verification/assurance/libraries.py prepare "$proof_dir"
verification/assurance/check.sh "$proof_dir"
```

[The lock](libraries.py) pins CSLib and its transitive package graph for Lean 4.34.1. CI builds the imported CSLib simulation module from its pinned sources, using the official Mathlib cache for prerequisites only. The checker verifies each source revision, rebuilds Norn's 10-file Lean meta-core in a temporary directory, replays the imported declarations and the local audit with `leanchecker --fresh Audit`, and checks the axioms for every declared theorem. [The probe](ProofUses.lean) inspects compiled terms for each [registered dependency](upstream.py). It checks the defining modules and distinguishes theorems from definitions. A name in a statement alone cannot count. Two deliberately unused imports must stay absent from the corresponding proof terms. This checks references and their provenance. It cannot establish that the proof would be impossible without that reference.

## Frozen 10-file Lean meta-core

Hand-written Lean feature models have been retired in favor of direct Verus proofs over Rust implementation code and Spock protocol models. This directory keeps only the frozen 10-file Lean meta-core plus [Audit.lean](Audit.lean) and [ProofUses.lean](ProofUses.lean):

- [Semantics.lean](Semantics.lean) — reachability, deterministic machines, histories, refinement, and weak fairness.
- [Interfaces.lean](Interfaces.lean) — guarded interfaces, `Implements`, legal input histories, and `Compatible` coupling.
- [Domains.lean](Domains.lean) — history preservation, domain composition (`connect_domains`), and private implementation replacement (`replace_private_implementation`).
- [Adaptive.lean](Adaptive.lean) — adaptive response-driven client execution and replacement (`adaptive_implementation_replacement`).
- [Specification.lean](Specification.lean) — the five engine promises (`AdmissionSoundness`, `ExecutionRefinement`, `ObserverNoninterference`, `FeatureCompleteness` with job-bound `Succeeds.finish`, and `AcceptedProgress` with `Pending` work separated from already-finished work).
- [Rules.lean](Rules.lean) — local proof obligations (`Rules`) sufficient to derive each engine promise.
- [Trace.lean](Trace.lean) — correspondence between Norn machines and CSLib labelled transition system simulations, including the input-only counterexample.
- [Assurance.lean](Assurance.lean) — generic invariant, reachability, noninterference, rank-descent, weak-fairness, abstract storage, disclosure, and control theorems.
- [Composition.lean](Composition.lean) — derives all five engine promises (`compose_engine`) from `Rules`.
- [Counterexamples.lean](Counterexamples.lean) — self-contained minimal `Engine` with injective `publicInput` on `Action`, a joint satisfiability proof (`base_guarantees`), and six counterexamples violating each individual promise and pending-work non-vacuity.

| Contract | Reused definition or theorem | Application |
| --- | --- | --- |
| Paired observations and refinement | [CSLib simulation composition and trace matching](https://github.com/leanprover/cslib/blob/7c8f6c0f67015df29b152fdcffaf7850db2e9185/Cslib/Foundations/Semantics/LTS/Simulation.lean#L87-L127) | A trace label includes both the input and the observed output. [Trace.lean](Trace.lean) proves correspondence with Norn histories and final states. |
| Positive reachability | [Relation.TransGen](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Core.lean) and transitivity | Compose admission with a nonempty success path. A closed forward set disjoint from success refutes such a path. |
| Affine consumption | [List.Nodup and List.nodup_cons](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Pairwise.lean) | Inserting a previously unused right preserves uniqueness. Replaying a recorded right leaves the log unchanged. |
| Progress | [measure and WellFounded.induction](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/WF.lean) | An outstanding job whose natural-valued rank strictly decreases reaches a terminal event. A separate theorem covers weak fairness for continuously enabled work. |
| Observations | [List.filterMap_append](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Lemmas.lean) | Inserting a hidden document preserves the entire authorized result sequence, including order and count. |

## Scope of the meta-core

The deterministic machine theorem composes simulations and transfers an abstract two-run observation invariant to finite implementation histories with the same public input sequence. The model exposes each output and requires every concrete step to match. It has no silent stuttering, nondeterministic scheduler, distributional semantics or timing model. A separate release predicate binds the request, purpose, recipient, world, authority epoch, row and version.

The abstract storage theorems in [Assurance.lean](Assurance.lean) assume a single durable publication step. They do not discharge SQLite transaction isolation, WAL behavior, fencing, encryption, power-loss semantics or physical erasure. The [engine report](../engine/README.md) keeps those obligations visible.
