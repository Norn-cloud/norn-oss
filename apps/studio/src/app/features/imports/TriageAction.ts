import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { Scope } from "#domain/Account"
import { nornCallFor, scopeJson } from "#services/NornHost"
import { Button, StatusChip, type ButtonVariant } from "#ui"
import { define } from "../../../../../../packages/norn-ui/src/index.ts"

export const TriageActionState = UiSchema.TaggedEnum({
  Ready: {},
  Sending: {},
  Sent: {},
  AwaitingApproval: { decisionId: Schema.String },
  Refused: { reason: Schema.String },
  Unanswered: {},
})

export const TriageActionMessage = UiSchema.TaggedEnum({
  ClickedSend: {},
  ClickedBack: {},
})

export const TriageActionProps = Schema.Struct({
  scope: Scope,
  input: Schema.Record(Schema.String, Schema.Unknown),
  label: Schema.String,
  busyLabel: Schema.String,
  disabled: Schema.Boolean,
  variant: Schema.Literals(["primary", "outline"]),
})
export type TriageActionProps = typeof TriageActionProps.Type

const refusalWords = (answer: { readonly code?: string | undefined }): string =>
  answer.code === undefined ? "The cell refused this decision." : `The cell refused this decision (${answer.code}).`

const send = { call: "send", input: ({ props }: { readonly props: TriageActionProps }) => props.input } as const

export const triageActionScreen = (actionId: string) =>
  define({
    name: "TriageAction",
    props: TriageActionProps,
    state: TriageActionState,
    message: TriageActionMessage,
    calls: { send: { actionId, version: "0.1.0", capability: actionId } },
    initial: "Ready",
    pending: { Sending: { awaits: "send", deadlineMs: 15_000 } },
    terminal: ["Sent"],
    error: ["Refused", "Unanswered"],
  })({
    initial: () => TriageActionState.Ready(),
    on: {
      Ready: { ClickedSend: { target: "Sending", next: () => TriageActionState.Sending(), start: send } },
      Refused: { ClickedBack: { target: "Ready", next: () => TriageActionState.Ready() } },
      Unanswered: { ClickedSend: { target: "Sending", next: () => TriageActionState.Sending(), start: send } },
    },
    outcomes: {
      Sending: {
        accepted: { target: "Sent", next: () => TriageActionState.Sent() },
        refused: { target: "Refused", next: ({ message }) => TriageActionState.Refused({ reason: refusalWords(message) }) },
        pending_approval: { target: "AwaitingApproval", next: ({ message }) => TriageActionState.AwaitingApproval({ decisionId: message.decisionId ?? "" }) },
        network_failure: { target: "Unanswered", next: () => TriageActionState.Unanswered() },
        not_served: { target: "Unanswered", next: () => TriageActionState.Unanswered() },
        timeout: { target: "Unanswered", next: () => TriageActionState.Unanswered() },
      },
    },
  })

const viewOf = (actionId: string) =>
  Html.component(triageActionScreen(actionId).logic).make({
    view: (h, state) =>
      h.div.attr("data-screen", "TriageAction").attr("data-action", actionId).class("flex flex-wrap items-center gap-2").children(
        TriageActionState.match(state, {
          Ready: () => Button(h, { onPress: TriageActionMessage.ClickedSend(), variant: variantOf(h.props.variant), size: "sm", disabled: h.props.disabled }).children(h.props.label),
          Sending: () => Button(h, { onPress: TriageActionMessage.ClickedSend(), variant: variantOf(h.props.variant), size: "sm", busy: true }).children(h.props.busyLabel),
          Sent: () => StatusChip(h, "success").attr("role", "status").children("Committed. Waiting for the cell's read."),
          AwaitingApproval: ({ decisionId }) => StatusChip(h, "warning").attr("role", "status").children(decisionId === "" ? "Waiting for approval; nothing is committed until approved" : `Waiting for approval (${decisionId}); nothing is committed until approved`),
          Refused: ({ reason }) =>
            h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-meta text-destructive-text").children(
              reason,
              Button(h, { onPress: TriageActionMessage.ClickedBack(), size: "xs" }).children("Back"),
            ),
          Unanswered: () =>
            h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
              "The cell did not answer; the decision may not have been applied.",
              Button(h, { onPress: TriageActionMessage.ClickedSend(), size: "xs" }).children("Try again"),
            ),
        }),
      ),
  })

const variantOf = (variant: "primary" | "outline"): ButtonVariant => variant

const views = new Map<string, ReturnType<typeof viewOf>>()

export const TriageActionView = (actionId: string): ReturnType<typeof viewOf> => {
  const known = views.get(actionId)
  if (known !== undefined) return known
  const made = viewOf(actionId)
  views.set(actionId, made)
  return made
}

export const TriageDecisionProps = Schema.Struct({ ...TriageActionProps.fields, actionId: Schema.String })

export const TriageDecisionNoDeps = Html.component({
  name: "TriageDecision",
  props: TriageDecisionProps,
  model: Schema.Struct({}),
  message: Schema.Never,
}).make({
  init: () => ({}),
  update: ($) => $.model,
  view: (h) => {
    const { actionId, ...props } = h.props
    return TriageActionView(actionId)(h, { key: actionId, props })
  },
})

export const TriageDecision = Component.provide(TriageDecisionNoDeps, { key: (props) => scopeJson(props.scope), layer: nornCallFor })
