import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { define } from "../src/index.ts"

export const SubmitOrderState = UiSchema.TaggedEnum({
  Open: {},
  Submitting: {},
  Done: {},
})

export const SubmitOrderMessage = UiSchema.TaggedEnum({
  ClickedSubmit: {},
})

export const SubmitOrder = define({
  name: "SubmitOrder",
  props: Schema.Struct({ orderId: Schema.String }),
  state: SubmitOrderState,
  message: SubmitOrderMessage,
  calls: { invoke: { actionId: "commerce.submit_purchase_order", version: "0.1.0", capability: "commerce.submit" } },
  initial: "Open",
  pending: { Submitting: { awaits: "invoke", deadlineMs: 15_000 } },
  terminal: ["Done"],
  lifecycle: { objectType: "commerce.PurchaseOrder", property: "status" },
})({
  initial: () => SubmitOrderState.Open(),
  on: {
    Open: {
      ClickedSubmit: { target: "Submitting", next: () => SubmitOrderState.Submitting(), start: { call: "invoke", input: ({ props }) => ({ orderId: props.orderId }) } },
    },
  },
  outcomes: {
    Submitting: {
      accepted: { target: "Done", next: () => SubmitOrderState.Done(), syncs: "submit" },
      refused: { target: "Open", next: () => SubmitOrderState.Open() },
      pending_approval: { target: "Open", next: () => SubmitOrderState.Open() },
      network_failure: { target: "Open", next: () => SubmitOrderState.Open() },
      not_served: { target: "Open", next: () => SubmitOrderState.Open() },
      timeout: { target: "Open", next: () => SubmitOrderState.Open() },
    },
  },
})

export const SubmitOrderView = Html.component(SubmitOrder.logic).make({
  view: (h, state) =>
    h.section.children(
      h.h2("Purchase order"),
      SubmitOrderState.match(state, {
        Open: () => h.button.on("click", SubmitOrderMessage.ClickedSubmit()).children("Submit"),
        Submitting: () => h.button.attr("disabled", "").children("Submitting…"),
        Done: () => h.p("Submitted"),
      }),
    ),
})
