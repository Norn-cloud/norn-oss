# Engine assurance

A release claim concerns a feature exercised through a particular entry point on a particular host, as observed by a particular party. Each row inherits the feature's role and preconditions, the host assumptions, its transitive layer dependencies and the common obligations in the report. An implementation with no successful execution leaves the positive witness and eligibility obligations open.

The inventory comes from [feature contracts](contracts.toml) reviewed against the source inventory. The gate expands each supported entry and host across six observers. For example, the search query route runs on the cell and hosted profiles, producing twelve rows. One row can cover arbitrary histories, and several rows can share the same missing proof. These counts describe the inventory. They measure neither test executions nor the fraction of engineering work finished.

## Running the checks

Use the gate built from the same checkout.

```sh
norn-gate check --only engine-assurance --base main --no-cargo --no-proofs
norn-gate assurance --base main --json
norn-gate assurance --entry 'POST /v2/search/query' --profile hosted --observer revoked
norn-gate assurance --base main --verus --spock --cold --json
verification/assurance/check.sh
norn-gate assurance --base main --verus --spock --cold --require-complete
```

The first two commands check structure. The third shows the requirements and gaps for a hosted search after revocation. Add `--json` for the exact entry, assumptions, source locations and candidate proof units. A unit appears because its domain is a dependency. Its relevance to a particular execution remains open. The fourth command executes the registered proof runners. The fifth checks the [composition model](../assurance/README.md). The last command requires end-to-end closure and currently fails. Normal CI requires structural consistency, the model checks and the existing implementation and protocol checks. A successful CI run still leaves the full release claim open.

The gate records the Git revision, source tree, digest including changed paths and contents, toolchain, proof inputs, host assumptions and unresolved dependencies. Changes during a replay invalidate the run. Use a clean checkout and a comparison base that predates the change. Without a base, the inventory can check current consistency but cannot detect a promise removed from both inputs. CI checks the base revision, the tested commit and a clean source tree. Proof artifacts are scoped to that workflow run and commit. The reporting command accepts no imported success flag.

## Changing a domain

The longest matching prefix in [interfaces.toml](interfaces.toml) assigns a file to a domain. Changing a pinned Rust statement rechecks its domain and adjacent handoffs. A missing prior registry requires full review. Duplicate entries, ambiguous ownership and removed pins fail the comparison. A private helper edit in `crates/norn-cell/src/history.rs` can stay within durable storage when its Rust interface, imports and contracts are unchanged. The gate compares parsed Rust declarations on both sides of the diff. Until implementation correspondence is checked, an exported body change, including restricted visibility, a trait implementation or an externally linked symbol, brings the direct handoffs into review. A changed signature, a changed import, a new or deleted source, a parse failure or an owned non-Rust change brings the domain's direct handoffs and their endpoints into review. A change to a particular handoff rechecks both parties and recomposes the features that use it. For example, `durable->authority` requires the storage domain to carry classification evidence across recovery. Removing a previously promised term is an assurance regression.

The proof bindings in [interfaces.toml](interfaces.toml) name a domain or a specific handoff. A change to an indented theorem proof in [Booking.lean](../assurance/Booking.lean) affects commit alone. A similar edit to [StorageLink.lean](../assurance/StorageLink.lean) reaches both the storage-to-authority and authority-to-delivery proofs. Each endpoint includes that input in its implementation key. Changing a theorem statement or a definition brings the adjacent handoffs back into review. The classifier recognizes tactic bodies under top-level theorem declarations ending in `:= by`. Unsupported edits receive the wider review. CI independently reconstructs these sets, checks the Lean module keys through the import graph, and refuses a removed binding.

Refreshing evidence and composing a feature are separate operations. Each feature has a digest over its declared behavior, profiles, observers and the implementation and contract keys of its required domains. A private edit refreshes the evidence for every dependent feature. The composition itself can stay unchanged when the public obligations and handoffs stay fixed. A digest identifies the inputs to check and grants no proof credit.

Run the impact check against the merge base. Any changed production input with no owner or proof binding triggers a full review. Changes to the five promises, shared profiles, observers or mediation also trigger a full review. If the comparison commit lacks the earlier manifests, the gate requires the full graph. If no base is supplied, there is no change comparison, so the inventory cannot detect a promise removed from both inputs. Add a path owner, proof binding, or handoff only after checking that it matches the real code. The impact plan is structural guidance. CI still runs its required checks and report composition on the exact commit. No impact result skips a proof job.

The graph describes reviewed contracts. The Rust comparison cannot infer all cross-domain behavior from signatures. The gate also tracks explicit paths through `crate`, `self`, `super` and `norn_*` in function bodies, including private helpers. A change to arguments, dynamic dispatch or a macro expansion can change behavior while leaving those paths intact. A domain must still establish its contract and every open handoff needs semantic correspondence.

## How to read the evidence

| Evidence | What it establishes |
| --- | --- |
| Structural | A reviewed entry has a source declaration, a layer has registered units, or a call site names a contracted function. |
| Exhaustive finite | The lifecycle graph was traversed from every declared initial state. The checker replayed edge identifiers, positive-length closure and the complement of the reachable states. |
| Checked proof | A fresh prover run discharged the stated theorem in its module or model, under its assumptions. |
| Cached verdict | The proof runner found a matching prior result. Request cold replay for fresh evidence. |
| Runtime enforced | The engine executes a check, such as a snapshot or classification check, before returning an observation. |
| Sampled | A trace, test case, property run or script exercised particular executions. |
| Unknown | Correspondence, assumptions, a required law or the observable journey remains unresolved. |

The CI assessment reports complete journeys and complete handoffs separately in `progress`. It also distinguishes freshly checked Rust modules, executable postconditions, named proof statements, cached verdicts and sampled faults. None of these counts is a proxy for the portion of the engine proved. For the individual checks in `partial_handoff_checks`, each required harness function needs its own successful Verus query. Its input files have to match the contracts of both domains. The report lists facts supplied by the caller and the code paths still to prove. A passing harness cannot establish those facts for an actual request.

CI joins the implementation, Lean, Verus and Spock records to one revision. It recomputes each proof key from the registered check, file contents and tool fingerprint, checks the aggregate and recalculates the domain plan from the comparison commit and the Rust boundary findings. A passing replay therefore shows that the listed evidence matches that revision. It does not upgrade an open correspondence or handoff to a proof.

[Named Rust obligations](../../crates/norn-skeleton-guard/verus-obligations.json) pin each executable postcondition and the statements of selected proof functions. Every theorem cited in the [product registry](../../registry/features) needs a pinned statement. Admission requires a successful full-module result and a unique successful query for each pin in the [pinned Verus output](https://github.com/verus-lang/verus/blob/1ce6a59/source/rust_verify/src/main.rs). Each query must identify the expected function in the expected module and mode. The report lists each product theorem with its stated limits and keeps whole-feature correspondence open. The cache key includes the normalized contracts, module inputs, verifier settings and verifier result checker. An unrelated lemma cannot substitute for a missing function. A reviewer still needs to check that the postcondition and the definitions it calls express the intended property. Deliberate implementation faults exercise selected contract boundaries.

The checker binds the feature report to the accepted or refused receipt and the candidate and base references. The artifact inventory names layer obligations for every recognized artifact kind. The compact CLI and Studio show counts and gaps. A declared graph path does not establish that an input satisfies guards, that an eligible principal has a grant or that the client can retrieve the effect. The report keeps all three questions open. A missing, refused or rejected certificate supplies no successful path.

A law sidecar names the reported evidence kind separately from proof credit. A local grade requires a unique current law and a digest matching its artifact. This checks identity only. A caller can still report an unauthenticated theorem, so every local grade carries `meetsProofPolicy: false`. There is no public constructor for an end-to-end grade. A digest over a sidecar identifies its bytes and cannot attest to their truth.

## Keeping the inventory independent

Review [contracts.toml](contracts.toml) against the product requirement before changing an interface. Entries bind HTTP method, template, authorization class and effect, command paths, MCP operations, generated SDK operations, browser exports, actor callbacks and screen sources. The guard checks both directions, validates transitive prerequisites and rejects a removed role, observer, feature, law or proof binding against the base. The primary and legacy clients must each match their own OpenAPI by method, route and operation identifier. Only the primary set populates current SDK rows. The legacy operation map and commit semantics have their own comparison to the base revision. Operations shared by both clients still need evidence for each transport. A typed V2 action dispatched through the client transport can have a route without a generated operation. A missing route or client correspondence remains open.

A new recognized Rust effect requires a distinct mediation entry. The entry names the actual source function, call, layer law and directly invoked contracted function in a registered Verus module. The guard checks that the binding resolves and the site is unique. This is a syntactic check. It cannot establish that the call dominates the effect, that the return value is used correctly or that a callee enforces its advertised semantics. A renamed or ambiguous site requires review. Only production Rust syntax in the module scan is inspected. Indirect calls, generated code, macro bodies, arbitrary external libraries and target-specific linking still need correspondence evidence.

## Hosted startup

The source evidence includes the [foundation selector](../../crates/norn-api/foundation.rs), both bundle builders, the registry catalog and the selected artifact directories and files. The hosted profile assumes a pinned bundle and the configured tenant environments. Opening an actor can install artifacts, initialize durable receipt state and advance the clock before the first action. These inputs affect what can run. Exact correspondence to the bytes embedded in each released binary and the state established at startup remains open.

## Durable reads

Format 9 records a snapshot for each new fact version, including an explicit zero-slot snapshot. Upgrading a compatible format 8 cell records its current commit sequence in the same schema transaction. Only facts at or below that cutoff with a matching fact version and no marking slots can use the legacy sparse representation. Historical export records retain their original format and hash. Writers emit format 9 after upgrade. Keep a format 8 backup before upgrading a store that may need an older reader.

The [provider registry](providers.py) names the producers and consumers of each assumption in the grid and search compositions. The report lists them under `open_providers`. A missing producer, an unrelated model function or a claim that the provider is already proved fails the check. These are structural checks. A solver proof that classifies every supplied row correctly still cannot establish that the database returned the right rows or that the caller supplied the right grants.

Point and batch readers compare the requested world, concrete type, ID and revision to the fact and marking header. They reject duplicate slots and check each slot against the requested key and interned subject. Batches compare the live record and scope, including on point fallback. The SQL budget charges all returned columns. The fact commitment is recorded before computed marking propagation inside the write transaction. Comparing metadata does not establish that the snapshot payload or its classifications are correct.

When a marking changes, its slot contributes one to the count if it has any labels. Removing one of several labels leaves that count unchanged. Removing the last removes the slot. The [update contract](../../crates/norn-cell/src/marking_evidence.rs) rejects inconsistent revisions, impossible counts and overflow. For any complete sparse snapshot, the new count is the unique nonnegative count accepted by the reader after that edit. This assumes one slot per property and an atomic edit to the intended snapshot. The SQL, label derivation and crash behavior still need correspondence evidence.

The cell reader attaches classification and quarantine evidence to the exact borrowed record before batch concatenation or fallback. The API requests occurrence authority for that record. Its row join requires matching type, ID, scope and nonzero revision for each pair and rejects different lengths. The output contract preserves the ordered authorized projection for an arbitrary number of inputs. The grant computation, SQL decoding, observation definitions and empty-catalog policy remain producer obligations.

Point reads, pages, indexed and residual grids, view inputs and explicit reveals share the row decision. The [typed disclosure](../../crates/norn-api/src/privacy/row_visibility.rs) returns absence, a quarantine marker, a withheld identity or a projection with current evidence. A withheld identity consists of the object type, ID and scope. Its type has no place for a version, values, masking metadata or markings. The sequence theorem compares histories after skipping omitted records, including histories of different lengths. It preserves the order of permitted identities, quarantine markers and projected payloads. The production collector consumes the reversed candidate stack in forward order. Its contract ties the entire returned vector to the history theorem. A projection still runs the field mask. The SQL result, assignment of inputs to candidates, masking and final wire encoding remain separate obligations. Explicit reveals require current permission and a durable receipt, including on retries. The claim assumes the host correctly pins the revision, supplies the current authority and protects the database and metadata. Coordinated corruption, rollback, raw media observers, purging old client state and all timing channels remain open.

Search follows the same distinction between access levels. Full-field access can use the engine's supported ranking modes. Partial-field access in the shared corpus is limited to exact trigram matches over authorized fields, with hidden fields excluded from filters and ranking. The hosted text path checks the current row identity, revision and grant before requesting its stored document. Each grant carries the segment position and document ID used for lookup. The [field check](../../crates/norn-cell/src/search/visibility_core.rs) requires an exact match for every visible indexed text or filter value and at least one visible text field. A hidden predicate refuses the candidate. A previously authorized document loses its cached grant before reevaluation.

The [search composition](marking_to_search.rs) joins row disclosure to the executable field and document decisions. It models field names, value equality and permission checks as supplied facts. The map traversal that produces those facts, the index, scoring, shared storage blocks, corruption, errors and timing still require separate evidence.

Hosted governed vector and vector-hybrid requests are refused while the indexed embedding cannot be tied to authorized source fields and versions. Raw trusted vector search remains available outside that governed path. A subscription reconnect gets a fresh grant and invalidates queued or cached SDK snapshots for the old subscription. A client can retain information it already received.

## Capacity decisions

The [membership check](../../crates/norn-checker/src/decision/frontier_core.rs) considers every scored, feasible alternative in the submission. A competitor must be at least as good in all five coordinates and strictly better in at least one to remove another entry. Lower cost, fewer changes, less uncovered demand, smaller worst shortfall and greater path coverage are preferred. Ties keep their individual indices. The contract handles arbitrary slice lengths. The request validator admits at most 256 plans. A different set of submitted plans can change the result.

The checker-to-planner binding is structural. Estimation, feasibility, score arithmetic, snapshot binding, authorization and application are separate obligations. An input digest by itself provides no optimality evidence. A global optimum would also need a checked bound or an exhaustive argument over every allowed plan.

## Closure

Each layer records its remaining correspondence obligation. The current report leaves each whole journey unknown, including journeys with passing local proofs. Closing one requires an independently checked mapping from the deployed implementation to the model for its inputs, observations, steps and failures. Composition has to include adapters, other features sharing state, scheduler assumptions, external providers and the release configuration. An unmapped target cannot inherit another host's result.
