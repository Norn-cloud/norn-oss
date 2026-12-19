# Composition and observation proofs

Run `verification/assurance/check.sh` from a checkout with the version in [lean-toolchain](../kernel-l1/lean-toolchain). CI pins the Linux distribution by SHA-256. The runner builds in a temporary directory, checks the statements in [Audit.lean](Audit.lean) and audits the dependencies of every named theorem. It rejects missing declarations, warnings, proof holes and dependencies outside the standard Lean foundations. Its JSON output includes the input fixture digest and each theorem's reported axioms.

[Assurance.lean](Assurance.lean) uses Lean 4.34.1 and its standard library under the [upstream license](https://github.com/leanprover/lean4/blob/v4.34.1/LICENSE).

| Contract | Reused definition or theorem | Application |
| --- | --- | --- |
| Positive reachability | [Relation.TransGen](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Core.lean) and transitivity | Compose admission with a nonempty success path. A closed forward set disjoint from success refutes such a path. |
| Affine consumption | [List.Nodup and List.nodup_cons](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Pairwise.lean) | Inserting a previously unused right preserves uniqueness. Replaying a recorded right leaves the log unchanged. |
| Progress | [WellFounded.induction and Nat.lt_wfRel](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/WF.lean) | An outstanding job whose natural-valued rank strictly decreases reaches a terminal event. A separate theorem covers weak fairness for continuously enabled work. |
| Observations | [List.filterMap_append](https://github.com/leanprover/lean4/blob/v4.34.1/src/Init/Data/List/Lemmas.lean) | Inserting a hidden document preserves the entire authorized result sequence, including order and count. |

## From a declared path to an authorized outcome

[RankBridge.lean](RankBridge.lean) connects the local rank checks to positive reachability and shortest witnesses. For a graph with complete incoming edges, every edge from an initial state contributes distance zero at its source, even on cycles. Each positive rank needs a predecessor exactly one step closer. The upper bound on every incoming edge rules out skipped shorter paths. The [shipped validator](../../crates/norn-checker/src/feature_reachability/rank_core.rs) has a separate executable contract. Building its inputs from the admitted artifact is still a structural check.

[inputs.py](inputs.py) reads the [treasury fixture](../../crates/norn-checker/tests/fixtures/v2/treasury.json). The graph has a two-step path from open to counting to closed. [Reachability.lean](Reachability.lean) and [Shortest.lean](Shortest.lean) state what any valid certificate establishes about a graph. Their premises include predecessor, closure and distance checks. The Rust checker and the extraction of the graph still need implementation correspondence.

The fixture intentionally has **no declassification grant**. [The checker regression](../../crates/norn-checker/tests/v2_extension.rs) distinguishes reveal from declassification. [treasury.py](treasury.py) checks the structure of both action programs, scope, markings, writes, refusals and policy. It extracts the scale-two amount and minor difference limits, phases and release identifier. Nine input mutations must be rejected for the named reason. This specialized extraction is trusted.

[CashShift.lean](CashShift.lean) models one shift with a fixed cashier, an independent reference transition and an atomic journal. The authorized case adds [a test-only policy rule](treasury-release.json) and a matching actor grant. A missing grant denies the modeled request. The [runtime cases](../../crates/norn-api/tests/v2_actions.rs) use a copy of the input policy in memory, real kernel actions and a SQLite cell. They sample refusals, exact counts, both signs of the difference and values at and beyond the release threshold.

[CashProof.lean](CashProof.lean) instantiates all five [promises](../engine/PROMISES.md) for the authorized model. The step proof covers arbitrary command histories, including retries, recovery of committed state and at-most-once recording. [CashFlow.lean](CashFlow.lean) compares different balances with the same public commands and authorized band releases. An exact band reveals the balance to the cashier. [CashWork.lean](CashWork.lean) gives each eligible amount a successful path, assumes a single-step call and uses weak fairness for abstract receipt delivery. Physical storage, runtime termination, real principals, input extraction and client delivery remain separate obligations. [The mutation checks](cash_controls.py) require a proof failure at the named theorem for a widened band, an accepted major difference, a dropped journal entry or a raw balance release.

[Counterexamples.lean](Counterexamples.lean) changes one behavior at a time in this same model. Each global law must reject its corresponding defect. The execution example acknowledges a write without persisting it and a later read exposes the loss. The progress example processes every delivery attempt but never records completion, even under a fair schedule. These checks protect the meaning of the claims. They cannot establish that the chosen product requirements are sufficient.

## Which submitted plans survive

[Frontier.lean](Frontier.lean) treats an arbitrary list of scored feasible plans with natural-number coordinates. It proves exact frontier membership, equal treatment of tied plans with different indices, and a stronger witness for every rejected plan. A returned plan must beat it. The descending measure uses total path coverage in the list as an upper bound, so neither the number of submitted plans nor a machine-word limit is needed in the theorem. [The executable check](../../crates/norn-checker/src/decision/frontier_core.rs) works directly with the Rust score fields. The adapter checks are structural. An omitted plan could improve on the entire result.

## What happens to an accepted reservation

[Booking.lean](Booking.lean) starts with one accepted scalar hold. For every history of posts, cancellations, expirations and clock updates, the posted, released and still-held quantities must sum to the original hold. Partial posts and cancellations leave a remainder available. If time reaches the deadline and an enabled expiry runs under weak fairness, the hold eventually reaches a terminal state. An explicit positive hold with a fair schedule witnesses the assumptions.

The [kernel decisions](../../crates/norn-kernel/src/quantity/resolution_core.rs) have separate Verus contracts for the exact deadline, accepting at most one full close and keeping the remainder open. CI tries reopening a closed reservation, accepting a post exactly at expiry and closing a partial hold. The scalar model starts after admission. Multi-leg funding, concurrent transaction isolation, clock delivery, replay and correspondence to that model remain open.

## Disconnect and reauthorization

[Subscription.lean](Subscription.lean) models the cache and undelivered queue of one live path. Every queued item must belong to the currently authorized subscription. Revocation and disconnect discard pending observations. After any history a fresh authorization can still deliver a current frame. Removing only the identifier check lets a delayed frame enter the cache after reauthorization.

[Delivery.lean](Delivery.lean) connects journal replay, current marking and authority checks, and subscription delivery. After a successful server revocation and its observation by the client, an old-epoch query and frames sent before that barrier cannot put values into the cache or pending queue. The two-run result permits different stored values and different delayed frames. It holds across arbitrary further journal commands, lookups, reconnects and disconnects. A separate positive theorem requires a currently visible row to reach the client after installation.

The logical identifier represents both the socket instance and the subscription ID in [the SDK](../../packages/norn-sdk/src/live.ts). The model assumes an observed revocation and an authorized installation. Server notification, transport scheduling, callbacks, resource limits and the correspondence of these identifiers to runtime data remain open. A recipient can retain information that has already been delivered.

## Domain replacement and cost

[modules.py](modules.py) builds independent Lean files in parallel. Each module key includes its source, toolchain version and the keys of every imported local module. The final audit must depend on every module. CI checks the affected keys for private changes to reservation, storage, subscription, probe and lifecycle proofs, then replays all modules. Editing the storage proof affects the delivery proof and the final audit. Editing the reservation proof affects only that proof and the final audit.

[Domains.lean](Domains.lean) composes provider guarantees with consumer requirements and transfers observable histories across a private implementation change. [StorageLink.lean](StorageLink.lean) applies that result to a journal and a disclosure decision with a revision check. After a successful revocation, every continuation of publishes, reads and revocations keeps the previous epoch unreadable. A matching grant and marking at a newer revision would otherwise resurrect an old grant. Fresh authority can still publish and read. The implementation and the link must establish their respective premises before the result applies.

[VersionScan.lean](VersionScan.lean) counts host loads through the first different version or host error, or every row on success. Under stable, independently variable responses, an exact adaptive strategy must probe all decisive positions. [The extractor](version_scan.py) checks the kernel loop and its position between claim checking and finalization. This binding is structural. Two paths may share a fact key. A repeated stable key can save a probe, which the model demonstrates. The result gives no elapsed-time or machine-code bound.

## Scope of the models

The deterministic machine theorem composes simulations and transfers an abstract two-run observation invariant to finite implementation histories with the same public input sequence. The model exposes each output and requires every concrete step to match. It has no silent stuttering, nondeterministic scheduler, distributional semantics or timing model. A separate release predicate binds the request, purpose, recipient, world, authority epoch, row and version.

The storage model publishes an indivisible record containing a value, marking, consumed right, receipt and outbox. Recovery drops pending work and retains durable records. These are abstract operations. The proof does not discharge SQLite transaction isolation, WAL behavior, fencing, encryption, power-loss semantics or physical erasure. The [engine report](../engine/README.md) keeps those obligations visible.

Controls include an actual positive path and a fair run, a missing transition system, an impossible initial state, a count leak, a missing index filter, a dropped label, stale and revoked releases, early acknowledgement, duplicate ownership and a lost outbox item. A counterexample establishes a property of the specified mutation. Production regressions also need executable tests and refinement evidence.
