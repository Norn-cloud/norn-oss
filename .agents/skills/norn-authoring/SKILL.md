---
name: norn-authoring
description: Use for Norn projects, typed domain packs, policies, laws, connectors, source mappings, and apps on the installed Norn runtime. Covers norn.json, reuse, foundation anchoring, admission and signed readback. For screens use norn-ui-authoring. Engine and renderer development follow AGENTS.md.
---

# Author a Norn app

The rules, anti-patterns and known gaps are in the domain spec, `.ael/domain.k` in the engine checkout. This page is the short path.

First name who acts, in which organization and environment, what they may read and change, what is refused and what remains. Find the nearest `norn.json` and any pack lock. Run `norn version --json` and match the CLI and SDK to the project pins.

## Reuse, then declare

1. Search installed definitions and `norn-packs.json` for the object, action or rule. Each rule has one implementation.
2. Copy a pack with `norn add <id> --from <trusted-repository> --ref <commit>`. Preview with `norn pack diff` before `norn pack update`. Keep the lock and local edits.
3. Declare the smallest change that delivers the workflow. Edit source, never generated IR, OpenAPI or clients.

In this example a clerk requests leave in hours. An approver must be a different person.

```ts
import { E, Norn, T } from "@norn/authoring/v2"

export const leave = Norn.domain({
  namespace: "leave", version: "1.0.0", scope: ["org", "environment"], access: "leave.duties",
})

export const LeaveRequest = Norn.object(leave, {
  name: "LeaveRequest",
  implements: ["core.Process"],
  properties: {
    hours: T.decimal({ scale: 2, lo: "0.00", hi: "240.00" }),
    stage: T.enum(["asked", "approved"]),
    asked_by: T.text({ maxBytes: 256 }),
  },
  invariants: { positive: row => E.gt(row.hours, E.dec("0.00")) },
})

export const AlreadyDecided = Norn.refusal(leave, { code: "already_decided", status: "conflict" })

export const ask = Norn.action(leave, {
  id: "ask", access: "leave.duties", produces: { request: LeaveRequest },
  input: { hours: LeaveRequest.properties.hours },
  decide: ctx => ({ write: { request: {
    hours: ctx.input.hours, stage: "asked", asked_by: ctx.actor.id,
  } } }),
})

export const approve = Norn.action(leave, {
  id: "approve", access: "leave.duties", pins: { request: LeaveRequest }, refusal: [AlreadyDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.request.stage !== "asked", AlreadyDecided)],
    write: { request: { stage: "approved" } },
  }),
})

export const duties = Norn.access(leave, {
  id: "duties",
  grants: { clerk: [ask], approver: [approve] },
  separationOfDuties: [
    { kind: "independentActor", action: approve, resource: LeaveRequest, binding: "request", actorFields: ["asked_by"] },
  ],
})
```

## Write it like the business

- **Use fluent typed TypeScript.** Write domain-driven, Effect-style values: bounded domains, objects, lifecycles, actions, named refusals. Name each step with a `const` and compare with native operators. Use `E` only for what TypeScript cannot say exactly. Never write IR by hand.
- **State meaning, let the compiler infer plumbing.** Thresholds, currencies, roles, transitions and refusals are explicit. Write lists, versions and idempotency are inferred.
- **Anchor by meaning.** Set `"foundation": true`. Strict anchoring is on unless `norn.json` sets `"strictAnchoring": false`, which reports a warning. A courier is a `core.Agent`, a parcel a `core.Resource`, a payout a `core.Commitment`. `core.Process` is for work that moves through stages, not a default: a domain that puts most of its objects directly on `core.Process` is reported. Reuse a reported duplicate. Use `distinctFrom` only for records that are governed separately, with a reason that names the concrete difference; a heuristic warns when the reason has fewer than 20 characters or two specific words, though it cannot judge whether the reason is true.
- **Use actions for facts.** Stock, money, payouts, approvals and status change only through typed actions with balanced, append-only events.
- **Use `T.prose` for running text.** Type notes, briefs and messages as `T.prose({ maxBytes })`, up to 32,768 bytes, and grant the generated edit action with `Norn.edits(Object, "field")`. Each save replaces the whole field; edits by two people are not merged. Send `seen` with a save so that it is refused when the text has changed since it was opened. Without `seen`, the later save replaces the earlier one with no warning. Use `T.text` for names, codes and keys.
- **Put each rule in one place.** Always true is an invariant. A stop is a named refusal. Who may act is a grant. Who must differ is `separationOfDuties`. A screen enforces nothing.
- **Spend holds and approvals once.** Declare them affine or linear.
- **Keep amounts exact.** Use bounded decimals, a currency source and `T.link` instead of copied names.
- **Mark private data at its source** and grant reveal separately. Totals must not disclose withheld rows.

## Connect a source

Draft with `norn introspect` and review every field. Observations are read-only and keep their stable key, source, digest and times. A reviewed action turns one into a fact, and a correction appends.

- **Write source priority down.** For each field name the sources in order and the condition that overrides it. The SDK has no survivorship declaration yet, so put the order in the reviewed action and keep losing values as observations.
- **Ask about ambiguous matches.** Offer candidates with evidence and never link by similarity alone.
- **Quarantine bad rows in sight.** Show how many a figure leaves out. Missing means unknown, not zero.

Keep credentials and customer records out of reusable source.

## Check

```sh
norn fmt --check .
norn check
norn test --source . <scenarios>
```

Check the assembled project from its root. Older releases need explicit pack directories and `norn check --source . --json`. Break each new rule on purpose and confirm the refusal.

Use the existing signed session for reads, preflight and commit, or `withSignedCell` from `@norn/authoring/testing` for a disposable trial. Cover an allowed action with its receipt and reload, the wrong role, the same person approving, stale input, another workspace and a replay that returns the same receipt. Never borrow a stronger identity. A hosted change needs an authorized plan against the expected revision.

Apps, packs and SDK consumers have **no CI, no build and no separate frontend or login**. If the runtime lacks something, record a shared gap and leave the feature visibly unavailable. For screens follow [norn-ui-authoring](../norn-ui-authoring/SKILL.md).

Report what was admitted, sampled at runtime, proved or left unknown, with the assumptions of any proof.

Worked references in the engine checkout: `packs/README.md` for packs and `tools/norn-ts/examples/signed-project.ts` for a signed trial.
