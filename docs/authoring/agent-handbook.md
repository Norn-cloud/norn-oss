# Authoring handbook

## The project is the unit of admission

Start with the installed CLI and the nearest `norn.json`. Set `scope.orgId`, `scope.environmentId` and the relative `sources` directories. Set `"foundation": true` or name `basePacks`. A project with a `norn.json` is checked with strict anchoring by default (except for self-contained artifact bundles carrying their own base) unless the file sets `"strictAnchoring": false`, and that opt-out reports the warning `anchoring.policy.strict_opt_out`. Reuse an [editable pack](../../packs/README.md) before introducing a second definition of the same concept.

Set `timezone` in the project's `norn.json` to the IANA zone whose calendar day the business uses, such as `"Africa/Cairo"`. Every `Norn.domain` that declares no `timezone` takes it, including those in installed packs, so `ctx.today` and yearly numbering follow the same day. A domain that declares its own `timezone` keeps it. Without either, `norn check` on a project refuses every action that uses `ctx.today`. It also refuses such an action in an installed pack whose domain fixes a zone other than the project's: remove the zone from the pack. Compiled JSON sources do not take the project zone, so an action there must already name one. The check covers `ctx.today` in the actions of the checked sources, not in base packs or with `--artifacts`; yearly numbering and next-day timers without a zone still count in UTC. Changing the zone changes the compiled definitions, so review and publish it like any other change. Older CLI builds silently ignore this key, and an older host refuses the next generated number after the zone changes, so upgrade both first. Existing number counters continue in the new zone.

- Run `norn check` to assemble the project. From an installed source pack, a matching parent lock selects the consuming application. An independent nested project keeps its own manifest. A confined workspace search stops at its boundary. Older versions require `norn check --source .` at its root and explicit source directories for installed packs. Use `norn check --source <path> --org <org> --env <env> --foundation` for a standalone source.
- A qualified pin such as `pins: { shift: "roster.Shift" }` uses the declared fields of that object across the project's selected sources. Its optional dates, bounds and markings still apply. Independent packs can reuse local TypeScript names. Use an explicit import for a TypeScript binding, an inherited object or an owned row. Actions and their access policies must belong to the same connected set of modules.
- Source paths in compiled definitions are relative to the owning project. The same source selection, scope, bases and checker options produce the same receipt when a checkout moves. A previously recorded absolute source path can cause a one-time change. Inspect the definition plan before applying it.
- An explicit file, directory or artifact bundle keeps its own input selection. An explicit `--source` input outside any `norn.json` tree runs without the default strict anchoring or project layout check even when invoked from inside a project, whereas an unconfined `--artifacts` input falls back to the working directory's `norn.json`; self-contained artifact bundles that carry their own base skip the default strict anchoring and structural-duplicate checks unless `norn.json` sets `"strictAnchoring": true` or `--strict-anchoring` / `--forbid-structural-duplicates` is passed; explicit CLI flags always apply. Inside a locked source pack the consuming project supplies the default scope, base packs, anchoring rules and layout checks. A selected pack directory still uses its own source list. Layout checks examine siblings, including hidden directories. `NORN-PROJECT-UI` identifies independent frontends: HTML, JSX and TSX files, framework imports or dependencies, and `.forma` or `.contract` renderer source. Renderer source is accepted in locked source packs and in the shared renderer itself, whose `norn.json` sets `"renderer": true`. That key also accepts the runtime modules `bun:sqlite`, `node:sqlite` and `node:http`, and `norn check` reports it as the warning `project.policy.shared_renderer`. `NORN-PROJECT-CI` identifies downstream workflow files, container and Compose files, Cargo and Go manifests, Rust sources, Makefiles, justfiles, Taskfiles and package scripts that run Cargo, Docker, Podman or Make. `NORN-PROJECT-STACK` identifies Python files, notebooks and manifests, and imports or dependencies that bring a separate database client or web server. `norn check`, `norn compile` and source-based `norn test` all run the layout check. Findings include project-relative paths. The checker skips Git internals, installed dependencies, local Norn state and Cargo target directories bearing a cache signature. It ignores `node_modules` without opening it, refuses symlinks in traversed paths, and limits traversal and parsing.
- This is a structural check of local files. Dynamic code can evade static detection. A remote cell that sees only compiled artifacts cannot attest to the repository layout. The host still enforces admission, scope and permissions.
- Set `conceptId` on a `Norn.object` that owns a canonical concept, for example `conceptId: "canon.Party"`. Two declarations of the same ID conflict whenever their scopes can overlap. A scope that omits a dimension applies to all values of that dimension. Different workspaces can own the same ID independently. Repeated imports must agree on artifact ID, version and canonical digest. A second owner fails with `object_type.validation.concept_conflict` even with a `distinctFrom` waiver. Use a namespaced `objectTypeExtension` for additive fields or links. A subtype does not inherit the ID. Omitted IDs make no ownership claim. The check cannot establish registry authority or detect synonyms assigned different IDs.
- Run `norn check --forbid-structural-duplicates` to compare non-trivial objects across the selected project and its bases. Strict anchoring enables this check too. Names and declaration order can change without changing an object’s shape. The checker compares typed fields, identities, links, invariants and lifecycle structure. It includes visible extensions. When authoring types are available on just one side or an extension supplies only EntityIR fields, the checker compares the common structure, retains known type constraints and reports `comparisonBasis` as `entity_ir`. It also flags close matches with at least four members on each side and at least 90% structural overlap. This is a reuse check and cannot establish business equivalence.
- When `NORN-STRUCTURAL-DUPLICATE` names a pair, reuse the existing object or extend an applicable base. Where two independently governed records really share a shape, document the concrete difference in at least 20 characters on the proposed object with `distinctFrom: [{ target: "inventory.Batch", reason: "Inspection samples have a separate retention policy." }]`. A heuristic reads the reason: it needs at least 20 characters and two specific words, so "a separate custom object" exempts nothing and is reported as `anchoring.domain.thin_waiver`. The heuristic cannot tell whether a longer reason is true, so review it. A declaration on an installed base cannot exempt a new copy. If comparison is incomplete, strict checking reports `structural.analysis.unavailable`.
- When at least three object types with different fields or lifecycles, and at least three quarters of a domain, implement only `core.Process`, the checker warns with `anchoring.domain.anchor_collapse`. Keep `core.Process` for records that are processes, and anchor each other type to the interface that states what it is.
- Generate a client when needed with `norn compile . --client-out generated/norn.ts`. Check behavior with `norn test --source . <scenario-file-or-directory>`. For a live change, use the authorized cell plan, expected revision, signed readback and replay. A passing scenario covers only the cases it runs.
- The app uses shared UI and authenticated bindings to read installed definitions and invoke actions. Change the installed definitions when the renderer already supports the interaction. If a capability is missing, isolate the shared runtime change and continue checking the model independently. No per-app frontend, login, build or CI is required.

For a signed local example, see [purchase request approval](../../tools/norn-ts/examples/signed-project.ts).
The disposable test issuer exercises the native runtime and typed transport.
It cannot establish that a deployed tenant has the right session or permissions.

## Install into an existing cell

Use an authorized plan and apply against the same revision. A definition change can carry up to 8 MiB including the request envelope on a host and CLI with this support. Older versions can refuse at 1 MiB. Initial provisioning stays at 1 MiB. Action limits are independent. If the change is larger, select a smaller dependency-complete app or prepare separately admissible revisions. Do not truncate definitions.

A durable cell retains its original foundation on restart. Passing a different `--base` does not replace it. Confirm the foundation is present before installing a dependent app. If a legacy cell lacks it, preserve the ledger and stop for an authorized migration. Never put trusted definitions in a tenant change or remove diagnostics to force an installation.

A refused artifact set can block strict anchoring analysis. Resolve the original admission findings and check the whole project again. The absence of a completed anchoring report cannot establish that the graph is anchored.

## Before a new engine version

Check the installed definitions with the new CLI while the old version still serves them. Save the answer of `GET /v1/definitions` as an admin. Pass the file to the new CLI with the organization and environment of the cell:

```sh
norn check --artifacts installed.json --org <ORG> --env <ENV>
```

The file holds the app definitions and their foundation. The check uses that foundation, also inside a project with `foundation: true`. Pass the whole answer: a list of its artifacts alone does not say which of them are the foundation. Correct what the check reports and run it again until it reports no error, because one error can hide another. Do not upgrade before that. `access.scope_conflict` and `access.unapplied_read` matter most: a cell that already holds such rules refuses every read and action after the upgrade. `norn serve` names the reason at start. An admin or owner can still plan and apply corrected definitions in that state, and access returns when they are installed.

A type carries the markings of every type it extends, every interface it implements and their parents. A property also carries those of its shared property type. A marking counts wherever it is stated: in `objectType`, in the type's `norn.v2` form or in an extension. Reads, actions, views and the check before an install apply markings the same way.

`access.inherited_marking` names a marking that a type carries from elsewhere when a role reads its records without the value, when no role reads them, or when an action or a view uses it. It lists those roles, actions and views. State the marking on the type as well, in both forms, if that is right. Give a role the right to reveal it if the role needs the value.

Four findings refuse a new definition. `v2.ifc.flow` names an action or view that would copy a marked value to a place without the marking. For actions it also counts the rules that a type gets from the types it extends and the interfaces it implements. If an action only creates and changes records, no new record gets an automatic link, and each field the action writes has the markings of every record type it binds, a rule on a new record that reads a written field counts with the value written into it, without the marking of the whole type. That marking still counts for a rule that uses `exists`, and for every rule of an action if the slice of the action or of one of its rules names a record that the action doesn't bind, such as a linked one. A new record gets an automatic link if its type, or a type it extends, declares a link to a type of which the action binds exactly one record that already exists. If one of these rules or a rule of the type itself can't be read, or an interface is declared twice in the base, `v2.core.admit` names it. `v2.decision.marked` names an action whose mandate or count reads a marked field; use an unmarked field. `v2.definition.unreadable` names a part of a `norn.v2` form that is not written as expected, or a marking on a link or on a field of a link, also when a field in the links of an object type or of an extension uses a shared type with a marking: such a marking has no effect and doesn't hide the link, so mark a field of the type, the type or its interface, and use a type without a marking for the field of the link. It also names an interface that isn't declared or that extends itself, and an interface law whose rule doesn't have the id of the law or whose slice holds anything but the record itself. `artifact_set.marking.unknown` names a marking that no definition declares. If a cell already holds such a definition, it starts and accepts other changes. `norn dev` and `norn serve` name the part in the start log, also when it belongs to the base the cell was created with. An install doesn't replace that base, so a fault in it, and what it hides or refuses, stays. For other definitions, until an admin or owner installs a corrected definition, a named action or view stays refused, and a type or a field of a type with an unreadable or unknown marking stays hidden, and its actions apply the laws of all declared interfaces that it reaches. A change to that definition that keeps the fault is refused.

`v2.ifc.flow` also names an action if a marked value can decide whether it saves anything:

- The value is written to a status, a key, a field that an access rule, a review or a `unique` or `noOverlap` rule reads, or a field whose type, form or limits don't take every value the rule can give. Write only values the field always takes. A copy is fine if the field has the same type and limits, or takes every value of the type the source is read as.
- The value decides the target of a link. Use a record that the action binds.
- A rule reads the value as a type that doesn't hold everything the field can store, or as always present behind a link that can be missing. Read it as the type of its field, and as optional behind such a link. A stored timestamp always counts as readable.
- The action changes a marked status of a saved record. Mark the whole type instead.

Where the action can have a `confidentialOutcome`, naming the marking there also settles the first and the third.

A marking also applies to the records that were saved before it was added, in every version of them. It stays until an action declassifies the exact version of the record. A change that would drop a marking is refused. If a type was removed and still has saved versions, it has to come back with the markings it had, and a marked field has to come back with its marking, unless the whole type now has that marking. One exception lets you correct a definition: a marking that came only from a part that could not be read, or that no definition declares, may go. The plan then warns with `defs.marking_dropped` and names the type and the field. Records saved while it applied keep it.

If a change adds a marking to a type that has or ever had records, the plan warns with `defs.marking_on_saved_records`. If the first record is saved between the plan and the change, only the answer to the change says it. From then on the cell needs a release that reads storage version 15. An older release refuses to open it and says so. An older release also refuses a backup that holds commits written this way, before it restores anything. The cell can also write commits this way without a warning. So don't rely on a backup made after the upgrade to go back to the older release. Make a backup right before every upgrade. An older release applies markings by its own rules, so go back only with that backup. Don't open the upgraded cell with an older release.

If a change adds a marking to a type with records and actions installed now or earlier may have saved the marked values to other fields, the plan also warns with `defs.marking_on_copied_values`, once for each type. It names the fields that may hold values copied from, calculated from or compared with the marked ones and where those values came from, but doesn't mark them: state the marking there too if the fields need it. It then names the fields that were saved only if a rule on the marked values allowed it, with the marking, because they can still tell something about them. The list names fields only. It leaves out fields that a rule only read, conditions that only decided whether an action could run, and copies that a person typed, unless a rule compared them with a saved value, and copies that a connector made or that were written without an action. Actions, types and earlier definitions that could not be checked are named, but at most 20 ranges of definition versions: the versions after that are counted. If the definitions change while the plan is made, the plan is refused with `defs.stale`.

If a type is marked as a whole and has links, an action that makes or changes a link from or to its records can be refused. Saved links stay. `norn check` names such types with `access.marked_links`, and the plan warns with `defs.marking_on_linked_records` when the type already has saved links. Before an upgrade, run `norn cell restore --mode diagnose` with the new release on a copy of the cell file: it names the types that this release marks as a whole, and how many saved links each has. If only a part of the cell's history can be proven, it says so and counts no links. Add `--try-restore DIR` to also restore the copy into a scratch file in that directory: it says how far a restore gets, names the commit that stops it, and deletes the file. It fails if the restore stops or covers only part of the history. DIR holds full, readable copies of the cell meanwhile, and they stay behind if the process is killed, so give it the same protection as the cell file and enough free space. `norn cell backup --try-restore DIR` does the same for the backup it has just written. If a restore stops, `--through N` restores up to an earlier commit, from the cell file or from the backup directory, and the report says how many later commits are left out. Any definition, marking or access changes made after commit N are left out too, so make them again before anyone uses the restored cell. If a type still needs new links, mark only the fields that need it.

`norn cell backup` writes the column default of every table into the backup. A restore, from the cell file or from the backup, gives each field that was added with a default exactly what the original holds. If the original's default for a field isn't stated, can't be read, or means something else than the definition's, the restore stops, names the type and the field, and writes no cell file. A backup from an earlier release doesn't hold the defaults. If a restore needs one, it names the field, and a new backup of the original cell file is needed. `--try-restore DIR` lists these fields, and separately the added fields it can't compare because their type had no records at that commit. The hash chain doesn't cover column defaults, neither in the cell file nor in the backup, so protect both against changes. Earlier releases refuse a backup that holds the defaults.

Repeating an accepted action with the same key records nothing new. It returns the recorded result, with only the values the caller may see today. A caller who has lost the right to the action, or to a field that its `authority` reads, is refused.

Compile the sources with the new CLI as well. It refuses these declarations, which older versions accepted:

- An `abac` rule without a `resource` condition. State a condition or use `grants`.
- An `abac` rule beside a grant or role that gives the same role the same action or read on every record. Keep one of the two.
- A grant or `abac` rule in a policy that the action or object does not use. Move it to the policy that admits the action.
- An `abac` rule on an action that creates its primary record. Use `grants`.
- A `confidentialOutcome` that names a marking no object or property carries.
- A timer that starts an action with a `confidentialOutcome`. Let a person or a service start that action.
- A `confidentialOutcome` on an action that has a `unique` or `noOverlap` rule, or that writes a record type with a `noOverlap` rule. The engine refuses such an action as well.
- A read rule on a built-in record type.
- A rule or separation of duties entry that names an action or record type the definitions and their base do not declare. A cell that already holds one still starts and names it in its log, but refuses other definition changes until the policy is corrected.

A person can no longer call `/v2/analytics/range` in a hosted cell. Use an authorized question or view.

An action that creates a record answers `action.id_unavailable` for every id it cannot use. A caller that looked for `claim.already_produced` or `claim.already_consumed` after a create should look for that code.

An action whose save isn't confirmed can answer `action.save_unconfirmed` with `retryable: true`. The action may have been saved. Send the same request with the same idempotency key again, so it is not saved twice.

An action answers `commit.link_conflict`, `commit.link_read_conflict` or `commit.predicate_read_conflict` with `retryable: true` when a link or a list it used changed before it was saved. Nothing was saved. Send the same request again. An action with `confidentialOutcome` answers `action.save_unconfirmed` instead if the caller didn't ask to open the result.

The foundation no longer holds the `analytics.study.*`, `bi.certified_metric.*` and `data.quality_case.*` actions. No engine ran them. The record types stay. Declare your own actions on them with `@norn/authoring/v2`.

A rule that compares a field with the caller's own id (`{ principal: "subject_id" }`) needs a verified sign-in. `norn serve --oidc-issuer` and `--jwks-url` give one. `norn dev` and `--token-file` take the id from a header, so such a rule permits none of their callers. The start log and `norn check` name these rules, and so does the log of a hosted cell that accepts a shared token.

A server that accepts both signed tokens and a `--token-file` token refuses a header id without its kind. Send the id a signed token gives, `user:<id>` or `service:<id>`, so that one person has one id. The start log asks you to remove `--token-file` once no script uses that token.

An access rule is checked against the record as it was before the action, so an action that changes a field the rule uses can move the record out of the caller's own reach. Add a `refuse` rule where that must not happen.

## Reading an installed view

A view uses its explicit `access` policy or the domain default. The cell checks the source object and the selected policy on each request. The policy must grant the signed principal a read of that source. Reading a different object or holding a duty from another policy is insufficient. A grant on an action counts only where it produces a read rule for the source.

Keep necessary reveal and declassification grants in the selected policy. For example, a cashier may use the ordinary till list while a supervisor reads a separate variance report on the same records. Check both roles against the list, exact lookup and aggregate. After changing a policy, repeat the reads under the new permissions. Existing hand-authored view IR without a named policy retains the cell's ordinary read and disclosure checks.

A right to reveal a value doesn't put it in an ordinary answer. `GET /v1/views/{viewId}` leaves a protected column out and names it in `withheld`; `revealable` says whether the caller may open it. If a protected value decides which rows the view returns, their order or their groups, the whole view is refused with `view.reveal_required`, or with `view.withheld` if the caller may not open it. A value the view releases under a declared purpose that the caller holds counts as open; if that field is part of the type's unique key, the view must still be opened. A lookup by key answers a hit the caller can't see like an unknown key.

`POST /v1/views/reveal` opens up to eight views at one snapshot for a stated reason. It opens all of them or none, and the cell records the person, the reason, the views and the markings before it returns a value. Each call is recorded, also a repeated one. The same key with other views or another reason is refused. Saves during the opening don't disturb it. On a store with parallel reads, if the views take longer than ten seconds together, or too many reads are waiting, the call is refused with `object.read_expired` or `object.reads_busy`; nothing is recorded and no value is returned, so repeat it or open fewer views. A store without parallel reads has no such time limit, but a save during the opening can still end in `object.snapshot_moved`. Publish definitions before or after, not during the opening. A background job does the same under its own service account and needs the same right. A plan or a goal never opens a view: if one uses a protected value, it is refused with `view.withheld` or `goal.withheld`. After the first opening, an engine that doesn't know this record refuses the store. A backup made after that opening can't go back to the older engine either, so make one before you upgrade.

## Relationship checks

For projects using `relationshipReachability` in `norn.json`, pin release checks to a CLI build that enforces the policy. Older builds can silently ignore this key. Before upgrading or rolling back, check a negative fixture with an isolated object in a configured namespace. Require exit code 1 and the missing typed path diagnostic. Run the check on the whole project so all declared references are available.

Creating a link can disclose the identity or existence of a record. The cell checks the lineage of the decision and both endpoints at commit, including marked identity fields. This also applies when the compiler infers a link from a pin. Permission to reveal a value does not authorize declassification of a relationship. Keep the markings intact. When a workflow only needs to compare private evidence, pin the authorized records and check the subject and scope without adding a public association. Test the actual commit and a denied read.

## Separate recording from approval

For an authorized same-person blind count, use the [paired count example](../../crates/norn-cli/tests/fixtures/v2/count_recording.ts) with its [scenario](../../crates/norn-cli/tests/fixtures/v2/count_recording.scenario.json). The same person may open and finish a count. Bind `issuerField` to the immutable authenticated issuer of the standing grant. The engine checks that the issuer differs from the counter, rechecks live authority on retries, matches the source key, consumes the subject and records an immutable observation. Keep balance changes and independent decisions outside those steps. Exercise a different actor, a revoked authorization, a mismatched source, a major difference and a retry. Confirm a denied attempt leaves the subject and any existing evidence intact.

A terminal archive that only withdraws operations may use the [restrictive stop declaration](../../crates/norn-authoring/README.md#close-a-thread-or-archive-a-revision). Keep completion costs, approvals and restoration outside it. Check the original grants and every remaining action on a pending proposal after archive.

A save that sends `seen` back is refused when a field that the action's own rules read or write has changed for that person since they opened the record. A field that only the type's own rules read doesn't count, and neither does a record reached through a link: the type's rules are checked again when the action commits, so a raised limit doesn't stop a save that is still valid.

An action with a `review` clause is accepted against what the reviewer was shown: the claims in the evidence, the fields of the bound records that the action reads or writes, and the resulting values. If one of these changes, the reviewer reviews again. A value that changed and is back to what the reviewer saw doesn't count as a change. A resulting value computed from marked fields of the records, also through `Norn.declassify`, is named but not shown. A field on a linked record counts only through the result. If the action uses it only in a `refuse` rule, the acceptance stands as long as the rule still passes. A field used only by a type's invariant doesn't count either; the invariant is checked again when the action commits. If such a field must count, add it to the evidence as a claim. Marked evidence is first named without its content. Opening it is a separate, recorded step, and the acceptance records whether it was opened. An acceptance belongs to one person, one action and one evidence record, and lasts eight hours.

## Typed Core (`@norn/authoring/v2`)

Produces `norn-core/1` (`RuleIR v3`, `ActionContract v2`, `EntityIR v2`).
[API](../../tools/norn-ts/src/v2/index.ts), [guide](../../crates/norn-authoring/README.md):
- [Commerce](../../fixtures/authoring_v2/commerce/commerce.ts): objects, ledgers, access.
- [Late fee](../../tools/norn-ts/templates/agent-v2/accepted.ts): Core rule (`norn-core/1`).
- [Domain examples](../../fixtures/authoring_v2/domain_examples): inferred inputs, guard revisions, schema upgrades.

### Notes and other running text

Use `T.prose({ maxBytes })` for text that people write and revise, such as a note or a description. It holds up to 32,768 bytes. Use `T.text` for names, codes and keys. `T.option(T.prose(...))` and `T.protected(marking, T.prose(...))` work as for other types.

An action refuses with `core.out_of_range` if it writes a value outside the limits of the field: its type, `min`, `max`, `minLength`, `maxLength`, `pattern`, and the largest size in `maxBytes`. This holds for every field it writes, whether the field states its type itself or uses a shared one. Email and URI text and decimals that take their scale from another place are checked only for the kind of value, the length and `maxBytes`. If a field's type contains free JSON, the parts inside it are not checked. A saved value that the action leaves alone is not checked again, but a copy of it is, and so is every field of a row that the action saves through `ownedRows`. Before you narrow a limit, check the saved values: an action that reads one outside the new limit can refuse.

For public bounded numbers, write the arithmetic directly (`ctx.account.balance - ctx.input.amount`) instead of clamping with `E.min` or `E.max`: out-of-range writes already refuse with `core.out_of_range` and keep the law proof intact, whereas an outer clamp silently saturates and can drop the proof to unknown. On a marked field, an out-of-range refusal depends on the marked value and is refused at check time (`v2.ifc.flow`) unless the action declares `confidentialOutcome` or uses an intentional total clamp. Use `T.text({ maxBytes, nonBlank: true })` on object properties that must contain at least one non-whitespace character (for copying between two marked non-blank properties, bind both to a shared `T.named` type). Check future timestamps and dates directly against `ctx.now` and `ctx.today` (`ctx.input.at > ctx.now`, `ctx.input.day > ctx.today`).

```ts
export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["desk.Request"],
  properties: { code: T.text({ maxBytes: 32 }), note: T.prose({ maxBytes: 4096 }) },
})

export const floor = Norn.access(desk, {
  id: "floor",
  grants: { clerk: [open, Norn.edits(Ticket, "note")], lead: [open, Norn.edits(Ticket)] },
})
```

Each field gets its own action, here `desk.ticket.note.edit`. It pins the record as `record`, takes `text` and writes only that field. It refuses text equal to the saved text with `desk.prose_unchanged`. An empty optional field counts as empty text. An action that creates the record may leave a required field out; it then starts as empty text, unless `acceptReceipt` fills it.

Each save replaces the whole field; edits by two people are not merged. Send `seen` with the save, and it is refused when the text has changed since that person opened the record. Without `seen`, the later save replaces the earlier one with no warning.

The policy's `roles` may use every edit action of its domain. In `grants` and in the `actions` of an `abac` rule, `Norn.edits(Ticket)` names all of them and `Norn.edits(Ticket, "note")` names one. The right to another action never gives the right to edit text. `norn check` warns with `v2.prose.no_editor` when no role may edit a field, and when a role may edit a protected field but lacks its marking in `declassify` or `reveal`.

A protected field compares the new text with the saved text and releases only whether they are equal. Give each role that edits it the marking in `declassify`, and in `reveal` so that the role can read the text. A caller without `declassify` is refused, also on a direct call. The `declassify` right is not limited to editing: it covers every release of that marking, including releases in views and other actions. If no role has the marking in `declassify`, publishing fails with the error `v2.ifc.flow`. A field can carry one marking, its own or that of its object.

`NORN-V2-PROSE` refuses such a field as a unique key, a `noOverlap` key or bound, a naming series, a row key, `titleProperty`, an access condition, a requester or actor in maker-checker and separation of duties, one of the `immutableTerms` of a prior approval, or the actor, principal, issuer, scope or source key field of a count. It also refuses `T.prose` inside a list, a record or an action input. A subtype cannot redeclare an inherited `T.text` field as `T.prose`, or the reverse (`NORN-V2-EXTENDS`).

### Text about a person that can be erased

Use `T.personal({ maxBytes })` for text about the person a record stands for, such as a case note. It holds up to 16,382 bytes. Norn encrypts it with a key made for that one record before anything is saved, so the record, its history, its receipts, exports, forks and backups hold only the encrypted text. Erasing the person means deleting that key.

```ts
export const Person = Norn.object(care, {
  name: "Person",
  implements: ["core.Entity"],
  properties: { note: T.text({ maxBytes: 64 }), story: T.personal({ maxBytes: 2_000 }) },
})

export const rewrite = Norn.action(care, {
  id: "rewrite",
  pins: { person: Person },
  decide: ({ input }) => ({ refuse: [], write: { person: { story: input.story } } }),
})
```

Do not declare the input. An action that writes `input.story` to `story` takes it under that name, with the limit of the property.

- Only a write of its own input and a view column that shows it may name a personal property. `norn check` refuses every other use: a rule, a condition, a key, a title, a sort, a search, a mapping, a policy. It also refuses another property with the same name.
- Declare it in the type's own definition. A type with personal text cannot be extended by another type, and an extension cannot add personal text.
- A signed-in person saves it by calling the action directly in the live cell. Timers, approvals, imports and MCP tools answer `personal.not_here`, and a fork refuses it. Studio leaves such actions out of the tools it offers.
- A list or view shows the text to anyone who may read the field. An answer covers at most 100 people.
- Where the text cannot be shown, its place holds `{ "personal": "withheld" }`, or `"suspended"`, `"destroying"`, `"destroyed"` or `"erased"`. `"missing"` means the key is lost although nobody asked for an erasure, which can follow a restore. Live updates and MCP answers always say `withheld`; read the record again to get the text. History, receipts and exports hold the encrypted text as it was saved.
- The saved size shows roughly how long the text is, in steps of 64, 256, 1,024, 4,096 and 16,384 bytes. When it was written, by whom and for which record stay visible.
- Text that an installed version keeps in clear cannot become `T.personal`, and the reverse is refused too. Add a new property instead.
- What people write about someone in another field, in a chat or in an agent's proposal is not covered.

The cell needs a key service. See "Erase a person's text" in `crates/norn-cell-rivet/README.md`. `norn dev` and `norn serve` have none and answer `personal.not_here`.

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

### Weigh objectives against each other

`Norn.goal` combines up to eight measures into one score. Each objective names a `count` or `sum` column of an ungrouped view, its unit, and the amount of that unit that counts as one point. The weight is a whole number inside its declared bounds.

```ts
export const balance = Norn.goal(ops, {
  id: "balance",
  constraints: [someStops],
  objectives: {
    takings: { view: takings, column: "fares", unit: "EGP", per: "1000", direction: "max", weight: 4, minWeight: 0, maxWeight: 10 },
    driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 },
  },
})
```

Declare the laws and views above the goal. `constraints` lists row laws that already hold on every commit, so evaluating the goal does not check them again. Every objective view must use the goal's access policy. `POST /v1/goals/ops.balance/evaluate` takes `{"weights":{"takings":7}}` and returns each measure, its contribution and the score, where higher is better. It covers the rows the caller may read. If one objective is withheld, the whole goal is refused with `goal.withheld`.

### Who has active access

`Norn.membership` names the record type that says who works here. From then on every read, action and live page asks it first, before any role or grant:

```ts
export const members = Norn.membership(desk, {
  id: "members",
  on: Member,
  subject: "person",
  status: "status",
  active: ["active"],
  from: "starts",
  until: "ends",
  timezone: "Africa/Cairo",
  keepers: { property: "role", anyOf: ["owner"] },
  withoutRecord: ["service:importer"],
})
```

A caller needs one record whose `subject` is their id (`user:ada`), whose `status` is listed in `active`, and whose first and last day include today. Both days count, and an empty day sets no limit. A record with an empty status, or with a day that isn't in the calendar, gives no access. Everyone else gets `authz.no_active_access`. Until the first record of this type is saved, a caller with the `owner` role gets in without one and can change the declaration. Deleting every record later doesn't bring that back. If a restored workspace no longer says which type an older record had, that record counts as one of this type. A service account without a record of its own is judged by its responsible person, if its token names one. An account with a record of its own never gets in through someone else's: end the record to keep the account out, or delete it to let the responsible person decide again. `withoutRecord` lists callers that need no record, each by its full id.

- Save the first keeper's record right after you install the declaration.
- The properties the declaration reads can't carry a marking. Whoever changes it has to be allowed to read every record of the type. If a record keeps a marking from earlier, someone who may reveal it has to make the change.
- The same goes for every narrower type: its records are records of the declared type too.
- `status` can be the status of the type's lifecycle.
- The records can't be evidence that an action reviews.
- One record is enough. If people work in several companies in one cell, limit each company with its own rules as well.
- A workspace has one declaration. `norn cell plan` names the callers it knows who would lose access, if you may audit the workspace and read every record the installed declaration uses.
- At least one record of a keeper has to stay in force without a last day. Its `subject` has to be a person's id, which starts with `user:`. A change that would end the last one is refused.
- Only a keeper can change the declaration, or someone let in by an emergency start. Whoever starts the server with other definitions can change it too. Definitions that leave it out are refused.
- Once a record was saved, a new declaration needs a keeper as well, even if it names another type. A start that would leave none is refused: start with the installed definitions, or first save a record that the new ones name as a keeper.
- Plan and install a declaration at a quiet time. Other requests can wait longer the more members and saved action calls the workspace has. Try it on a copy of a backup first.
- The cell needs a release that reads storage version 19 from then on. An older release refuses the cell and its later backups. Make a backup right before you install the first declaration.
- To sign one person out everywhere in a workspace, an administrator or owner sends `POST /v1/cell/sign-ins:end` with `{"person": "user:ada", "reason": "left the company"}`. Their live connections close, and every sign-in issued up to 30 seconds later is refused. The same goes for services that act for them, such as their API keys. A later sign-in works again, so end their access record too if they should stay out.
- If nobody can get in, start the server with `--emergency-access user:ada --emergency-operator NAME --emergency-reason TEXT`. It lets one person in for eight hours and records who, by whom and why.

### Connector commands for outside services

An action's `commands` entry without a `functionBinding` waits in its connector's queue until a service does it. Each connector has its own queue, so one that stands still doesn't hold up another.

Grant both permissions for one connector each. `Norn.access` can't grant them, so put a compiled policy next to the TypeScript files, in a folder that `sources` names, for example `src/connectors.policy.json`. Use your own namespace, organization and environment. Conditions may only name roles:

```json
{
  "artifactId": "messaging.connectors.policy", "kind": "policy", "irVersion": "0.1", "version": "1.0.0",
  "namespace": "messaging", "name": "connectors", "lifecycle": "draft", "dependencies": [],
  "scope": { "orgId": "acme", "environmentId": "dev" },
  "provenance": { "source": "authoring_sdk", "sourcePath": "src/connectors.policy.json" },
  "payload": {
    "accessVersion": "0.1",
    "policyId": "messaging.connectors",
    "rules": [
      { "ruleId": "serve_mail", "resourceType": "norn.Connector", "actions": ["norn.serve:messaging.connector"],
        "scope": { "dimensions": ["org", "environment"] }, "allOf": [{ "role": { "anyOf": ["mail_worker"] } }] },
      { "ruleId": "settle_mail", "resourceType": "norn.Connector", "actions": ["norn.settle:messaging.connector"],
        "scope": { "dimensions": ["org", "environment"] }, "allOf": [{ "role": { "anyOf": ["operations"] } }] }
    ]
  }
}
```

Only a service account with a responsible person can serve, and only a person can settle. Whoever answers for a service account can't settle what it claimed, so give the settle permission to somebody else as well.

| Request | Body | Answer |
| --- | --- | --- |
| `POST /v1/connectors/NAME/work:claim` | `requestKey`, `leaseMillis` | `state` is `claimed` with `work`, `empty`, `busy` with `until`, or `needs_settlement` |
| `POST /v1/connectors/NAME/work:report` | `token`, `outcome` (`succeeded`, `failed`, `timed_out`, `unknown`), `value` | `recordedAt`, `repeated` |
| `GET /v1/connectors/NAME/work` | | `work` holds the open commands with their claims and reports, `compensating` those that wait for compensation; `attempts` holds earlier generations; `partial` is true when something was left out |
| `POST /v1/connectors/NAME/work:settle` | `operationKey`, `generation`, `revision`, `decision`, `note` | `settledAt` |

- A claim lasts `leaseMillis`, at most 15 minutes. Sending the same `requestKey` again while it lasts returns the same claim. Use a new key for the next command.
- Give `operationKey` to the other system as its idempotency key. It stays the same when a command is issued again.
- `work` holds only what the command declares: `operation`, `doctype`, `name` and `fields`. A marking added to a record later doesn't take back a command that already waits.
- Sending the same report again gives the first answer. A report after the claim ended is refused. The first one is kept as `evidence` for whoever settles the command, and a later `succeeded` takes its place. Other later reports aren't kept. Don't do the work again in that case.
- `failed` means that the other system surely did nothing. Report `unknown` when you can't tell.
- After `timed_out`, `unknown` or an expired claim the command is never tried again by itself, and the ones behind it wait. `decision` is `"reissue"`, `{"confirm": {"ok": true, "value": …}}`, `"require_compensation"`, later `{"compensated": {"ok": true}}`, or `"not_dispatched"` for a command that was never claimed. If an earlier generation is reported as done after the command was issued again, it waits for a person again: confirm that earlier `generation`, then mark the new one `not_dispatched`, or confirm it with `"ok": false` to let the new one go ahead. Everyone with the settle permission sees record names and reports of that connector.
- The list shows up to 100 entries in each of `work`, `compensating` and `earlier`, or up to 500 with `?limit=500`. If `partial` is true, settle the listed ones or raise the limit to see the rest.
- Take `generation` and `revision` from the list. If a report or evidence was recorded after you listed the work, settling answers `external.work_changed`. List it again before you decide.
- Commands that were queued before this release stay in the old queue. The list shows them under `earlier`, and they can only be marked `not_dispatched`, or confirmed after a restore.
- Settle every open command before you remove the last action that uses its connector. Without that action the settle permission is refused too.
- Once a cell has queued such a command, older releases refuse the cell.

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

### Values reported by several sources

Use `Norn.resolve({ ... })` in `decide` when several sources report the same value. Rank every source with `.prefer(first).fallback(next)` and finish with `.onConflict("review")` or `.onConflict("preferHighest", reason)`. Add `.when(sources, predicate, winner)` before the ranking for a rule that overrides it. Handle `outcome === "review"` explicitly because a review does not refuse the action. Amounts in different currencies go to review with the reason `"currency_mismatch"`, so read each amount directly from a property with a `currencySource`. See [Settle a value that several sources report](../../crates/norn-authoring/README.md#settle-a-value-that-several-sources-report) for the semantics and limits.

### Bounded list comparisons

Use [the list query example](../../crates/norn-cli/tests/fixtures/v2/list_queries.ts) to compare ordered inputs and keep grouped evidence consistent. The runtime budget remains 10,000 units per action rule.

- `E.at(items, index)` uses zero-based positions. A negative or missing position returns none. Convert a one-based ordinal with `ordinal - 1`. Items must be nonoptional.
- `E.hasKey(items, key)` checks for any matching scalar or tuple of record fields. Use `E.record` for a typed record key.
- `E.lookup(rows, key, ["owner"])` returns only the named fields of a unique match. A missing or ambiguous match returns none. Enforce uniqueness separately with `E.distinctCount(rows, ["token"]) === E.len(rows)` before using a fallback.
- `E.agreeBy(rows, ["group"], row => ({ when: row.active, value: row.owner }))` checks active owners by group. Only rows with a true condition contribute a label. All included labels within each group must agree. Empty groups pass, so check required evidence separately.

Inside an `E.fold` or `E.agreeBy` step, declare a repeated calculation once with `const` and return the step result. For example, compute `const position = row.page - 1` once and use `position` in both calls to `E.at`. The compiler emits one binding per iteration in declaration order. Write the callback inline. Use fresh names and keep conditional work inside its branch. Expressions imported from another module must not depend on resolving names in the caller’s scope. Each initializer runs for every row, including rows that the agreement condition excludes.

Use a direct bounded input or pinned property for indexed and grouped operations. Choose nonempty projections of required integer, boolean, text, currency or enum fields. Each query builds its index at most once per rule evaluation. Setup, probes and each selected label are metered. Check the reported bound and exercise the largest accepted input and the first rejected input.
