import assert from "node:assert/strict"
import { resolve } from "node:path"
import { createHttpTransport, NornRequestError } from "@norn/authoring/client"
import { type TestPrincipal, withSignedCell } from "@norn/authoring/testing"
import scenario from "../../../fixtures/examples/purchase-requests/tests/purchase-requests.scenario.json"

const project = resolve(import.meta.dir, "../../../fixtures/examples/purchase-requests")
const { org: orgId, env: environmentId, steps } = scenario
const identity = (actor: { userId: string; roles: string[] }): TestPrincipal => ({
  subject: actor.userId,
  role: actor.roles.includes("viewer") ? "viewer" : "member",
  domainRoles: actor.roles.filter(role => role !== "viewer" && role !== "member"),
})

function requestStatus(row: unknown) {
  assert(row && typeof row === "object" && "values" in row)
  const { values } = row
  assert(values && typeof values === "object" && "status" in values)
  return values.status
}

await withSignedCell({ project, orgId, environmentId }, async cell => {
  const read = steps.at(-1)
  assert(read?.type && read.id && read.expect.fields)
  const requester = identity(read.actor)
  const previous = cell.transport(requester)
  const approval = steps.find(step => step.idempotencyKey === "approval-allowed")
  assert(approval?.actionId && approval.input && approval.idempotencyKey)
  let receipt: string | undefined
  for (const step of steps) {
    if (step === read) break
    const { actionId, input, idempotencyKey, actor, expect }: (typeof steps)[number] = step
    assert(actionId && input && idempotencyKey)
    const transport = cell.transport(identity(actor))
    if (step === approval) {
      assert.equal(requestStatus(await previous.load(read.type, read.id)), "submitted")
      const preflight = await transport.preflight(actionId, { ...input, idempotencyKey })
      assert.equal(preflight.ok, true)
      assert.equal(requestStatus(await previous.load(read.type, read.id)), "submitted")
    }
    const result = await transport.submit(actionId, input, { idempotencyKey })
    if (expect.refusalCode) {
      assert(!result.ok)
      assert.equal(result.refusal.code, expect.refusalCode)
    } else {
      assert(expect.assertReceipt && result.ok && result.receiptHash)
      if (step === approval) receipt = result.receiptHash
    }
  }
  assert(receipt)
  assert.equal(requestStatus(await previous.load(read.type, read.id)), read.expect.fields.status)
  const other = createHttpTransport({
    baseUrl: cell.baseUrl,
    orgId: "org_elsewhere",
    environmentId,
    headers: () => ({ authorization: cell.authorization(requester) }),
  })
  await assert.rejects(other.load(read.type, read.id),
    (error: unknown) => error instanceof NornRequestError && error.refusal.code === "authz.denied")
  await cell.restart()
  await assert.rejects(previous.load(read.type, read.id), /Reopen the transport/)
  const reviewer = cell.transport(identity(approval.actor))
  const replay = await reviewer.submit(approval.actionId, approval.input, { idempotencyKey: approval.idempotencyKey })
  assert(replay.ok)
  assert.equal(replay.receiptHash, receipt)
  const creation = steps.find(step => step.idempotencyKey === "create-allowed")
  assert(creation?.actionId && creation.input && creation.idempotencyKey)
  const changed = await cell.transport(identity(creation.actor)).submit(creation.actionId, {
    ...creation.input, input: { ...creation.input.input, amount: "3500.01" },
  }, { idempotencyKey: creation.idempotencyKey })
  assert(!changed.ok)
  assert.equal(changed.refusal.code, "action.idempotency_conflict")
  const reopened = await cell.transport(requester).load(read.type, read.id)
  assert.equal(requestStatus(reopened), read.expect.fields.status)
})
