# Engine assurance

A release claim concerns a feature exercised through a particular entry point on a particular host, as observed by a particular party. Each row inherits the feature's role and preconditions, the host assumptions, its transitive layer dependencies and the common obligations in the report. An implementation with no successful execution leaves the positive witness and eligibility obligations open.

## Running the checks

Use the gate built from the same checkout.

```sh
norn-gate check --only engine-assurance --base main --no-cargo --no-proofs
norn-gate assurance --base main --json
norn-gate assurance --base main --verus --spock --cold --json
verification/assurance/check.sh
norn-gate assurance --base main --verus --spock --cold --require-complete
```

The first two commands check structure. The third executes the registered proof runners. The fourth checks the [composition model](../assurance/README.md). The last command requires end-to-end closure and currently fails. Normal CI requires structural consistency, the model checks and the existing implementation and protocol checks. A successful CI run still leaves the full release claim open.

The gate records the Git revision, source tree, digest including changed paths and contents, toolchain, proof inputs, host assumptions and unresolved dependencies. Changes during a replay invalidate the run. Use a clean checkout and a comparison base that predates the change. Without a base, the inventory can check current consistency but cannot detect a promise removed from both inputs. CI checks the base revision, the tested commit and a clean source tree. Proof artifacts are scoped to that workflow run and commit. The reporting command accepts no imported success flag.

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

The checker binds the feature report to the accepted or refused receipt and the candidate and base references. The artifact inventory names layer obligations for every recognized artifact kind. The compact CLI and Studio show counts and gaps. A declared graph path does not establish that an input satisfies guards, that an eligible principal has a grant or that the client can retrieve the effect. The report keeps all three questions open. A missing, refused or rejected certificate supplies no successful path.

## Keeping the inventory independent

Review [contracts.toml](contracts.toml) against the product requirement before changing an interface. Entries bind HTTP method, template, authorization class and effect, command paths, MCP operations, generated SDK operations, browser exports, actor callbacks and screen sources. The guard checks both directions, validates transitive prerequisites and rejects a removed role, observer, feature, law or proof binding against the base. The generated client must match OpenAPI by route and operation identifier. An existing unmatched server or client operation remains visible as an unresolved dependency.

A new recognized Rust effect requires a distinct mediation entry. The entry names the actual source function, call, layer law and directly invoked contracted function in a registered Verus module. The guard checks that the binding resolves and the site is unique. This is a syntactic check. It cannot establish that the call dominates the effect, that the return value is used correctly or that a callee enforces its advertised semantics. A renamed or ambiguous site requires review. Only production Rust syntax in the module scan is inspected. Indirect calls, generated code, macro bodies, arbitrary external libraries and target-specific linking still need correspondence evidence.

## Durable reads

Format 9 records a snapshot for each new fact version, including an explicit zero-slot snapshot. Upgrading a compatible format 8 cell records its current commit sequence in the same schema transaction. Only facts at or below that cutoff with a matching fact version and no marking slots can use the legacy sparse representation. Historical export records retain their original format and hash. Writers emit format 9 after upgrade. Keep a format 8 backup before upgrading a store that may need an older reader.

Point reads, pages, indexed and residual grids, view inputs and explicit reveals share the row decision. It separates absence, a quarantine count, a withheld identity and a projection with current evidence. A projection still runs the field mask. Explicit reveals require current permission and a durable receipt, including on retries. The claim assumes the host correctly pins the revision, supplies the current authority and protects the database and metadata. Coordinated corruption, rollback, raw media observers, purging old client state and all timing channels remain open.

## Closure

Each layer records its remaining correspondence obligation. The current report leaves each whole journey unknown, including journeys with passing local proofs. Closing one requires an independently checked mapping from the deployed implementation to the model for its inputs, observations, steps and failures. Composition has to include adapters, other features sharing state, scheduler assumptions, external providers and the release configuration. An unmapped target cannot inherit another host's result.
