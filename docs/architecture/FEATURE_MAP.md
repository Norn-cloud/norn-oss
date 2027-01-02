# Norn feature map

Statuses were reviewed at [`077b74e1a`](https://github.com/Norn-cloud/norn-oss/commit/077b74e1a28018b780f516ed8acab1b2b271f839), 26 December 2026. Rows that cite #800 or later also describe those newer changes. The [C4 architecture](C4.md) shows how the parts fit together. The [engine](../../.ael/engine.k) and [domain](../../.ael/domain.k) specs hold the checked rules and list what no check covers.

**Status labels.** *Live & Proven* means it runs and engine CI exercises it. It does not mean formally proved. *Wired / Needs Polish* means it works end to end but is off by default, lacks a screen or needs refinement. *Partial / Gap* means that a part is missing. *Planned* means that no working code exists here. The evidence column says which kind of evidence exists.

**Evidence classes**, strongest first: checked proof, exhaustive finite, structural (it does not compile otherwise), runtime enforced, sampled (tests), unknown.

## Core engine

| Feature | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Typed authoring to canonical IR | Live & Proven | Sampled, structural | `crates/norn-authoring`, `crates/norn-ir` |
| Admission of a whole model with a receipt | Live & Proven | Runtime enforced, sampled | `crates/norn-checker/src/receipt.rs`. A plan and its apply read each definition set once (#790) |
| Sealed identity and admission types | Live & Proven | Structural | `VerifiedPrincipal` and `AdmittedSet` have private fields (#756). The host authenticates the credential |
| Commit order: authorize, check, seal | Live & Proven | Structural for the step order, some checked proofs | `crates/norn-kernel/src/commit`. `Proposed::authorize` fixes the order and checks no grant. The grant check runs separately in `crates/norn-kernel/src/action_commit/v2_exec.rs` |
| Laws inherited from interfaces | Live & Proven | Runtime enforced, sampled | `crates/norn-kernel/tests/interface_laws.rs` (#772, #780, #783) |
| Harmless replay of a repeated command | Live & Proven | Runtime enforced, sampled, checked proof of the replay decision | `crates/norn-kernel/src/action_commit/v2_commit.rs` (#787). Repeating a processed call with a request to open its confidential result does not run the action again, but records another opening (#815) |
| Row and field disclosure, uniform denial | Live & Proven | Structural for the sealed types, sampled | `crates/norn-cell/src/disclosure`. End-to-end secrecy for every observer is unknown |
| Markings carried through types and extensions | Live & Proven | Runtime enforced, sampled | `crates/norn-api/tests/carried_markings.rs` (#771). `norn check` names a marking on a link, or on a field of a link, that has no effect (#779, #791) |
| Protected report openings | Wired / Needs Polish | Runtime enforced, sampled | `POST /v1/views/reveal` (#793). Up to eight views at one snapshot with a recorded reason. The first opening raises storage to version 17. Studio opens one view at a time |
| Project time zone | Live & Proven | Runtime enforced, sampled | `timezone` in `norn.json` (#765). A definition can declare its own zone. `norn check` refuses an action that uses today's date when neither supplies one, or when an installed pack's zone differs from the project's (#766). Yearly numbering, next-day timers and dated settings still use UTC when no zone is set |
| What-if forks, local engine | Live & Proven | Sampled. The protocol is also modelled in Spock | `crates/norn-cell/src/fork.rs` |
| What-if forks, hosted | Partial / Gap | Checked proofs of who may act, a fork's stages, what a fork may show, how far its time may move and when a change may be installed. Exhaustive bounded models of adoption, entry, time, rebase and promotion. Sampled against a real engine | `crates/norn-cell-rivet/src/{home,seat_core,fork_core,fork_entry,fork_promotion}.rs`, `crates/norn-api/src/{fork_access_core,fork_gate,fork_clock,fork_rebase}.rs`, `crates/norn-cell/src/{promotion_core,type_head_core,fork_clock_core,fork_rebase_core}.rs`, `formal/spock/fork_{adopt,enter,time,rebase,promote}.spock`, `scripts/ci/hosted-forks.ts`. A person enters a fork with the access they have in main now, narrowed by the fork's own rules. Tested definitions are promoted to main, never records. A fork's time moves only on request and runs its timers in order. Tested definitions move to a fork of a newer main |
| Erase a person's text | Partial / Gap | Checked proofs of a key's states, what is saved as personal text, when it is shown, what counts as a deleted key and that two places never share an encryption context. An exhaustive bounded model of writing, erasing and restoring, with a broken copy for each rule. Sampled against a real OpenBao | `crates/norn-cell/src/{subject_key_core,binding_core,personal_core,personal_seal,subject_keys}.rs`, `crates/norn-api/src/{key_service_core,text_release_core,personal,personal_erase,key_service}.rs`, `crates/norn-cell-rivet/src/personal_text.rs`, `formal/spock/crypto_shred.spock`, `scripts/ci/hosted-personal.ts`. Each record's text has a key of its own in OpenBao, and deleting the key erases every copy. Assumed: AES-SIV, and that OpenBao deletes what it says it deleted. Restoring both the cell and OpenBao to before an erasure brings the text back |
| Backup and restore with tamper refusal | Live & Proven | Sampled | `crates/norn-cell/src/restore.rs` |
| Full history check when a hosted cell opens | Live & Proven | Runtime enforced, sampled | `crates/norn-cell-rivet` (#796). The local engine keeps an optional checkpoint |
| Duplicate-concept refusal | Live & Proven | Runtime enforced, sampled | `norn check --forbid-structural-duplicates`, and one owner per declared `conceptId` (#760) |
| Correct L0 anchoring | Partial / Gap | Runtime enforced for presence and heuristics | Strict anchoring is on by default whenever `norn.json` is present (`strictAnchoring: false` opts out with a warning), with warnings for `core.Process` anchor collapse and thin `distinctFrom` waivers; semantic accuracy of an anchor or long waiver still cannot be judged |
| Live updates to clients | Wired / Needs Polish | Sampled | `NORN_LIVE_UPDATES_ENABLED`, off by default on the hosted runner |

## Formal verification

| Feature | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Verus proofs on shipped Rust | Live & Proven | Checked proof, per function | 74 modules listed in `crates/norn-skeleton-guard/verus-obligations.json` |
| Protocol models | Live & Proven | Exhaustive finite or bounded, of the model only | 21 specs in `formal/spock`, now with hosted fork adoption, entry and promotion, agent actor recovery, hosted approval, hosted timers (#758), the wake stored before a hosted save and the live change feed |
| Laws proved from the actions that write them | Wired / Needs Polish | Checked certificates for the supported fragment | `crates/norn-checker/tests/law_preservation.rs` (#757, #776). Text, lists, products, rounding and linked reads stay `Unknown`. The commit check stays on |
| Lean assurance core | Live & Proven | Checked proof of the promise definitions | `verification/assurance`. It does not prove the Rust code |
| Engine gate and boundary guards | Live & Proven | Runtime enforced in CI | `crates/norn-skeleton-guard` |
| Honest evidence report | Live & Proven | Runtime enforced | `verification/engine/report.py`. It reports every complete journey as `unknown` |
| Nightly deep checks | Partial / Gap | Failing | [Latest scheduled run](https://github.com/Norn-cloud/norn-oss/actions/runs/51867551621), on `b144b536c`: 10 of 12 jobs passed. `mutants-kernel-authz` stopped on a test time limit and `deep-property-dst` was cancelled after two hours. #795 cut the slow test from 147.7 s to 40.3 s in one run each. No nightly has run since |
| Interface layer proofs | Partial / Gap | No proof units | The `ui` layer in `verification/engine/contracts.toml` |
| Whole-release assurance | Partial / Gap | Unknown | `release_composition` is `not-implemented` |

## Actor types

| Actor | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Cell | Live & Proven | Sampled | `crates/norn-cell-rivet` |
| Analytics | Wired / Needs Polish | Sampled | Off by default, `/v2/analytics/` |
| Search | Wired / Needs Polish | Sampled | Off by default, hosted runner only, `/v2/search/`. Each query first indexes new saves and then checks live documents in batches (#762) |
| Agent | Wired / Needs Polish | Runtime enforced, sampled. Lease recovery is modelled in Spock | Off by default, `/v2/agents/`. Leases, renewal, handoff, revocation and proposals work, and Studio watcher jobs can use them (#761). Nothing publishes without a person. Live failover is untested |
| Solver | Planned | None | No actor exists |

## Data science, optimisation and mining

| Feature | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Governed Arrow snapshot views | Live & Proven | Runtime enforced, sampled | `crates/norn-olap-datafusion` |
| Weighted goals | Wired / Needs Polish | Runtime enforced, sampled | `POST /v1/goals/{goalId}/evaluate` (#773), with editable weights on the Studio Views page (#785, #789). It scores the current state. It does not search for a better plan or save weights |
| Staffing decision and apply | Wired / Needs Polish | Sampled | `POST /v1/views/{viewId}/decision` evaluates and `POST /v2/actions/{actionId}/apply-capacity` applies. No Studio screen |
| Seasonal forecast against a naive baseline | Wired / Needs Polish | Sampled | Engine only, no Studio screen |
| General solver | Planned | None | Earlier optimisation compilers were removed in #535 |
| General forecasting, anomalies, risk, survival | Planned | None | Removed in #535 |
| Process mining, variance, causal, blast radius | Planned | None | Removed in #535. Some route names remain without a working compiler |

## Connectors and deployment

| Feature | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Odoo | Partial / Gap | Sampled on recorded responses | `registry/packs/odoo`, `fixtures/packs/odoo-rest`. No live connector |
| ERPNext | Partial / Gap | Sampled on recorded responses | `registry/packs/erpnext`, `fixtures/packs/erpnext-rest`. No live connector |
| Shopify, Stripe, Google Sheets | Partial / Gap | Sampled on synthetic records | `registry/packs`. No live connector |
| Postgres | Planned | None | No connector code |
| Zoho, QuickBooks | Planned | None | Reference entries in `registry/standards` only |
| WhatsApp | Planned | None | No connector code |
| Document reading (OCR) | Partial / Gap | Sampled | An example adapter in `packs/lake-intent` |
| Self-hosted binaries | Live & Proven | Sampled | Linux x86-64 release files for `norn` and `norn-cell-rivet`, with checksums |
| Customer AWS package | Planned | None | No container image, Terraform or Helm |

## Workspace: Studio, Omniview, agent overlay

| Feature | Status | Evidence | Where, and what is missing |
|---|---|---|---|
| Rooms, threads and mentions | Wired / Needs Polish | Sampled | `apps/studio/test/studio-rooms.test.ts` |
| Inbox and approvals | Wired / Needs Polish | Sampled | An acceptance is tied to the evidence the reviewer was shown (#770) |
| Forks and compare in Studio | Wired / Needs Polish | Sampled | `apps/studio/test/studio-crdt-forks-views.test.ts` |
| Pinned artifacts and shared boards | Wired / Needs Polish | Sampled | `apps/studio/test/studio-board-bots.test.ts` |
| Work import | Wired / Needs Polish | Sampled, 400 seeded cases | `apps/studio/test/work-import.test.ts`. A started import stays open until its result is read (#794) |
| Studio checks in CI | Live & Proven | Runtime enforced in CI | A path-filtered `studio` job in the required gate (#785), design token and native surface gates (#764), clearer admission failures (#792) |
| Prebuilt business apps | Partial / Gap | Sampled | Example packs in `apps/studio/packs`. Saved lists and dashboards need more work |
| Omniview | Planned | None | Design requirements only |
| Ambient steerable agent overlay | Planned | None | Room bots, leases and an executor exist to build on |

All eight Studio features in `registry/features` are marked `partial` by the repository itself.
