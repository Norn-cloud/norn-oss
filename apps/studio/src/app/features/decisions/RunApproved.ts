import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Play } from "lucide"

import { Scope } from "#domain/Account"
import { scopeJson } from "#services/NornHost"
import { Button, Icon, StatusChip } from "#ui"
import { define } from "../../../../../../packages/norn-ui/src/index.ts"
import { routeCallsFor, RUN_APPROVED } from "../calls/RouteCalls.ts"
import { refusalWords } from "../runs/StartRun.ts"

export const RunApprovedState = UiSchema.TaggedEnum({
  Ready: {},
  Running: {},
  Ran: {},
  AwaitingApproval: {},
  Refused: { reason: Schema.String },
  Unanswered: {},
})

export const RunApprovedMessage = UiSchema.TaggedEnum({
  ClickedRun: {},
})

export const RunApprovedProps = Schema.Struct({
  scope: Scope,
  action: Schema.String,
  encodedInput: Schema.String,
  idempotencyKey: Schema.String,
})

const input = ({ props }: { readonly props: typeof RunApprovedProps.Type }) => ({ action: props.action, encodedInput: props.encodedInput, idempotencyKey: props.idempotencyKey })

export const RunApproved = define({
  name: "RunApproved",
  props: RunApprovedProps,
  state: RunApprovedState,
  message: RunApprovedMessage,
  calls: { run: { actionId: RUN_APPROVED, version: "1", capability: RUN_APPROVED } },
  initial: "Ready",
  pending: { Running: { awaits: "run", deadlineMs: 15_000 } },
  terminal: ["Ran", "AwaitingApproval"],
  error: ["Refused", "Unanswered"],
})({
  initial: () => RunApprovedState.Ready(),
  on: {
    Ready: { ClickedRun: { target: "Running", next: () => RunApprovedState.Running(), start: { call: "run", input } } },
    Unanswered: { ClickedRun: { target: "Running", next: () => RunApprovedState.Running(), start: { call: "run", input } } },
  },
  outcomes: {
    Running: {
      accepted: { target: "Ran", next: () => RunApprovedState.Ran() },
      refused: { target: "Refused", next: ({ message }) => RunApprovedState.Refused({ reason: refusalWords(message, "The cell refused the approved call.") }) },
      pending_approval: { target: "AwaitingApproval", next: () => RunApprovedState.AwaitingApproval() },
      network_failure: { target: "Unanswered", next: () => RunApprovedState.Unanswered() },
      not_served: { target: "Unanswered", next: () => RunApprovedState.Unanswered() },
      timeout: { target: "Unanswered", next: () => RunApprovedState.Unanswered() },
    },
  },
})

export const RunApprovedView = Html.component(RunApproved.logic).make({
  view: (h, state) =>
    h.span.attr("data-screen", "RunApproved").class("inline-flex flex-wrap items-center gap-2").children(
      RunApprovedState.match(state, {
        Ready: () => Button(h, { onPress: RunApprovedMessage.ClickedRun(), variant: "primary", size: "sm" }).children(Icon(h, Play, { class: "size-3.5" }), "Approved, run it"),
        Running: () => Button(h, { onPress: RunApprovedMessage.ClickedRun(), variant: "primary", size: "sm", busy: true }).children("Running…"),
        Ran: () => StatusChip(h, "success").children("Run"),
        AwaitingApproval: () => StatusChip(h, "warning").children("Waiting for an approval"),
        Refused: ({ reason }) => h.span.attr("role", "alert").class("text-meta text-destructive-text").children(reason),
        Unanswered: () =>
          h.span.attr("role", "alert").class("inline-flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
            "The cell did not answer; the call may have run.",
            Button(h, { onPress: RunApprovedMessage.ClickedRun(), size: "sm" }).children("Try again"),
          ),
      }),
    ),
})

export const RunApprovedButton = Component.provide(RunApprovedView, { key: (props) => scopeJson(props.scope), layer: routeCallsFor })
