# Engine assurance

**Whole-journey proof composition is not implemented.** The report sets `release_composition` to `not-implemented` and keeps each complete journey and handoff `unknown`. A green run checks individual results and the inventory of open requirements. No amount of passing unit proofs, model proofs, wiring checks or samples can promote a row today. A future composition check must bind those results to the same implementation, host, caller and execution across every boundary.

A release claim concerns a feature exercised through a particular entry point on a particular host, as observed by a particular party. Each row inherits the feature's role and preconditions, the host assumptions, its transitive layer dependencies and the common obligations in the report. An implementation with no successful execution leaves the positive witness and eligibility obligations open.

The inventory comes from [feature contracts](contracts.toml) reviewed against the source inventory. The gate expands each supported entry and host across six observers. For example, the search query route runs on the cell and hosted profiles, producing twelve rows. One row can cover arbitrary histories, and several rows can share the same missing proof. These counts describe the inventory. They measure neither test executions nor the fraction of engineering work finished.

## Running the checks

Use the gate built from the same checkout. Only the Lean step requires a [prepared proof library directory](../assurance/README.md).

```sh
norn-gate check --only engine-assurance --base main --no-cargo --no-proofs
norn-gate assurance --base main --json
norn-gate assurance --entry 'POST /v2/search/query' --profile hosted --observer revoked
norn-gate assurance --base main --verus --spock --cold --json
verification/assurance/check.sh "$proof_dir"
norn-gate assurance --base main --verus --spock --cold --require-complete
```

The first two commands check structure. The third shows the requirements and gaps for a hosted search after revocation. Add `--json` for the exact entry, assumptions, source locations and candidate proof units. A unit appears because its domain is a dependency. Its relevance to a particular execution remains open. The fourth command executes the registered proof runners. The fifth checks the [composition model](../assurance/README.md). The last command requires end-to-end closure and currently fails. Normal CI requires structural consistency, the model checks and the existing implementation and protocol checks. A successful CI run still leaves the full release claim open.

The gate records the Git revision, source tree, digest including changed paths and contents, toolchain, proof inputs, host assumptions and unresolved dependencies. Changes during a replay invalidate the run. Use a clean checkout and a comparison base that predates the change. Without a base, the inventory can check current consistency but cannot detect a promise removed from both inputs. CI checks the base revision, the tested commit and a clean source tree. Proof artifacts are scoped to that workflow run and commit. The reporting command accepts no imported success flag.

## Reproduce the report without a prover

CI runs the evidence reader with only Git and Python 3.11 or later on its search path and with Python site packages disabled. To reproduce the report, use a clean checkout of the exact tested commit, including its comparison base in the Git history. For a pull request the tested commit can be a temporary merge commit. Check the artifact digests against the trusted workflow run before extracting them.

Place `engine.json`, `lean.json`, `verus.json`, `spock.json`, `controls.json`, `controls-report.json`, `runtime-controls.json`, `match-runtime-controls.json`, `batch-runtime-controls.json`, `evolution-engine-runtime-controls.json` and `evolution-cli-runtime-controls.json` from the evidence artifacts in one directory outside the checkout. Use the tested revision, base and the report digests from the same run. Pass `proved` or `cached` as `$lean_outcome` (`cached` when the `proofs` job reused a `main` verdict and `proved` when Lean ran fresh, also shown in `LEAN_OUTCOME` on the `engine assurance` combine step). Pass the JSON object shown there as `RUNTIME_OUTCOMES` as `$runtime_outcomes`. It names `proved` or `cached` for each runtime control suite. Compare the output byte for byte with the published `assessment.json`.

```sh
python3 -BS verification/engine/report.py "$evidence" "$revision" "$base" \
  "$verus_sha256" "$spock_sha256" "$controls_sha256" "$runtime_controls_sha256" \
  "$match_runtime_controls_sha256" "$batch_runtime_controls_sha256" \
  "$evolution_engine_runtime_controls_sha256" "$evolution_cli_runtime_controls_sha256" \
  "$controls_report_sha256" "$lean_outcome" "$runtime_outcomes" | cmp - "$evidence/assessment.json"
```

This checks the binding to source, the required evidence and its interpretation. It relies on the provenance of the artifacts. Rechecking the mathematical proofs requires the [pinned proof tools](../assurance/README.md).

## Reusing runtime control reports

Each runtime control suite plants faults in the engine and requires a named test to reject every one. [runtime-faults.json](runtime-faults.json) lists the faults of each suite, the probes that must not compile and the documented examples that must not compile. `scripts/ci/runtime-controls.ts keys` lists every file a suite can read and its digest. `controls.py` builds in a tree that holds only those files, so a suite that needs an unlisted file fails. A pull request reuses a report only from a passing push to `main` that is an ancestor of its base and whose key matches. A changed input, a push to `main` and a manual run execute the suite in full. The assessment counts reused rejections as cached.

To run one suite, write its inputs and pass them.

```sh
bun scripts/ci/runtime-controls.ts keys --root . --os Linux --arch X64 --toolchain 1.100.0 --out-dir "$inputs"
python3 -B verification/engine/controls.py --match-runtime --inputs "$inputs/match-runtime.json"
```

## Changing a domain

The longest matching prefix in [interfaces.toml](interfaces.toml) assigns a file to a domain. Changing a pinned Rust statement rechecks its domain and adjacent handoffs. A missing prior registry requires full review. Duplicate entries, ambiguous ownership and removed pins fail the comparison. A private helper edit in `crates/norn-cell/src/history.rs` can stay within durable storage when its Rust interface, imports and contracts are unchanged. The gate compares parsed Rust declarations on both sides of the diff. Until implementation correspondence is checked, an exported body change, including restricted visibility, a trait implementation or an externally linked symbol, brings the direct handoffs into review. A changed signature, a changed import, a new or deleted source, a parse failure or an owned non-Rust change brings the domain's direct handoffs and their endpoints into review. A change to a particular handoff rechecks both parties and recomposes the features that use it. For example, `durable->authority` requires the storage domain to carry classification evidence across recovery. Removing a previously promised term is an assurance regression.

The proof bindings in [interfaces.toml](interfaces.toml) name a domain or a specific handoff for active Rust proof harnesses. A change to [booking_handoff.rs](booking_handoff.rs) affects commit alone. A change to [marking_to_grid.rs](marking_to_grid.rs) reaches both the storage-to-authority and authority-to-derived handoffs. Each endpoint includes that input in its implementation key. CI independently reconstructs these sets, checks the Lean meta-core module keys through the import graph, and refuses an unreviewed removed binding.

Refreshing evidence and composing a feature are separate operations. Each feature has a digest over its declared behavior, profiles, observers and the implementation and contract keys of its required domains. A private edit refreshes the evidence for every dependent feature. The composition itself can stay unchanged when the public obligations and handoffs stay fixed. A digest identifies the inputs to check and grants no proof credit.

Run the impact check against the merge base. Any changed production input with no owner or proof binding triggers a full review. Changes to the five promises, shared profiles, observers or mediation also trigger a full review. If the comparison commit lacks the earlier manifests, the gate requires the full graph. If no base is supplied, there is no change comparison, so the inventory cannot detect a promise removed from both inputs. Add a path owner, proof binding, or handoff only after checking that it matches the real code. The impact plan is structural guidance. CI still runs its required checks and report composition on the exact commit. No impact result skips a proof job.

The graph describes reviewed contracts. An exported edit to a file used by multiple domains reopens the direct handoffs of each of those domains. A change to a private constant, type or static can change an export, so the comparison keeps those declarations. A change to an ordinary private function can stay local when its tracked dependencies are unchanged. The Rust comparison cannot infer all cross-domain behavior from signatures. The gate also tracks explicit paths through `crate`, `self`, `super` and `norn_*` in function bodies, including private helpers. A change to arguments, dynamic dispatch or a macro expansion can change behavior while leaving those paths intact. A domain must still establish its contract and every open handoff needs semantic correspondence.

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

The CI assessment reports complete journeys and complete handoffs separately in `progress`. It separates freshly checked Rust modules, executable postconditions, named proof statements, Spock protocol models, traces and scripts, cached verdicts and sampled faults. A protocol proof covers its model. A successful trace or script is a sample. The report rejects a trace labeled as a checked proof. None of these counts is a proxy for the portion of the engine proved. For the individual checks in `partial_handoff_checks`, each required harness function needs its own successful Verus query. Its input files have to match the contracts of both domains. The report lists facts supplied by the caller and the code paths still to prove. A passing harness cannot establish those facts for an actual request.

The production caller inventory uses the Rust module tree rooted at each library, the registered executable name and a distinct source file in the same assurance domain. Each declared caller must contain the matching call. The gate follows module and import aliases and direct method calls on typed fields. It excludes test and proof-only items. It reports missing direct callers per function and per module. A function may still run through another helper, a macro or dynamic dispatch. A direct site can be gated by a feature or occur in unreachable code. This is structural evidence only. New implementation proof modules require a caller when compared with the base. Existing isolated contracts keep their local proof results. None receive credit for runtime reachability.

CI joins the implementation, Lean, Verus and Spock records to one revision. It recomputes each proof key from the registered check, file contents and tool fingerprint, checks the aggregate and recalculates the domain plan from the comparison commit and the Rust boundary findings. A passing replay therefore shows that the listed evidence matches that revision. It does not upgrade an open correspondence or handoff to a proof.

[Named Rust obligations](../../crates/norn-skeleton-guard/verus-obligations.json) pin each executable postcondition and the statements of selected proof functions. Each module also pins its normalized specification under `@specification`. The digest retains the definitions behind the postconditions, function signatures, attributes, types and constants. It omits the bodies of contracted Rust functions and recognized proof scripts. Body edits still invalidate replay. Use `norn-gate registry verus-specs` to compare the current digests. Review the actual changed declarations before updating a pin. A changed pin reopens the corresponding domain boundaries. Every theorem cited in the [product registry](../../registry/features) needs a pinned statement. Admission requires a successful full-module result and a unique successful query for each named contract in the [pinned Verus output](https://github.com/verus-lang/verus/blob/1ce6a59/source/rust_verify/src/main.rs). Each query must identify the expected function in the expected module and mode. The report lists each product theorem with its stated limits and keeps whole-feature correspondence open. The cache key includes the normalized contracts, module inputs, verifier settings and verifier result checker. An unrelated lemma cannot substitute for a missing function. A reviewer still needs to check that the postcondition and the definitions it calls express the intended property. Deliberate implementation faults exercise selected contract boundaries.

The checker binds the feature report to the accepted or refused receipt and the candidate and base references. The artifact inventory names layer obligations for every recognized artifact kind. The compact CLI and Studio show counts and gaps. A declared graph path does not establish that an input satisfies guards, that an eligible principal has a grant or that the client can retrieve the effect. The report keeps all three questions open. A missing, refused or rejected certificate supplies no successful path.

A law sidecar names the reported evidence kind separately from proof credit. A local grade requires a unique current law and a digest matching its artifact. This checks identity only. A caller can still report an unauthenticated theorem, so every local grade carries `meetsProofPolicy: false`. There is no public constructor for an end-to-end grade. A digest over a sidecar identifies its bytes and cannot attest to their truth.

## Keeping the inventory independent

Review [contracts.toml](contracts.toml) against the product requirement before changing an interface. Each layer writes its `sources` and `units` as one sorted entry per line, which reduces merge conflicts between separate additions. Entries bind HTTP method, template, authorization class and effect, command paths, MCP operations, generated SDK operations, browser exports, actor callbacks and screen sources. The guard checks both directions, validates transitive prerequisites and rejects a removed role, observer, feature, law or proof binding against the base. The primary and legacy clients must each match their own OpenAPI by method, route and operation identifier. Only the primary set populates current SDK rows. The legacy operation map and commit semantics have their own comparison to the base revision. A failed Git read, or a base revision without one of the required comparison files, is an error instead of a skipped comparison. Moving or adding a required file therefore takes two merges: first add an identical copy at the new path and keep the old one, then, while both are still identical, switch the guard to the new path and delete the old file. Operations shared by both clients still need evidence for each transport. A typed V2 action dispatched through the client transport can have a route without a generated operation. A missing route or client correspondence remains open.

A new recognized Rust effect requires a distinct mediation entry. The entry names the actual source function, call, layer law and directly invoked contracted function in a registered Verus module. The guard checks that the binding resolves and the site is unique. This is a syntactic check. It cannot establish that the call dominates the effect, that the return value is used correctly or that a callee enforces its advertised semantics. A renamed or ambiguous site requires review. Only production Rust syntax in the module scan is inspected. Indirect calls, generated code, macro bodies, arbitrary external libraries and target-specific linking still need correspondence evidence.

## Changing a formal control

The guard compares [formal-controls.json](formal-controls.json) with the base by name. Additions need nothing else.

- A control keeps its name, law and module. It may test another function only when the module no longer declares the old one.
- Its `before` and `after` may change only when the old edit no longer applies to the source. The new edit has to apply and can't repeat another control of that module.
- A handoff or local composition keeps its `path`, `link`, `failure_kind`, queries and query modes. Each fault keeps its query and its target function, even if that function is renamed. Faults follow the same rule for edits, where a new edit can't repeat another fault of its query.
- A control leaves only with its retired module, and a handoff or composition only with its retired path. Removing a control from a module that stays, including by a revert, needs a reviewed change to the guard.

## Changing a runtime fault

The guard compares [runtime-faults.json](runtime-faults.json) with the base by name. Additions need nothing else.

- A fault keeps its name, suite, test and failure text. The last three may change only when the suite's source file is gone.
- Each of its edits stays until it no longer applies to the source. A new edit may name another file. It has to apply, and the changed source can't repeat another fault of the group. An existing fault can't gain an edit.
- A suite keeps its tests and source while the source file exists. Its Cargo arguments may change.
- A probe keeps its error code, its files and its compiling twin. A file may change only when the old one is gone. The text may follow the code.
- A documented example keeps its file, its error code and the line that identifies it, until the file or the line is gone.
- A fault leaves only when every file it edits is retired, and a probe or example only when its file is.

When code moves but the old file stays, record the move next to `groups`:

```json
"moves": {
  "example": {
    "approval": "#123",
    "reason": "The packed stepper replaced the old one",
    "controls": ["evolution_engine_runtime/example"]
  }
}
```

The record lets the named suites, faults, probes and examples follow the code, only in the change that adds it. Error codes stay, edits have to apply, and nothing can be removed this way. Each named control has to need the record. It can be deleted later but not changed.

The guard can't tell if a changed edit or probe still tests the same thing. An edit that breaks the test itself also makes it fail. A reviewer has to read changed edits, probes and move records.

## Retiring a surface

A route, command, SDK operation, hosted actor callback or proof module leaves together with its code. Name it in [contracts.toml](contracts.toml):

```toml
[retired.example]
approval = "#123"
reason = "Replaced by the example pack"
paths = ["crates/norn-api/src/example.rs"]
features = ["example"]
entries = ["GET /v1/example CellAuthz Reads", "sdk get_example", "cli example"]
units = ["crates/norn-api/src/example.rs"]
```

`approval` is the issue or pull request that approved the removal. `paths` are the deleted files or folders. Name a folder only if nothing new may be put there. A feature needs all its entries in the same record. An operation needs its route and its `sdk` entry in one record, a command needs all its subcommands in one record, and a proof module has to lie in a deleted path. The guard reads the same record for the feature contracts, the command snapshot, the OpenAPI client, the Verus manifest and the pinned postconditions.

- Everything in the record has to exist in the comparison base and be gone now, from the contracts and from the code. A route also counts as still there under another access class or with a renamed parameter.
- The record stays unchanged. It can lose an item only when that item is back, and it can't gain one. A further removal needs its own record. When only a part returns, put it in a new file.
- A caller of a kept proof can go when its file is deleted. Each registered function of a kept proof keeps at least one caller. Naming a file in `paths` therefore approves losing every caller in it.
- "Gone from the code" means the route table, the literal route dispatches, the command list, the client and the hosted actors. A dispatch that still answers a retired route counts, even under a broader route. A new broader route can't take over a retired one, in the same change or later. The guard doesn't find a hand-written path prefix or a path held in a constant, and it can't tell which method answers when a kept route has the same path. Name the file with the handler in `paths` and review it.
- Screens, MCP tools, browser exports and Spock models can't be retired this way.

The guard can't tell if the approval covers the removal. A reviewer has to read it.

## Hosted startup

The source evidence includes the [foundation selector](../../crates/norn-api/foundation.rs), both bundle builders, the registry catalog and the selected artifact directories and files. The hosted profile assumes a pinned bundle and the configured tenant environments. Opening an actor can install artifacts, initialize durable receipt state and advance the clock before the first action. These inputs affect what can run. Exact correspondence to the bytes embedded in each released binary and the state established at startup remains open.

## Durable reads

Format 9 records a snapshot for each new fact version, including an explicit zero-slot snapshot. Upgrading a compatible format 8 cell records its current commit sequence in the same schema transaction. Only facts at or below that cutoff with a matching fact version and no marking slots can use the legacy sparse representation. Historical export records retain their original format and hash. Writers emit format 9 after upgrade. Keep a format 8 backup before upgrading a store that may need an older reader.

The [model proofs](../assurance/README.md) bring in CSLib and Mathlib only during proof checking. The combined report checks the toolchain, source lock, named proof dependencies and negative controls. Reading that evidence requires no proof runtime. The [grid](grid_to_fields.rs), [search](marking_to_search.rs) and [visibility](../../crates/norn-cell/src/search/visibility_core.rs) proofs use Verus standard sequence lemmas about filtering, concatenation and mapping. Norn still defines the predicates that admit a row or a field.

The [provider registry](providers.py) names the producers and consumers of each assumption in the source version, grid and search compositions. The report lists them under `open_providers`. The Rust syntax index distinguishes methods by owner and excludes test declarations, strings and functions nested inside another body. A producer must resolve exactly once. Substituting another consumer or another successful query in the same proof also fails. Macro expansion and target-specific compilation remain outside the index. These are structural checks. A solver proof that classifies every supplied row correctly still cannot establish that the database returned the right rows or that the caller supplied the right grants.

Point and batch readers compare the requested world, concrete type, ID and revision to the fact and marking header. They reject duplicate slots and check each slot against the requested key and interned subject. Batches compare the live record and scope, including on point fallback. The SQL budget charges all returned columns. The fact commitment is recorded before computed marking propagation inside the write transaction. For an older schema the reader compares every previous value, the lineage and the complete current set of columns. A newly added physical column must contain the typed default recorded when SQLite added it, even if a later definition changes the default for new writes. Migration uses the regular property codec so a JSON string containing a number or Boolean stays a string. An overflow field requires the installed text column with no default. The reader trusts database schema metadata and the value codec. A missing column or a substitution suppresses the row. Comparing metadata does not establish that the snapshot payload or its classifications are correct.

A record written under an earlier definitions release is proven from its receipt once. The [record contract](../../crates/norn-cell/src/record_vouch.rs) keeps only the commitment that receipt named, and admits a later read only when the stored commitment and the commitment of the record being read both equal it. A changed record is never admitted this way and is checked against its history again. This has two assumptions: the hash has no collisions (`collision_free`), and receipts are only ever added while the store is open (`receipts_only_added`). A receipt damaged in a running store breaks the second one, so a background check proves every such record from its receipt again once a day, forgets those that fail and reports them as `CELL-RECORD-PROOF-1`. The values kept in memory are dropped when another connection writes to the store. The SQL reads, the canonical encoding and the receipt hash remain outside this proof.

The total of an unfiltered list is kept instead of counted on each read. Records are grouped by type, scope and the markings a reader must hold to know that the record exists, and one number is kept per group. No reader and no right is stored. A read decides each group with the same identity check that decides a single record, then adds the permitted groups. The [count contract](../../crates/norn-cell/src/count_groups.rs) proves that moving the written record between groups keeps each number equal to a full count, that the permitted sum is the number of records a full read would list, and that a write a reader may not see changes nothing in that sum. A kept number is served only at the commit, definitions version and storage version it was kept at. The group of a record comes from its marking evidence without comparing its values to the receipt, so a damaged record can still be counted until a read that would show it hides it. Types whose access rules look at the record, `norn.*` types, filtered lists, forks and historical reads use a full count. Saved numbers carry a keyed seal and are dropped when it does not match. A background check counts each type again once a day and reports a difference as `CELL-KEPT-COUNT-1`. The SQL reads, the choice of written records and the assumption that no other path writes records remain outside this proof.

Grouped views without joins are answered the same way. For each such view in the active definitions, one tally per record group holds the values the view groups, filters or compares by, and for each distinct combination the number of records, the number of present values and their exact sum. The [sum contract](../../crates/norn-cell/src/bucket_sums.rs) proves that after every insert, change, move and delete each number equals a full recount of the records in it, that joining the permitted numbers equals a recount of the permitted records, and that a write outside them changes no joined number. A sum is told only when it fits the integer type. Every record group has its own lists. The same reads and marking checks that a scan uses find the record before and after a write inside the transaction, and memory changes only after the commit. A tally is filled in the background after a start and is not saved. A view is answered from it only when both access checks pass for a whole type and the scan would stay within its record and byte limits. Otherwise the scan answers, so the way an answer is made changes neither the answer nor its status. A group with too many combinations is given up alone, and a tally with too many in all groups is given up as a whole. The proof covers one list of numbers. The access and marking checks, the record reads, the choice of written records, the copy of the permitted lists into one, the view labels and the final encoding remain outside it. Property tests compare every answer to the scan.

When a marking changes, its slot contributes one to the count if it has any labels. Removing one of several labels leaves that count unchanged. Removing the last removes the slot. The [update contract](../../crates/norn-cell/src/marking_evidence.rs) rejects inconsistent revisions, impossible counts and overflow. For any complete sparse snapshot, the new count is the unique nonnegative count accepted by the reader after that edit. This assumes one slot per property and an atomic edit to the intended snapshot. The SQL, label derivation and crash behavior still need correspondence evidence.

The cell reader keeps property and occurrence markings on the same borrowed record before batch concatenation or fallback. Point reads, lists, queries, exports, mirrors and counts use that classification. A scope mismatch, missing evidence or a denied occurrence or identity property hides the row even when the catalog is empty. Hosted occurrence, identity and action-call checks also require an exact reveal grant for each marking. A parent path alone cannot override a child denial. The grid and search models distinguish missing labels, mismatched catalog entries and exact grants. They assume the issuer supplied the right grants and labels. Governed counts also exclude held rows. The API obtains the occurrence decision from this record without a second point read. Its row join requires matching type, ID, scope and nonzero revision for each pair and rejects different lengths. The output contract preserves the ordered authorized projection for an arbitrary number of inputs. The [quarantine decision](../../crates/norn-cell/src/review_subjects.rs) checks the concrete type, ancestors and interface names against every active review subject. The grid and search compositions use that decision on the requested type. The model hierarchy, retained definition set and conversion to review subjects remain producer obligations.

The [label decision](../../crates/norn-checker/src/ifc/flow_core.rs) requires level and local-only compatibility and a covering grant for each required compartment. A path covers itself and dotted descendants. The [compiled decision](../../crates/norn-checker/src/ifc/v2/coverage_core.rs) requires each bit to be covered by the closure of an enabled grant. Its contract quantifies over every possible 64-bit mask and assumes the supplied closure. The closure constructor has a separate contract for each parent and bit, including unused positions and a parent’s own bit. The [mask composition](catalogue_bits.rs) checks the constructed table against dotted path grants directly, including unknown bits. The [overflow composition](catalogue_overflow.rs) compares the split decision with coverage of all encoded names for arbitrarily long overflow lists. It requires a strictly byte-ordered catalogue and valid encoded labels. An ancestor must sort before its descendants, so an overflow parent cannot authorize an earlier bit. CI records these under `local_compositions`. The construction of the live catalogue, normalization, iterator semantics and caller correspondence remain open.

Point reads, pages, indexed and residual grids, view inputs and explicit reveals share the row decision. The [typed disclosure](../../crates/norn-api/src/privacy/row_visibility.rs) returns absence, a quarantine marker, a withheld identity or a projection with current evidence. A withheld identity consists of the object type, ID and scope. Its type has no place for a version, values, masking metadata or markings. The sequence theorem compares histories after skipping omitted records, including histories of different lengths. It preserves the order of permitted identities, quarantine markers and projected payloads. The production collector consumes the reversed candidate stack in forward order. Its contract ties the entire returned vector to the history theorem. The [field composition](grid_to_fields.rs) sends projected payloads through the [production mask decisions](../../crates/norn-api/src/privacy/projection_core.rs). The executable composition processes every row in order. Its two-history theorem allows omitted rows and changes to concealed values under fixed field presence, keys, markings and reveal permissions. Redaction and keyless pseudonyms still disclose nullness. Last-N and pseudonym formatting still consume the original input and have separate obligations. So do query completeness, assignment of inputs to candidates, policy lookup, masking metadata and final encoding. Explicit reveals require current permission and a durable receipt, including on retries. The claim assumes the host correctly pins the revision, supplies the current authority and protects the database and metadata. Coordinated corruption, rollback, raw media observers, purging old client state and all timing channels remain open.

Search follows the same distinction between access levels. Full-field access can use the engine's supported ranking modes. Partial-field access in the shared corpus is limited to exact trigram matches over authorized fields, with hidden fields excluded from filters and ranking. The hosted text path checks the current row identity, revision and grant before requesting its stored document. Each grant carries the segment position and document ID used for lookup. The [field check](../../crates/norn-cell/src/search/visibility_core.rs) requires an exact match for every visible indexed text or filter value and at least one visible text field. A hidden predicate refuses the candidate. A previously authorized document loses its cached grant before reevaluation.

The [search composition](marking_to_search.rs) joins row disclosure to the executable field and document decisions. It models field names, value equality and permission checks as supplied facts. The map traversal that produces those facts, the index, scoring, shared storage blocks, corruption, errors and timing still require separate evidence.

Hosted governed vector and vector-hybrid requests are refused while the indexed embedding cannot be tied to authorized source fields and versions. Raw trusted vector search remains available outside that governed path. A subscription reconnect gets a fresh grant and invalidates queued or cached SDK snapshots for the old subscription. A client can retain information it already received.

## Following an authorized action to storage

Consider an actor confirming a report after reviewing a source revision. An approval of one request must never authorize a different actor, grant, source revision or set of effects. Review the following boundaries separately.

* **Policy selection** — The built-in [policy engine](../../crates/norn-api/src/policy.rs) stores the installed version and receipt with the rules. The shared cache requires a retained admission receipt. Compiled policies must match the current receipt, model and schema. An unloaded built-in policy cannot supply the required identity. The [retained action check](../../crates/norn-api/src/actions/timers.rs) compares each supplied version and receipt with the retained action set. An external authorizer can omit both. This comparison alone establishes neither the validity of a grant nor continuity through a policy change.
* **Commit** — The [admission witness](../../crates/norn-kernel/src/action_commit/v2_witness.rs) retains the call, the expected replay key and each distinct fact/version pair from the admitted reads. [Publication](../../crates/norn-kernel/src/action_commit/v2_publication.rs) requires one new action record for that key and one matching marker for each consumed right. Every marker must carry the same payload. The low-level Rust plan takes an explicit idempotency key independent of the turn. The [decision core](../../crates/norn-kernel/src/action_commit/v2_replay_core.rs) compares the actor, action, object, attribution, trace, claim binding, turn, slot, artifact and version given input equality. The adapter compares the submitted, effective and principal inputs. The SQLite transaction must either check the expected version as part of the commit or read it under the same guard. The version decision rejects the first discrepancy and rejects missing observations. The [commit loop](../../crates/norn-kernel/src/commit/mod.rs) calls the [version comparator](../../crates/norn-kernel/src/commit_versions.rs) for reads, puts, deletes and link writes. Its local contract covers one lookup, including host errors. The sample lookup order in the benchmark does not establish order in the transaction. It assumes the adapter supplied the right keys and versions in order.
* **Retry** — A supplied tombstone or unreadable record is a conflict. An authorized retry with matching identity and payload can return the stored record. An offline preview cannot distinguish an omitted protected row from an empty slot. The authoritative write still requires an absent slot. The replay theorem assumes the matching record was durably stored and retrieved.

The remaining obligations include source completeness, policy and grant continuity, the exact authorized effects applied in one transaction, recovery after a crash, and the response delivered after a lost acknowledgment. For example, a comparison of the recorded duplicate count cannot establish whether ingestion missed a duplicate in the original reports. Keep that application claim separate from the engine contract.

### Source versions at commit

[The version check](version_handoff.rs) composes the Rust decisions for selecting a counter, decoding it, reusing a matching staged expectation, checking the publication batch and comparing a staged version. The report requires the exact source digests, prover queries, fault controls and production callers.

The [catalog traversal](../../crates/norn-kernel/src/decision_commit.rs) calls `walk_ancestry` in [counter_identity.rs](../../crates/norn-kernel/src/counter_identity.rs) to follow the requested type toward its root with a finite step bound matching the catalog size, returning `Some` if and only if a finite acyclic parent chain terminates at a root and `None` on missing entries, mismatched entry names or cycles. The [chain check](../../crates/norn-kernel/src/counter_identity.rs) (`rooted_chain`) accepts exactly nonempty paths that start at the requested type, follow each supplied parent and end at a type with no parent. The cell stores these names in reverse order. Its [counter lookup](../../crates/norn-cell/src/history_selection.rs) checks the requested name and selects the same root as the kernel. Untyped kernel calls keep their original key when there is no path. An unknown type cannot select a SQLite counter.

For complete paths with consistent parent definitions, two requests share a counter exactly when the paths meet and both the world and object ID match. Looking up the canonical root again selects the same address. Siblings can share a counter even though a read through one sibling cannot return the other sibling’s row. Row visibility is a separate decision.

[Migration preflight](../../crates/norn-cell/src/migration.rs) checks surviving-type parent compatibility on normal migrations (`retained.is_none()`) by calling `check_parent_compatibility` in [counter_identity.rs](../../crates/norn-kernel/src/counter_identity.rs) on the strictly UTF-8 ordered `(type, parent)` pairs from the previous and candidate models. That contract returns `Preserved` if and only if both lists are strictly ordered, every shared type keeps its declared parent, and every candidate parent exists in the candidate catalog. Restores that supply a retained export record (`retained.is_some()`) intentionally bypass `check_storage_lineage_migration` in [migration.rs](../../crates/norn-cell/src/migration.rs). In [the version check](version_handoff.rs), `compatible_migration_preserves_storage_counter` and `admitted_migration_preserves_resolved_counter` prove that under an admitted migration every surviving type retains its full ancestry, root definition, and resolved storage counter address.

Publication looks up the exact type and ID in the staged reads and writes for the commit world. If a captured child and the staged child both expect version 7, publication can defer the read. The staged comparison must still see 7. If only the parent is staged, publication reads the child’s counter directly, even though the two share an address. A missing counter means zero. A stored 8, a failed read or an invalid counter refuses the request.

The checked decision takes one path, counter result and optional same-key expectation per supplied source. The host separately checks staged entries with other keys and rejects duplicate canonical keys. Structural checks follow the installed definitions through the catalog, model and SQL parameters. Proving the map construction, complete staging, one SQL snapshot, model-to-catalog extraction, restore lineage (`retained.is_some()`) and historical-root continuity for reintroduced removed types remains open. Grant continuity, effects, atomic publication, recovery and delivery also remain open.

## Capacity decisions

The [membership check](../../crates/norn-checker/src/decision/frontier_core.rs) considers every scored, feasible alternative in the submission. A competitor must be at least as good in all five coordinates and strictly better in at least one to remove another entry. Lower cost, fewer changes, less uncovered demand, smaller worst shortfall and greater path coverage are preferred. Ties keep their individual indices. The contract handles arbitrary slice lengths. The request validator admits at most 256 plans. A different set of submitted plans can change the result.

The checker-to-planner binding is structural. Estimation, feasibility, score arithmetic, snapshot binding, authorization and application are separate obligations. An input digest by itself provides no optimality evidence. A global optimum would also need a checked bound or an exhaustive argument over every allowed plan.

## Closure

Each layer records its remaining correspondence obligation. The current report leaves each whole journey unknown, including journeys with passing local proofs. Closing one requires an independently checked mapping from the deployed implementation to the model for its inputs, observations, steps and failures. Composition has to include adapters, other features sharing state, scheduler assumptions, external providers and the release configuration. An unmapped target cannot inherit another host's result.
