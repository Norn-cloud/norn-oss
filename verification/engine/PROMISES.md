# Five promises to review

| Law | What must always be true | Deliberate fault the checks must catch |
| --- | --- | --- |
| `admission-soundness` | The checker admits only well-formed programs and every reachable state respects their laws. | Accept a certificate issued for a different program. |
| `execution-refinement` | Every execution agrees with the independent specification, including stored state, refusals, crashes and retries. | Consume a right twice after a lost reply. |
| `information-flow` | An observer learns only what policy permits, including counts, rank, errors, caches and later reads. | Omit a search filter, read with an old grant or drop a marking on disk. |
| `feature-completeness` | Every eligible user can reach the advertised result through the advertised client. | Deny every request or remove the only working client action. |
| `progress` | Every call terminates and accepted work reaches a permitted outcome under the stated scheduling assumptions. | Reuse exhausted fuel, lose an outbox item or starve a runnable job. |

**Review the scope.** Which users, roles and clients are promised access? Can a stranger, former user, operator, storage reader or another tenant tell whether the row exists? Which releases are allowed, for which version, purpose and recipient? Which failures are legal? Which scheduler, storage, network and compiler behavior is trusted? A proof checker cannot decide product intent.

**Minimum for a correctness claim.** Require machine-checked proof of all five promises over unbounded executions of the implementation, composed across all required layers for the exact release and profile. Cover every legal input, every reachable state, arbitrary history length, pairs of histories for information flow, and all fair infinite runs for progress. Require a reachable eligible case, a positive client journey, a real secret variation for protected observers and a fair continuation. A finite subproblem contributes only through a checked lifting theorem that covers the entire claimed domain.

**What CI must show.** Check the exact theorem types, replay the proofs, check correspondence to the current code and executable inputs, and reject each deliberately wrong implementation for the intended reason. A syntax error, prover crash, unrelated theorem, empty premise or missing boundary cannot satisfy a control. Show the first unproved link and remaining assumptions. Keep finite exploration, tests, local proofs and conditional model theorems separately labeled. Changing what is promised requires updating this review page.

**When a domain changes.** A new storage layout must still return classification evidence for the same object, scope and version on every read. Review the [handoffs](interfaces.toml) if that promise changes. Each implementation must fulfill its part before another domain can rely on it. A private reservation proof belongs to commit. A proof about storage and delivery after revocation belongs to both the storage-to-authority and authority-to-delivery handoffs. The [binding list](interfaces.toml) determines which domains must be rechecked.

**Try to break each promise.** The [five faulty engines](../assurance/Counterexamples.lean) admit a malformed program, acknowledge a lost write, reveal a protected balance comparison, remove all client actions or drop delivery under a fair schedule. Each one must be proved to violate the corresponding public promise. Replacing a promise with an always-true condition would make its counterexample impossible to prove.

**Check the revision at commit.** If the decision used revision 7, a staged write that also expects 7 still has to compare against storage. Seeing 8 or failing to read the counter must prevent commit. [The version decision](version_handoff.rs) covers lists of supplied counters. Establishing that the host supplied every relevant key from one snapshot and applied exactly the authorized effects remains open.

**Check reservation conservation and expiry.** [The booking composition](booking_handoff.rs) connects production reservation decisions, deadline admission and signed-leg subtraction to conservation, capacity bounds, open partial resolutions, at-most-one terminal close and weakly fair deadline expiry for a single non-negative scalar hold satisfying `booking_conserved`. Discharging `booking_conserved` from persisted multi-leg rows, concurrent balance fencing, crash recovery and scheduler fairness delivery remain open.

**Check the allowed leak.** The treasury fixture has no band release grant. A [test-only policy](../assurance/treasury-release.json) and matching actor grant let a cashier learn the variance band. An exact match discloses the expected balance to anyone who knows the submitted count. A refusal for a major difference also reveals a comparison. Decide whether those disclosures are acceptable before granting this in an application.

**Ask what is optimal.** The capacity planner compares feasible submitted alternatives on cost, changes, uncovered demand, worst shortfall and path coverage. Equally good options keep their distinct indices. An omitted plan could beat every submitted one. Probe optimality assumes independent responses. Two paths to the same stable key can make a second probe redundant.

**Current scope.** The model depends on explicit step rules. A passing model proof still leaves those rules to be established for the shipped implementation. The implementation controls exercise particular decisions. Whole-engine correspondence remains open.
