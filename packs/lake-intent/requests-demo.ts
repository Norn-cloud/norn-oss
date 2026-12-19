import assert from "node:assert/strict"
import { cell } from "./cell.ts"
import { submitRequest } from "./requests.ts"

await cell(async (request, reviewer, { requester: transport, restart }) => {
  const args = {
    kind: "leave",
    observation: "request-demo-1",
    start: "2026-12-26",
    end: "2026-12-27",
    priority: "routine",
    queue: "people",
  } as const
  const wrongActor = await reviewer.submit("requests.submit", {
    ids: { request: args.observation },
    input: args,
    idempotencyKey: "reviewer-wrong-role",
  })
  assert.equal(wrongActor.ok, false)
  assert.equal(wrongActor.refusal.code, "action.permission_denied")
  const wrongAction = await transport.submit("inbox.register", {
    ids: { target: "test-transfer" },
    input: { id: "test-transfer", title: "Synthetic transfer" },
    idempotencyKey: "requester-wrong-role",
  })
  assert.equal(wrongAction.ok, false)
  assert.equal(wrongAction.refusal.code, "action.permission_denied")
  await assert.rejects(submitRequest(reviewer, args), /Request refused/)
  const first = await submitRequest(transport, args)
  const replay = await submitRequest(transport, args)
  assert.equal(first.id, args.observation)
  assert.equal(first.receipt, replay.receipt)
  const stored = await transport.load("requests.Request", args.observation)
  assert.deepEqual((stored as { values: unknown }).values, {
    id: args.observation,
    kind: args.kind,
    observation: args.observation,
    start: args.start,
    end: args.end,
    priority: args.priority,
    queue: args.queue,
  })
  await assert.rejects(submitRequest(transport, { ...args, start: "2026-12-28" }), /Unavailable|Request refused/)
  await assert.rejects(submitRequest(transport, { ...args, start: "2026-12-25" }))
  assert.deepEqual(await transport.load("requests.Request", args.observation), stored)
  const forged = await transport.submit("requests.submit", {
    ids: { request: "misrouted" },
    input: { ...args, observation: "misrouted", queue: "accounts" },
    idempotencyKey: "reject-misrouted",
  })
  assert.equal(forged.ok, false)
  assert.match(first.receipt, /^sha256:[0-9a-f]{64}$/)
  const restored = await restart()
  assert.deepEqual(await restored.requester.load("requests.Request", args.observation), stored)
  assert.deepEqual(await submitRequest(restored.requester, args), first)
  await assert.rejects(submitRequest(restored.reviewer, args), /Request refused/)
  for (const role of ["observer", "reviewer"]) {
    const denied = await request("/v1/objects/requests.Request/" + args.observation, undefined, role)
    assert.equal(denied.code, "authz.denied")
    assert(!("values" in denied))
  }
  const conflict = await restored.requester.submit("requests.submit", {
    ids: { request: args.observation },
    input: { ...args, priority: "urgent" },
    idempotencyKey: "request-" + args.observation,
  })
  assert.equal(conflict.ok, false)
  assert.equal(conflict.refusal.code, "action.idempotency_conflict")
  assert.deepEqual(await restored.requester.load("requests.Request", args.observation), stored)
  console.log("Signed request, role refusals, readback and replay across restart passed.", first.receipt)
})
