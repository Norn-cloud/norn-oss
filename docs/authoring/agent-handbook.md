# Authoring handbook

## The project is the unit of admission

Start with the installed CLI and the nearest `norn.json`. Set `scope.orgId`, `scope.environmentId` and the relative `sources` directories. Choose the appropriate `foundation`, `basePacks` and `strictAnchoring` settings. Reuse an [editable pack](../../packs/README.md) before introducing a second definition of the same concept.

- Run `norn check` to assemble the project. From an installed source pack, a matching parent lock selects the consuming application. An independent nested project keeps its own manifest. A confined workspace search stops at its boundary. Older versions require `norn check --source .` at its root and explicit source directories for installed packs. Use `norn check --source <path> --org <org> --env <env> --foundation` for a standalone source.
- A qualified pin such as `pins: { shift: "roster.Shift" }` uses the declared fields of that object across the project's selected sources. Its optional dates, bounds and markings still apply. Independent packs can reuse local TypeScript names. Use an explicit import for a TypeScript binding, an inherited object or an owned row. Actions and their access policies must belong to the same connected set of modules.
- Source paths in compiled definitions are relative to the owning project. The same source selection, scope, bases and checker options produce the same receipt when a checkout moves. A previously recorded absolute source path can cause a one-time change. Inspect the definition plan before applying it.
- An explicit file, directory or artifact bundle keeps its own input selection. Inside a locked source pack the consuming project supplies the default scope, base packs, anchoring rules and layout checks. A selected pack directory still uses its own source list. Layout checks examine siblings, including hidden directories. `NORN-PROJECT-UI` identifies recognized independent frontends, JSX and framework imports or dependencies. `NORN-PROJECT-CI` identifies downstream workflow files. Findings include project-relative paths. The checker skips Git internals, installed dependencies, local Norn state and Cargo target directories bearing a cache signature. It ignores `node_modules` without opening it, refuses symlinks in traversed paths, and limits traversal and parsing.
- This is a structural check of local files. Dynamic code can evade static detection. A remote cell that sees only compiled artifacts cannot attest to the repository layout. The host still enforces admission, scope and permissions.
- Declare `foundation` and `basePacks` in `norn.json` so the checker and client generator use the same parent types. List a base before its dependents. Compiling a base on its own loads the preceding entries. Compiling the project loads all of them.
- Run `norn check --forbid-structural-duplicates` to compare non-trivial objects across the selected project and its bases. Strict anchoring enables this check too. Names and declaration order can change without changing an object’s shape. The checker compares typed fields, identities, links, invariants and lifecycle structure. It includes visible extensions. When authoring types are available on just one side or an extension supplies only EntityIR fields, the checker compares the common structure, retains known type constraints and reports `comparisonBasis` as `entity_ir`. It also flags close matches with at least four members on each side and at least 90% structural overlap. This is a reuse check and cannot establish business equivalence.
- When `NORN-STRUCTURAL-DUPLICATE` names a pair, reuse the existing object or extend an applicable base. Where two independently governed records really share a shape, document the distinction on the proposed object with `distinctFrom: [{ target: "inventory.Batch", reason: "Inspection samples have a separate retention policy." }]`. A declaration on an installed base cannot exempt a new copy. If comparison is incomplete, strict checking reports `structural.analysis.unavailable`.
- Generate a client when needed with `norn compile . --client-out generated/norn.ts`. Check behavior with `norn test --source . <scenario-file-or-directory>`. For a live change, use the authorized cell plan, expected revision, signed readback and replay. A passing scenario covers only the cases it runs.
- The app uses shared UI and authenticated bindings to read installed definitions and invoke actions. Change the installed definitions when the renderer already supports the interaction. If a capability is missing, isolate the shared runtime change and continue checking the model independently. No per-app frontend, login, build or CI is required.

For a signed local example, see [purchase request approval](../../tools/norn-ts/examples/signed-project.ts).
The disposable test issuer exercises the native runtime and typed transport.
It cannot establish that a deployed tenant has the right session or permissions.

## Install into an existing cell

Use an authorized plan and apply against the same revision. A definition change can carry up to 8 MiB including the request envelope on a host and CLI with this support. Older versions can refuse at 1 MiB. Initial provisioning stays at 1 MiB. Action limits are independent. If the change is larger, select a smaller dependency-complete app or prepare separately admissible revisions. Do not truncate definitions.

A durable cell retains its original foundation on restart. Passing a different `--base` does not replace it. Confirm the foundation is present before installing a dependent app. If a legacy cell lacks it, preserve the ledger and stop for an authorized migration. Never put trusted definitions in a tenant change or remove diagnostics to force an installation.

A refused artifact set can block strict anchoring analysis. Resolve the original admission findings and check the whole project again. The absence of a completed anchoring report cannot establish that the graph is anchored.

## Reading an installed view

A view uses its explicit `access` policy or the domain default. The cell checks the source object and the selected policy on each request. The policy must grant the signed principal a read of that source. Reading a different object or holding a duty from another policy is insufficient. A grant on an action counts only where it produces a read rule for the source.

Keep necessary reveal and declassification grants in the selected policy. For example, a cashier may use the ordinary till list while a supervisor reads a separate variance report on the same records. Check both roles against the list, exact lookup and aggregate. After changing a policy, repeat the reads under the new permissions. Existing hand-authored view IR without a named policy retains the cell's ordinary read and disclosure checks.

## Relationship checks

For projects using `relationshipReachability` in `norn.json`, pin release checks to a CLI build that enforces the policy. Older builds can silently ignore this key. Before upgrading or rolling back, check a negative fixture with an isolated object in a configured namespace. Require exit code 1 and the missing typed path diagnostic. Run the check on the whole project so all declared references are available.

Creating a link can disclose the identity or existence of a record. The cell checks the lineage of the decision and both endpoints at commit, including marked identity fields. This also applies when the compiler infers a link from a pin. Permission to reveal a value does not authorize declassification of a relationship. Keep the markings intact. When a workflow only needs to compare private evidence, pin the authorized records and check the subject and scope without adding a public association. Test the actual commit and a denied read.

## Link business intent to executable laws

Start with the [typed journal](../../tools/norn-ts/examples/journal-intent.ts). Keep the object, its laws, actions, views and intent as separate declarations. Refer to the bindings directly. Every action already declares the objects it produces, consumes or pins. The checker reads the compiled assignments to distinguish a pin used for inspection from a pin that the action changes.

```mermaid
flowchart LR
    Balance["Constraint · postingBalance"] -->|goal| Close["Goal · reliableBooks"]
    Balance -->|law| Equal["Law · balanced"]
    Equal -->|on| Voucher
    Draft["Law · matchingDraft"] -->|on| Voucher
    Create["Action · create"] -->|produces| Voucher
    Post["Action · post"] -->|writes through pin| Voucher
    Pending["View · pending"] -->|from| Voucher
    Backlog["Objective · backlog"] -->|view and column rows| Pending
    Backlog -->|goal| Close
```

- `Norn.goal` names the intended outcome, owner and priority. A parent links a more specific goal to an existing one.
- `Norn.constraint` makes preservation of a row law mandatory for admission. A goal can have several constraints. A reward or a good metric cannot compensate for a failed constraint.
- `Norn.objective` selects a numeric aggregate, its unit and the direction of improvement. For a fixed UCUM quantity, the compiler pins the Core unit catalog and the objective must use the exact unit code of the aggregate. A money measure must resolve to one currency, either from the contract or an exact filter. Grouping by currency still leaves several possible currencies. Counts can use a descriptive unit such as `vouchers`. The checker validates the reference and any declared bounds. Its status stays `unmeasured` until someone evaluates the metric against authorized data.
- `Norn.law` remains the single executable predicate. Declare supporting laws on the same row. The checker considers them together, including laws with no direct goal link.

Run the example with a CLI that supports these declarations.

```sh
norn check --source tools/norn-ts/examples/journal-intent.ts --foundation --org org_demo --env dev --format json
```

The domain policy carries the bindings. The read-only `obligations.intent.records` projection uses the installed [goals ontology](../../registry/packs/goals/goals.ts). It checks the stored field contracts and goal links. Checking a project creates no live records. `obligations.intent.objects` gives the reverse index of laws, actual writers, read pins and uncovered paths for each subject. When a row proof succeeds, `obligations.intent.objects[].modelDigests` binds each law to its row model, the checker profile and the entire artifact set, including the base. Changing a writer or an assumption requires a fresh check. The law receipt stays `structural` and its `evidenceDigest` identifies the declaring artifact. Rule grading reports `exhaustive-finite` or `checked-proof` as local evidence. It leaves `meetsProofPolicy` false because the row model alone cannot establish implementation correctness.

### Read a gap in the journal

The amounts range from zero to three. Of 32 possible rows, eight satisfy both laws. The checker considers all four create inputs and all eight legal starting rows for posting, including refusals. It checks the proposed state before the commit guard. Each writer must also have a legal result reachable from creation in the model.

| Change to the example | What the checker can establish |
| --- | --- |
| Keep both laws | `exhaustive-finite` for the declared single-row transitions. |
| Remove `matchingDraft` | `induction_gap`. An unbalanced draft satisfies the posting law and would violate it on posting. The constructor writes equal amounts. The checker can suggest a supporting equality after checking every writer with that equality. |
| Keep both laws and write a constant zero credit | `counterexample`. A create input of one violates the draft law. Copying the input amount to credit repairs every violating proposal and preserves every legal result. |
| Accept debit and credit as separate inputs | A refusal on unequal inputs is a candidate when it rejects exactly the bad proposals. |
| Increase both integer upper bounds to 5,000 | The checker can use `checked-proof` for both laws. It proves equality at creation and checks that posting preserves it. |
| Exhaust the analysis budget, or add a writer outside the supported model | `unknown` with the limiting field, writer or resource. Admission refuses a mandatory constraint with an open obligation. |

The checker runs each Core rule with the same 10,000-unit fuel limit as the host. A conservative cost bound above that limit leaves capacity uncertain. If an actual evaluation exhausts the full rule budget, `analysis.fuelWitness` identifies the rule, row and inputs that did so. The input may be unreachable under the app’s permissions. If the checker runs out of project effort first, the result stays `unknown` without a fuel witness.

A witness describes a proposal in the row model. A shortest sequence from creation is included when available, up to 12 steps. A separate story can demonstrate that path under real permissions. Neither the sequence nor a successful story discharges a universal obligation. Review any suggested change for business meaning and rerun the assembled project. The checker never changes policy or source on its own.

For a wider domain, the checker can prove each writer by induction. A constructor must establish every law. An update may assume the existing laws and the conditions under which it can proceed. All its writes read the same old row. The checker verifies a certificate for every branch of every negated postcondition. `analysis.writerCertificates` identifies the results by writer and law. A separate bounded search must find a legal execution of each writer from creation. The report calls that part `witnessed`. Failing to find a witness earns no proof credit.

The affine proof groups fields that share laws or depend on one another through assignments. Each group can use booleans, bounded integers and exact decimals with up to 18 fractional digits, including fixed units. The checker compares numbers at the finest scale in the group. Inputs and counterexamples keep their declared precision. A two-decimal input can never take a value between adjacent cents. A computed field outside a law can still need a separate range check. Look for its writer and field in `analysis.storageCertificates`. It supports Boolean logic, addition, subtraction, multiplication by a constant and comparisons, including calendar date comparisons and equality or inequality on text and enumerated labels. A product must be exact at the chosen scale. Multiplying two varying values falls outside this proof. Labels keep the same meaning across fields even when their declarations list them in different orders. Rounding, variable conversions and unaccounted effects leave a gap. For full induction, a record and a writer input can each declare up to 32 fields, including system inputs. Larger records can still receive a conditional result for an individual law. Each connected group can use up to 16 record fields and 16 input fields, including values read from linked records. Each generated condition can have up to 192 bindings. A field added for local use still participates in storage checks and the model digest, even when no law reads it.

The [purchase request example](../../fixtures/examples/purchase-requests/src/purchasing.ts) requires a nonblank supplier code and a positive request amount in the supplier’s currency. A money field may name a required currency field on the same record, either `T.currency()` or a nonempty enum of ISO 4217 codes. The linked law checks agreement with the chosen supplier. A change to the allowed currencies, an edit to the supplier’s currency or a new request writer requires a fresh check. This proof covers the stated record rules. It does not convert amounts or decide which actors may approve a purchase.

A public record can carry a private audit note or decimal amount. Mark the local, non-key field and assign it directly from its own input. Keep that input and field out of public laws, public assignments and public guards. A separate refusal may check just the inputs for private amounts with the same markings. The checker executes the refusal on concrete proposals even when the proof of the public law omits it. If the first amount fails, it tries bounded alternatives from the declared ranges and the private comparisons. Only a value that satisfies every private guard can witness the action. If the search misses a valid amount, reachability stays unknown. The checker compares declared, stored and effective markings and reports only the number of such fields in `analysis.writeOnlyFieldCount`. This checks the public laws across those writes. Authorization, disclosure and confidentiality are separate obligations. A child can introduce its own write-only column when all its parents are unmarked and none already declares that name. Joint updates remain outside this check.

A marked enum can store a classification calculated from private amounts. Its expression must be total, stay within its declared type, and use only constants, amounts with exactly the same markings and the inputs assigned to those amounts. No public law may rely on the result. A classification cannot serve as lifecycle state. In this case `analysis.isolatedFieldCount` counts all private fields in the record. The public law still requires a successful example of each writer, including every private guard and calculation. It makes no claim that the classification criteria match business policy.

A local arithmetic law may itself read protected exact decimal amounts. For example, the [cash count](../../apps/studio/packs/app-cash-count/src/cash-desk.norn.ts) requires the expected amount plus the variance to equal the counted amount. The checker can prove this equality for the proposed values, including amounts read from pinned records, when the declared, stored and effective fields agree. A `checked-implication` here leaves reachability unknown. The report names the fields used in the calculation and omits their values. Public and linked predicates still use the public fields only.

An inherited law can ask whether an optional field is present when the implementation requires that field. For example, an implementation that requires a currency always supplies it. The checker verifies that every stored value fits the declared read type. An enumerated unit can satisfy a bounded text presence check only if every label fits. Comparing or unwrapping the payload needs a separate compatible value type.

A child type can repeat a foundation record’s enum in a different order if it preserves every value. An inherited default must be a member of that enum. A constructor still supplies every value explicitly. For example, a child of `org.OrgUnit` can set `kind` to `"organization"` and leave both optional foundation links unused. A constructor that also binds an existing record of a link’s target type can set the link implicitly, so the checker excludes that case. It can also restate a plain named text field from a direct legacy parent. Keep the same stored type reference and choose a byte bound within the installed limits. The checker validates concrete witnesses against the named type. Missing ownership, defaults, conflicting types or additional markings prevent this form of proof.

A guard and a law may both trim the result of `E.orElse(label, "")`. The checker can treat these observations as the same value when they use the same presence test, text and fallback. Changing the field or the fallback requires a separate check.

A proposal may use `ctx.actor.id` and `ctx.today`. Induction ranges over all declared actor strings and dates. For the reachability check, the checker samples nonempty actor identifiers and resolves each action’s local date at one common instant. A workflow that needs a different day can remain unknown. An identity in a sample carries no permission grant.

When a workflow consumes the shared catalog, include both `catalog.ts` and `catalog.d.ts` in the TypeScript project. The declaration file registers the existing types in `ObjectBindings` so pins such as `item: "catalog.CatalogEntry"` and links such as `T.link("catalog.Classification", "one")` use the catalog’s own properties. Norn resolves the actual records from the authored sources during admission.

A workflow can refer to a catalog entry that in turn refers to its classification. At each step a record can declare up to 16 required many-to-one links. The checker follows at most 16 distinct targets in total. It rejects cycles, links between a type and its ancestors, and branches that depend on a common upstream record type. Each target must have a reachable example and a proof covering its writers, including installed writers. Preservation ranges over all typed values of the immediate target. Different writers can use different reachable targets to demonstrate that they can run. Within a sequence of edits the checker keeps the same target. Creating a request for one item and using a second item to satisfy an update guard cannot witness that update.

A record can also inherit optional many-to-one links that no writer uses. For example, an organization unit can require a link to its owning party while leaving its inherited parent and business unit unset. The checker compares the combined set of typed links against the stored declarations. A conflicting name or target, a write or lookup through an inherited link, or a constructor that can populate one implicitly prevents this proof.

A subscription can refer to a party and a catalog entry. For two different target types, the checker verifies each link’s field types separately and considers up to 64 combinations of reachable examples from independent branches. The report lists each link, its type and the digest of its writers and dependencies in `pinnedRecord.targets`, ordered by link name.

A constructor must bind every link to its own required input, even when several roles refer to the same type. For example, a transformation can refer to an input item and an output item. Each edit can read the stored links, and the proof keeps the two items separate even when their field names match. Witness search tries at most 64 ordered pairs and holds the selected pair fixed throughout an edit history. Two different sampled rows must differ on an immutable part of every declared unique key. They must come from the same upstream witness. For a parent reached by a joint update the checker conservatively tries only pairs that read the same row twice. This checks typed proposals and does not establish that both rows are present together in a running system. In the report, `pinnedRecord.links` names both links and `linkedFields` groups any referenced fields by link.

An attached `Norn.law` can compare local fields with public fields reached through required links. For example, an allocation can require its currency to match the source’s currency. The checker verifies that the field is public across the target’s entire inheritance chain and that every write to it is in a constructor. A separate private field on the target does not prevent this check. It uses the same value for that field in the action and in the law before and after the write. A later workflow that writes the target field, even to its old value, prevents this proof. Inspect `analysis.linkedFields` for the target properties used by the laws. Optional links, longer reads and inherited predicates with link reads remain outside this check.

When a rule involves at least three roles, the checker keeps at most 64 candidate combinations at each step of the search. Repeated roles of a type must come from the same upstream context. They may refer to one record or to separate records that can coexist under every unique key. A successful search supplies witnesses. Preservation still has to hold for every admissible value. If the checker cannot find a witness for each writer, the full proof remains unknown.

If a workflow uses other inputs that prevent a reachability check, inspect the law’s own `preservation` entry. A `checked-implication` with `linkedFields` and `pinnedRecord` establishes that the listed writers preserve the law on typed proposals, assuming it holds before an edit. Each attached law can read up to 16 direct, mandatory many-to-one links, including several roles for the same type. A rule can compare linked fields directly without storing a copy on the record. Constructors must bind every reference explicitly. If a workflow replaces a reference with a new pinned record, the checker proves the law using that new record without assuming the previous relationship still holds. An edit that leaves the reference in place can use the existing law as a hypothesis. For example, a transformation can refer to an input and an output in the same catalog. One rule can check both codes. Swapping the two inputs invalidates the claim even though the types match. For a rule that uses several links, `pinnedRecord.targets` lists the targets in link order and `linkedFields` groups their fields by link name. The digest covers each role’s target and its writers. This conditional result leaves reachability and the law’s overall proof grade unknown.

Inspect `analysis.pinnedRecord` for the immediate target, link and digest. The digest includes the declarations and writers of every record further along the chain. A change to a classification writer requires a fresh check for the catalog entry and for the workflows using it. Records that share a target reuse its analysis.

An action can also update both ends of a required link. For example, a reservation can consume capacity when created and release it on cancellation. Declare one required many-to-one link to the pool. Pin the pool when creating the reservation and write the link. To release it, pin the reservation first and then its pool through that link.

Both record types must have all their writers in scope. If an installed pair supplies a target for another workflow, the analysis includes both members of the pair. Each writer updates a single record or this same pair. The checker uses the original values of both records for every assignment. It proves each record’s own laws for all allowed inputs, then looks for reachable examples where both sides of each shared action succeed together. A missing witness or an unsupported writer leaves both records unproved. The two `analysis.coupledRecord` entries identify the same types, link, shared actions and binding digest. A bound on the pool’s usage does not establish that usage equals the sum of all open reservations.

Read `obligations.intent.coverage` for the whole set of reported row models, including any installed records analyzed with the project. Each rule counts once for each record it governs, including inherited rules. The record count includes plain object types even when they have no typed declarations. `withoutLaws` counts records with no modeled integrity law. Check `boundaries` for unresolved definitions or additional writers. A record counts as complete only when it has an integrity law and every effective law has a checked proof or an exhaustive finite check. A conditional preservation result is part of the unproved count because reachability remains open. This measure covers record proposals before commit. It says nothing about rules that were never declared, external systems or an entire business process.

The summary lists up to 64 individual goals. When `truncated` is true, `totalGoals`, `byKind` and `byAssessment` still cover every obligation. One law can generate several obligations. A witnessed writer supplies reachability evidence only.

Compare the grade’s `modelDigest` with `modelDigests` for the same law under `obligations.intent.objects`. The digest covers the exact candidate and base definitions, the proof profile and the row analysis. Changing a workflow invalidates it even if the entity’s `evidenceDigest` stays the same. Local evidence alone cannot satisfy implementation proof policy.

Use `E.readSetting(limit)` inside an action to read the version of a module-level `Norn.setting` in effect on the action’s date. Use the same expression in a refusal and a write to share that value. If no version applies, the read fails. A direct reference embeds a supported literal at compile time. Currency, instant and duration settings require `E.readSetting` in expressions. The server compares the calendar day in the action’s time zone with the UTC dates of the version boundaries. The start day is included and the end day is excluded. Use a date for each boundary. An instant within that date does not select a different hour. The local browser snapshot omits version history, so a workflow with a setting read needs server preflight.

An action that consumes a record can still preserve its integrity rules. The check uses the record’s prior values and applies its final writes together. Each consumed record must have a distinct key, while two ordinary pins may identify the same record. A consumed record cannot serve as a stable reference target. For a standalone affine record without a lifecycle, a one-record action can also earn a full row proof. The analysis lists each consuming action under `terminalWriters`. The reachability check counts a valid final write as a witness, then excludes its result from further actions. Identical values reached independently on a live record remain eligible. The kernel checks the claim’s availability and prevents reuse at commit. A conditional result still leaves reachability unknown. Neither result promises eventual use.

For a conditional preservation check, each effective-day setting is an independent input over its declared type. Reads of the same key share one input during that action. The check covers every possible value, including future configuration changes within that type. It assumes successful evaluation and leaves reachability unknown. An explicit date override, a setting in the law itself or conflicting input types can leave the law unproved. A configured default alone cannot prove a bound.

Custom fields can coexist with a proof. The checker follows each law back through assignments to determine the fields it needs. `analysis.checkedFields` lists the fields used in the proof. `analysis.omittedRefusals` counts whole refusals left out of every check for a writer. `analysis.weakenedRefusals` counts refusals where a check uses only some of the alternatives. For example, when a writer refuses an identity mismatch or an excessive quantity, a quantity proof can use the second condition alone. Dropping a condition makes the proof cover more inputs. The witness search still checks the original refusals, plain lifecycle transitions and assignments. A row proof does not establish uniqueness across records or the ability of a particular actor to execute a workflow.

The finite analysis covers plain booleans, closed enums, bounded integers and fixed-scale decimals. It uses the Core evaluator with limits of 16 values per field, eight fields and 256 combinations per row or input, 32 laws and 32 writers per subject, 4,096 joint cases per subject and 4,000,000 work units for the project. Analysis charges the shared budget for evaluation and bounded solver work, including replaying candidate counterexamples. These charges leave the host’s rule budget unchanged. Checks cover constructors and direct single-row updates. A writer with an unmodeled effect, an exclusion interval, a refusal payload program or a user input starting with `__norn_` leaves the result `unknown`. The report identifies the writer and the unsupported field. Inheritance, cross-row effects, classified fields and external writers can also leave a gap. The evidence does not establish permission reachability, multi-row conservation, correctness of old data or a formal proof of the engine. A native project check reuses the admitted definitions and compares their identities with the receipt. The portable challenge still limits the combined candidate and base JSON to 8 MiB. Both paths include installed writers.

## Separate recording from approval

For an authorized same-person blind count, use the [paired count example](../../crates/norn-cli/tests/fixtures/v2/count_recording.ts) with its [scenario](../../crates/norn-cli/tests/fixtures/v2/count_recording.scenario.json). The same person may open and finish a count. Bind `issuerField` to the immutable authenticated issuer of the standing grant. The engine checks that the issuer differs from the counter, rechecks live authority on retries, matches the source key, consumes the subject and records an immutable observation. Keep balance changes and independent decisions outside those steps. Exercise a different actor, a revoked authorization, a mismatched source, a major difference and a retry. Confirm a denied attempt leaves the subject and any existing evidence intact.

A terminal archive that only withdraws operations may use the [restrictive stop declaration](../../crates/norn-authoring/README.md#close-a-thread-or-archive-a-revision). Keep completion costs, approvals and restoration outside it. Check the original grants and every remaining action on a pending proposal after archive.

## Typed Core (`@norn/authoring/v2`)

Produces `norn-core/1` (`RuleIR v3`, `ActionContract v2`, `EntityIR v2`).
[API](../../tools/norn-ts/src/v2/index.ts), [guide](../../crates/norn-authoring/README.md):
- [Commerce](../../fixtures/authoring_v2/commerce/commerce.ts): objects, ledgers, access.
- [Late fee](../../tools/norn-ts/templates/agent-v2/accepted.ts): Core rule (`norn-core/1`).
- [Domain examples](../../fixtures/authoring_v2/domain_examples): inferred inputs, guard revisions, schema upgrades.

### Display names, scores and refusal messages

Give an object a `title`, `description`, `titleProperty`, `summaryColumns` and `fields` where the default display would hide its meaning. On a view, use the names in `select`. Set `technical: true` for evidence keys and `hidden: true` to omit a field from normal presentation. These settings affect display only. Keep the marking and the read policy on every protected property. Titles and summaries use visible scalar fields.

```ts
export const byTeam = Norn.view(desk, {
  id: "by_team", from: Review, groupBy: ["team"],
  select: { team: row => row.team, score: Agg.avg("rating"), reviews: Agg.count() },
  title: "Customer ratings", titleProperty: "team", summaryColumns: ["score", "reviews"],
  fields: { score: { label: "Mean rating" } },
})
export const closed = Norn.refusal(desk, {
  code: "closed", status: "conflict", message: "This review is already closed.",
})
export const reasons = Norn.lexicon(desk, {
  id: "reasons",
  entries: [{ target: { kind: "refusal", code: "desk.closed" },
    label: { en: "This review is already closed.", ar: "هذه المراجعة مغلقة بالفعل." } }],
})
```

`Agg.avg` accepts required integer and decimal properties. It divides the exact total by the number of admitted rows and rounds once, half to even, to at least six decimal places or the input precision if higher. An empty ungrouped average is null. A grouped result has one row per present group. Keep currency and unit columns beside the measure, including in summaries. For ratios, aggregate the operands first.

A view with presentation or an average carries the stored monetary property's `currencySource` on direct and aggregate columns. Match that path to its projected field, which may have a different name. For a linked amount, project the currency through the same links. When grouping by an amount, group by and display its currency too unless the currency is fixed. Choose a title that can stand on its own. A quantity keeps its unit inside the result type and declares a dependency on the core unit catalog. Never infer units from a label or read additional values to format a result.

Use the stable code in callers and the `refusal:desk.closed` key in the installed label catalog. The optional message is static single-line public text, up to 256 UTF-8 bytes. Put details in the typed payload. A caller without disclosure authority receives no protected values. Visibility and internal errors keep generic messages. In a generated caller, `projectRefusal` returns the message for a declared refusal and a null payload when the reason is withheld. Use `refused` when handling a declared typed payload requires all its fields.

### Installed report pages

A typed screen can reuse a view from its pack. For the ratings view above, put the domain in `src/desk.ts` and the screen in `exact/ratings.screen.ts`. Reference the view export directly so admission can resolve each column without running application code.

```ts
import { Norn } from "@norn/authoring/v2"
import { UI } from "@norn/exact-studio/screens"
import { Review, byTeam } from "../src/desk.ts"

export default Norn.page({
  id: "ratings", title: "Customer ratings", source: Review, accent: "indigo",
  view: [
    UI.metrics(byTeam, { columns: ["score", "reviews"] }),
    UI.chart(byTeam, { label: "team", value: "score", kind: "bar" }),
  ],
})
```

Declare `sources: ["src"]` in the pack's `norn.json`. In the adjacent `studio.json` record the page, qualified object and file stems.

```json
{
  "format": "norn-studio-views/1",
  "pages": [{ "id": "ratings", "source": "desk.Review", "file": "desk", "screen": "ratings" }]
}
```

Use `norn add` at the project root and check the full project. The installed host binds each screen to an admitted view in that company's cell. A report adds no actions, roles or grants. See the [Work host contract](../../apps/studio/WORK-HOST.md#installed-view-pages) for available controls, mixed Work pages and release checks.

### Bounded list comparisons

Use [the list query example](../../crates/norn-cli/tests/fixtures/v2/list_queries.ts) to compare ordered inputs and keep grouped evidence consistent. The runtime budget remains 10,000 units per action rule.

- `E.at(items, index)` uses zero-based positions. A negative or missing position returns none. Convert a one-based ordinal with `ordinal - 1`. Items must be nonoptional.
- `E.hasKey(items, key)` checks for any matching scalar or tuple of record fields. Use `E.record` for a typed record key.
- `E.lookup(rows, key, ["owner"])` returns only the named fields of a unique match. A missing or ambiguous match returns none. Enforce uniqueness separately with `E.distinctCount(rows, ["token"]) === E.len(rows)` before using a fallback.
- `E.agreeBy(rows, ["group"], row => ({ when: row.active, value: row.owner }))` checks active owners by group. Only rows with a true condition contribute a label. All included labels within each group must agree. Empty groups pass, so check required evidence separately.

Inside an `E.fold` or `E.agreeBy` step, declare a repeated calculation once with `const` and return the step result. For example, compute `const position = row.page - 1` once and use `position` in both calls to `E.at`. The compiler emits one binding per iteration in declaration order. Write the callback inline. Use fresh names and keep conditional work inside its branch. Expressions imported from another module must not depend on resolving names in the caller’s scope. Each initializer runs for every row, including rows that the agreement condition excludes.

Use a direct bounded input or pinned property for indexed and grouped operations. Choose nonempty projections of required integer, boolean, text, currency or enum fields. Each query builds its index at most once per rule evaluation. Setup, probes and each selected label are metered. Check the reported bound and exercise the largest accepted input and the first rejected input.
