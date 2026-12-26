---
name: norn-authoring
description: Use for Norn projects, typed domain packs, policies, laws, connectors, source mappings, and apps on the installed Norn runtime. Covers norn.json, reuse, foundation anchoring, admission and signed readback. For screens use norn-ui-authoring. Engine and renderer development follow AGENTS.md.
---

# Author a Norn app

Identify who acts, in which organization and environment, what they may read, what they change, what must be refused, and what remains afterwards. Then find the nearest `norn.json`, any pack lock, and the pinned CLI. Run `norn version --json`. Check that the installed CLI and SDK match the project pins before diagnosing source errors.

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

## Model rules

- **Anchor to the foundation.** Every object implements a foundation type (`core`, `rea`, `org`, `place`, `time`, `canon` and others) or links to one that does. Set `"foundation": true` and `"strictAnchoring": true`. If a structural duplicate is reported, reuse the existing object. Use `distinctFrom` with a reason only for records that are governed separately.
- **Use real links and units.** Use `T.link` rather than copied names, a currency source on every amount, decimals rather than floats, and explicit bounds.
- **Put each rule in one place.** What is always true is an invariant. When an action must stop is a named refusal. Who may act is a grant. Who must be someone else is `separationOfDuties`. Never enforce a rule in a screen.
- **Record movements as events.** Money and stock change through balanced, append-only postings in the same action. History, reconciliation and lineage depend on them.
- **Keep limits in the model.** Declare thresholds and currencies as settings or fields.
- **Mark private data at its source** and grant reveal separately. Check that totals do not disclose what rows withhold.

## Connect a source

Draft from samples with `norn introspect` and review every field. Give each external event one stable key, and keep its source, digest and times. Imported and extracted values are observations. They become facts through a reviewed action, and a correction appends rather than overwrites. Treat missing observations as unknown. Credentials and customer records stay out of reusable source.

## Check

```sh
norn fmt --check .
norn check
```

A CLI built with `--features scenarios` also runs `norn test --source . <scenarios>`. The default CLI leaves that command out.

Check the assembled project from its root. Confirm the scope, bases and installed packs. Older releases require explicit pack directories in the manifest and `norn check --source . --json`. Break each new rule on purpose and confirm the installed CLI refuses it.

Use the existing signed session for reads, preflight and commit. For a disposable loopback trial use `withSignedCell` from `@norn/authoring/testing` as in `tools/norn-ts/examples/signed-project.ts`. Cover an allowed action with its receipt and reload, the wrong role, the same person approving, stale input, another workspace, and a replay that returns the same receipt. Never borrow a stronger identity to make it pass. A hosted change needs an authorized plan against the expected revision.

For screens follow [norn-ui-authoring](../norn-ui-authoring/SKILL.md). Apps, packs and SDK consumers have **no CI, no build and no separate frontend or login**. If the runtime lacks something, record a shared gap and leave the feature visibly unavailable.

Report what was admitted, sampled at runtime, proved or left unknown. Name the assumptions of any proof.

In the engine checkout see `docs/authoring/agent-handbook.md`, `crates/norn-authoring/README.md`, `packs/README.md` and `fixtures/examples/purchase-requests`.
