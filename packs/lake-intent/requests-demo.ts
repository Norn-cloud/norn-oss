import assert from "node:assert/strict"
import { cell } from "./cell.ts"
import { submitRequest } from "./requests.ts"

await cell(async (_request, reviewer, { requester: transport }) => {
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
    input: { title: "Synthetic transfer" },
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
  console.log("Signed create-only request submission, retry receipt and checked readback passed.")
})
