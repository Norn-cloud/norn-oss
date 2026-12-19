# Composition and observation proofs

Run `verification/assurance/check.sh` from a checkout with the version in [lean-toolchain](../kernel-l1/lean-toolchain). CI pins the Linux distribution by SHA-256. The runner builds in a temporary directory, checks the statements in [Audit.lean](Audit.lean) and audits the dependencies of every named theorem. It rejects missing declarations, warnings, proof holes and dependencies outside the standard Lean foundations. Its JSON output includes the input fixture digest and each theorem's reported axioms.

[Assurance.lean](Assurance.lean) uses Lean 4.34.1 and its standard library under the [upstream license](https://github.com/leanprover/lean4/blob/v4.34.1/LICENSE).

| Contract | Reused definition or theorem | Application |
| --- | --- | --- |
| Positive reachability | [Relation.TransGen](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Core.lean) and transitivity | Compose admission with a nonempty success path. A closed forward set disjoint from success refutes such a path. |
| Affine consumption | [List.Nodup and List.nodup_cons](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Pairwise.lean) | Inserting a previously unused right preserves uniqueness. Replaying a recorded right leaves the log unchanged. |
| Progress | [WellFounded.induction and Nat.lt_wfRel](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/WF.lean) | An outstanding job whose natural-valued rank strictly decreases reaches a terminal event. A separate theorem covers weak fairness for continuously enabled work. |
| Observations | [List.filterMap_append](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Lemmas.lean) | Inserting a hidden document preserves the entire authorized result sequence, including order and count. |

[inputs.py](inputs.py) reads the [compiled treasury fixture](../../crates/norn-checker/tests/fixtures/v2/treasury.json) and emits only data declarations for the graph. The proof independently names the two transitions from open to counting to closed. Changes to the action declarations, endpoints or edge names break that binding. The fixture and its extractor are trusted inputs. The proof is about this declared graph. Guard satisfiability, grants and actual execution are separate obligations.

The deterministic machine theorem composes simulations and transfers an abstract two-run observation invariant to finite implementation histories with the same public input sequence. The model exposes each output and requires every concrete step to match. It has no silent stuttering, nondeterministic scheduler, distributional semantics or timing model. A separate release predicate binds the request, purpose, recipient, world, authority epoch, row and version.

The storage model publishes an indivisible record containing a value, marking, consumed right, receipt and outbox. Recovery drops pending work and retains durable records. These are abstract operations. The proof does not discharge SQLite transaction isolation, WAL behavior, fencing, encryption, power-loss semantics or physical erasure. The [engine report](../engine/README.md) keeps those obligations visible.

Controls include an actual positive path and a fair run, a missing transition system, an impossible initial state, a count leak, a missing index filter, a dropped label, stale and revoked releases, early acknowledgement, duplicate ownership and a lost outbox item. A counterexample establishes a property of the specified mutation. Production regressions also need executable tests and refinement evidence.
