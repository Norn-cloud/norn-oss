import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { ApproveRestatement, ApproveRestatementMessage, ApproveRestatementState } from "../../src/app/features/restatements/ApproveRestatement.ts"
import { Answered, NornCall } from "../../../../packages/norn-ui/src/index.ts"

const props = { scope: { orgId: "org_a", environmentId: "env_a" }, restatementId: "rst_1" }

test("the screen declares every state, the bound call and the lifecycle step it takes", () => {
  const { machine, calls } = ApproveRestatement
  expect(machine.initialStateId).toBe("Ready")
  expect(calls).toEqual({ approve: { actionId: "core.analytics.restatement.approve", version: "0.1.0", capability: "core.analytics.restatement.approve" } })
  expect(machine.states.find((state) => state.stateId === "Approving")).toEqual({ stateId: "Approving", role: "pending", awaits: { kind: "action", bindingId: "approve" }, deadlineMs: 15_000 })
  expect(machine.transitions.filter((transition) => transition.from === "Approving").map((transition) => `${transition.on} -> ${transition.target}`)).toEqual([
    "accepted -> Approved",
    "refused -> Refused",
    "pending_approval -> AwaitingApproval",
    "network_failure -> Unanswered",
    "not_served -> Unanswered",
    "timeout -> Unanswered",
  ])
  expect(machine.lifecycle).toEqual({ objectType: "core.analytics.Restatement", property: "status", syncs: [{ transitionId: "Approving--accepted", lifecycleTransition: "approve" }] })
})

test("approving runs the bound call once and follows the cell's answer", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(ApproveRestatement.logic, props)
    s.send(Answered.make({ call: "approve", answer: { outcome: "accepted" } }))
    expect(s.model).toEqual(ApproveRestatementState.Ready())
    s.send(ApproveRestatementMessage.ClickedApprove()).keepPending(NornCall)
    expect(s.model).toEqual(ApproveRestatementState.Approving())
    s.send(ApproveRestatementMessage.ClickedApprove())
    expect(s.model).toEqual(ApproveRestatementState.Approving())
    s.resolve(NornCall, { outcome: "refused", category: "precondition", code: "lifecycle.transition_not_allowed" })
    expect(s.model).toEqual(ApproveRestatementState.Refused({ reason: "The cell refused the approval (lifecycle.transition_not_allowed)." }))
    s.send(ApproveRestatementMessage.ClickedRetry())
    expect(s.model).toEqual(ApproveRestatementState.Ready())
    s.send(ApproveRestatementMessage.ClickedApprove()).resolve(NornCall, { outcome: "timeout" })
    expect(s.model).toEqual(ApproveRestatementState.Unanswered())
    s.send(ApproveRestatementMessage.ClickedApprove()).resolve(NornCall, { outcome: "accepted" })
    expect(s.model).toEqual(ApproveRestatementState.Approved())
  }).pipe(Effect.scoped, Effect.runSync))

test("a second approver's turn is its own state", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(ApproveRestatement.logic, props)
    s.send(ApproveRestatementMessage.ClickedApprove()).resolve(NornCall, { outcome: "pending_approval", decisionId: "dec_1" })
    expect(s.model).toEqual(ApproveRestatementState.AwaitingApproval())
  }).pipe(Effect.scoped, Effect.runSync))
