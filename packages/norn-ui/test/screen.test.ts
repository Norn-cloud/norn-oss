import { expect, test } from "bun:test"
import { Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { Answered, NornCall, widgetArtifact } from "../src/index.ts"
import { SubmitOrder, SubmitOrderMessage, SubmitOrderState } from "./submit-order.ts"

const options = { widgetId: "commerce.submit_order.widget", namespace: "commerce", version: "0.1.0", label: "Submit order", scope: { orgId: "org_demo", environmentId: "dev" } }
const committed = new URL("./fixtures/submit-order.widget.json", import.meta.url)

test("one declaration gives the machine the checker reads", () => {
  const { machine } = SubmitOrder
  expect(machine.initialStateId).toBe("Open")
  expect(machine.states).toEqual([
    { stateId: "Open", role: "idle" },
    { stateId: "Submitting", role: "pending", awaits: { kind: "action", bindingId: "invoke" }, deadlineMs: 15_000 },
    { stateId: "Done", role: "terminal" },
  ])
  expect(machine.transitions.map((t) => `${t.from} -${t.on}-> ${t.target}`)).toEqual([
    "Open -ClickedSubmit-> Submitting",
    "Submitting -accepted-> Done",
    "Submitting -refused-> Open",
    "Submitting -pending_approval-> Open",
    "Submitting -network_failure-> Open",
    "Submitting -not_served-> Open",
    "Submitting -timeout-> Open",
  ])
  expect(machine.lifecycle).toEqual({ objectType: "commerce.PurchaseOrder", property: "status", syncs: [{ transitionId: "Submitting--accepted", lifecycleTransition: "submit" }] })
})

test("the runtime runs only declared edges and starts the bound call", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(SubmitOrder.logic, { orderId: "po-1" })
    s.send(Answered.make({ call: "invoke", answer: { outcome: "accepted" } }))
    expect(s.model).toEqual(SubmitOrderState.Open())
    s.send(SubmitOrderMessage.ClickedSubmit()).keepPending(NornCall)
    expect(s.model).toEqual(SubmitOrderState.Submitting())
    s.send(SubmitOrderMessage.ClickedSubmit())
    expect(s.model).toEqual(SubmitOrderState.Submitting())
    s.resolve(NornCall, { outcome: "refused", category: "permission", code: "auth.denied" })
    expect(s.model).toEqual(SubmitOrderState.Open())
    s.send(SubmitOrderMessage.ClickedSubmit()).resolve(NornCall, { outcome: "accepted" })
    expect(s.model).toEqual(SubmitOrderState.Done())
  }).pipe(Effect.scoped, Effect.runSync))

test("the widget document matches the committed one the checker admits", async () => {
  const generated = `${JSON.stringify(widgetArtifact(SubmitOrder, options), null, 2)}\n`
  if (process.env["NORN_UI_WRITE"] === "1") await Bun.write(committed, generated)
  expect(generated).toBe(await Bun.file(committed).text())
})
