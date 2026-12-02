import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { Decision } from "../../src/app/domain/Decisions.ts"
import { DecideDecision, DecideMessage, DecideState } from "../../src/app/features/decisions/DecideDecision.ts"
import { NornCall } from "../../../../packages/norn-ui/src/index.ts"

const decision = Schema.decodeUnknownSync(Decision)({
  id: "dec_1",
  run: { id: "run_1", generation: "1", state: "waiting" },
  flow: { ruleId: "ops.refund.flow.rule", version: "1", title: "Refunds" },
  step: { id: "approve", label: "Approve the refund" },
  question: "Refund order o-1?",
  risk: "low",
  options: [
    { id: "yes", label: "Refund", scope: "run", effect: { binding: "refund" } },
    { id: "no", label: "Decline", scope: "run", effect: { binding: "decline" } },
  ],
  agentPick: "yes",
  requestedAtMs: "1000",
  expiresAtMs: "999999999",
})

const props = { scope: { orgId: "org_a", environmentId: "env_a" }, decision, nowMs: 5000 }

test("the decision screen declares its call and where each answer leads", () => {
  const { machine, calls } = DecideDecision
  expect(calls).toEqual({ decide: { actionId: "norn.decision.decide", version: "1", capability: "norn.decision.decide" } })
  expect(machine.initialStateId).toBe("Choosing")
  expect(machine.transitions.filter((transition) => transition.from === "Sending").map((transition) => `${transition.on} -> ${transition.target}`)).toEqual([
    "accepted -> Decided",
    "refused -> Refused",
    "pending_approval -> AwaitingApproval",
    "network_failure -> Failed",
    "not_served -> Failed",
    "timeout -> Failed",
  ])
})

test("deciding sends the choice and note once and follows the cell", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(DecideDecision.logic, props)
    s.send(DecideMessage.PickedChoice({ choice: "no" }))
    s.send(DecideMessage.UpdatedNote({ note: "Out of policy" }))
    s.send(DecideMessage.ClickedDecide()).keepPending(NornCall)
    expect(s.model).toEqual(DecideState.Sending({ choice: "no", note: "Out of policy" }))
    expect(s.pending.map((run) => run.command.args)).toEqual([{ actionId: "norn.decision.decide", input: JSON.stringify({ id: "dec_1", choice: "no", note: "Out of policy" }), deadlineMs: 15_000 }])
    s.resolve(NornCall, { outcome: "refused", category: "invalid", code: "decision.note_too_long", message: "The note is too long.", diagnostics: [{ code: "too_long", message: "At most 500 characters", pointer: "/note" }] })
    expect(s.model).toEqual(DecideState.Refused({ choice: "no", note: "Out of policy", kind: "refused", reason: "The note is too long.", diagnostics: [{ code: "too_long", message: "At most 500 characters", pointer: "/note" }] }))
    s.send(DecideMessage.UpdatedNote({ note: "Policy" }))
    s.send(DecideMessage.ClickedDecide()).resolve(NornCall, { outcome: "timeout" })
    expect(s.model).toEqual(DecideState.Failed({ choice: "no", note: "Policy" }))
    s.send(DecideMessage.ClickedRetry()).resolve(NornCall, { outcome: "accepted" })
    expect(s.model).toEqual(DecideState.Decided({ choice: "no" }))
  }).pipe(Effect.scoped, Effect.runSync))

test("a risky choice is confirmed first, and someone else deciding first is final", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(DecideDecision.logic, props)
    s.send(DecideMessage.PickedChoice({ choice: "yes" }))
    s.send(DecideMessage.ClickedReview())
    expect(s.model).toEqual(DecideState.Confirming({ choice: "yes", note: "" }))
    s.send(DecideMessage.ClickedConfirm()).resolve(NornCall, { outcome: "refused", category: "conflict", code: "decision.resolved" })
    expect(s.model).toEqual(DecideState.Refused({ choice: "yes", note: "", kind: "resolved", reason: "Someone else decided this first.", diagnostics: [] }))
    s.send(DecideMessage.RequestedCloseUntouched())
    expect(s.model).toEqual(DecideState.Closed())
  }).pipe(Effect.scoped, Effect.runSync))

test("closing with a choice made asks first", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(DecideDecision.logic, props)
    s.send(DecideMessage.PickedChoice({ choice: "no" }))
    s.send(DecideMessage.RequestedClose())
    expect(s.model).toEqual(DecideState.Leaving({ choice: "no", note: "" }))
    s.send(DecideMessage.ClickedStay())
    expect(s.model).toEqual(DecideState.Choosing({ choice: "no", note: "" }))
    s.send(DecideMessage.RequestedClose())
    s.send(DecideMessage.ClickedLeave())
    expect(s.model).toEqual(DecideState.Closed())
  }).pipe(Effect.scoped, Effect.runSync))
