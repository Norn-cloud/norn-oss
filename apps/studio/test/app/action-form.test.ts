import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect } from "effect"

import type { ActionSummary } from "../../src/app/domain/ActionForm.ts"
import { ActionFormMessage, ActionFormState, actionFormFor } from "../../src/app/features/actions/ActionForm.ts"
import { NornCall } from "../../../../packages/norn-ui/src/index.ts"

const action: ActionSummary = {
  actionId: "shop.order.place",
  title: "Place order",
  objectKind: "shop.Order",
  objectIdField: "id",
  effect: "upsert_input_object",
  inputSchema: {
    type: "object",
    required: ["id", "lines"],
    properties: {
      id: { type: "string" },
      total: { type: "number", nornType: { kind: "decimal", scale: 2 } },
      lines: { type: "array", items: { type: "object", title: "Line", properties: { sku: { type: "string" }, quantity: { type: "integer" } } } },
    },
  },
  uiEffects: { irreversible: false, destructive: false },
}

const props = { scope: { orgId: "org_a", environmentId: "env_a" }, action, seed: { id: "o-1" } }

test("the form's call is the action itself", () => {
  const { screen } = actionFormFor("shop.order.place")
  expect(screen.calls).toEqual({ submit: { actionId: "shop.order.place", version: "current", capability: "shop.order.place" } })
  expect(screen.machine.transitions.filter((transition) => transition.from === "Sending").map((transition) => `${transition.on} -> ${transition.target}`)).toEqual([
    "accepted -> Committed",
    "refused -> Refused",
    "pending_approval -> AwaitingApproval",
    "network_failure -> Unanswered",
    "not_served -> Unanswered",
    "timeout -> Unanswered",
  ])
})

test("the form sends exactly what was typed and places the cell's refusal", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(actionFormFor("shop.order.place").screen.logic, props)
    s.send(ActionFormMessage.UpdatedField({ pointer: "/total", value: "12.50" }))
    s.send(ActionFormMessage.AddedItem({ pointer: "/lines" }))
    s.send(ActionFormMessage.AddedItem({ pointer: "/lines" }))
    s.send(ActionFormMessage.UpdatedField({ pointer: "/lines/1/sku", value: "B" }))
    s.send(ActionFormMessage.RemovedItem({ pointer: "/lines", index: 0 }))
    s.send(ActionFormMessage.UpdatedField({ pointer: "/lines/0/quantity", value: "3" }))
    s.send(ActionFormMessage.ClickedSubmit()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([
      { actionId: "shop.order.place", input: JSON.stringify("{\"id\":\"o-1\",\"lines\":[{\"sku\":\"B\",\"quantity\":3}],\"total\":\"12.50\"}"), deadlineMs: 15_000 },
    ])
    const diagnostics = [{ code: "law", message: "Quantity must be at most 2", pointer: "/input/lines/0/quantity" }]
    s.resolve(NornCall, { outcome: "refused", category: "precondition", code: "law.violated", message: "A rule refused this order.", diagnostics })
    const refused = s.model
    expect(refused._tag).toBe("Refused")
    if (refused._tag === "Refused") expect(refused.diagnostics).toEqual(diagnostics)
    s.send(ActionFormMessage.UpdatedField({ pointer: "/lines/0/quantity", value: "2" }))
    s.send(ActionFormMessage.ClickedSubmit()).resolve(NornCall, { outcome: "pending_approval", decisionId: "dec_9" })
    expect(s.model).toEqual(ActionFormState.AwaitingApproval({ decisionId: "dec_9" }))
  }).pipe(Effect.scoped, Effect.runSync))
