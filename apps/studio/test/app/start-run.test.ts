import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { RunApproved, RunApprovedMessage, RunApprovedState } from "../../src/app/features/decisions/RunApproved.ts"
import { StartRunMessage, StartRunScreen, StartRunState } from "../../src/app/features/runs/StartRun.ts"
import { NornCall } from "../../../../packages/norn-ui/src/index.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }

test("starting a run keeps one run id across a lost answer", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(StartRunScreen.logic, { scope, flow: "ops.refund", label: "Run", variant: "primary" })
    const ready = s.model
    if (ready._tag !== "Ready") throw new Error(ready._tag)
    s.send(StartRunMessage.ClickedStart()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([{ actionId: "norn.run.start", input: JSON.stringify({ flow: "ops.refund", runId: ready.runId }), deadlineMs: 15_000 }])
    s.resolve(NornCall, { outcome: "network_failure" })
    expect(s.model).toEqual(StartRunState.Unanswered({ runId: ready.runId }))
    s.send(StartRunMessage.ClickedStart()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([{ actionId: "norn.run.start", input: JSON.stringify({ flow: "ops.refund", runId: ready.runId }), deadlineMs: 15_000 }])
    s.resolve(NornCall, { outcome: "refused", category: "precondition", code: "run.flow_not_found", message: "No such flow." })
    expect(s.model).toEqual(StartRunState.Refused({ reason: "No such flow." }))
  }).pipe(Effect.scoped, Effect.runSync))

test("an approved call runs exactly as it waits", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(RunApproved.logic, { scope, action: "ops.refund.issue", encodedInput: "{\"amount\":10.50}", idempotencyKey: "key-1" })
    s.send(RunApprovedMessage.ClickedRun()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([{ actionId: "norn.decision.run_approved", input: JSON.stringify({ action: "ops.refund.issue", encodedInput: "{\"amount\":10.50}", idempotencyKey: "key-1" }), deadlineMs: 15_000 }])
    s.resolve(NornCall, { outcome: "accepted" })
    expect(s.model).toEqual(RunApprovedState.Ran())
  }).pipe(Effect.scoped, Effect.runSync))
