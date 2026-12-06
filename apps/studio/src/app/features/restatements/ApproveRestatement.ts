import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"

import { Scope } from "#domain/Account"
import { Affordances, offers } from "#services/Affordances"
import { nornCallFor, scopeJson } from "#services/NornHost"
import { Button, StatusChip } from "#ui"
import { define } from "../../../../../../packages/norn-ui/src/index.ts"

export const APPROVE_RESTATEMENT = "core.analytics.restatement.approve"
export const RESTATEMENT = "core.analytics.Restatement"

export const ApproveRestatementState = UiSchema.TaggedEnum({
  Ready: {},
  Approving: {},
  Approved: {},
  AwaitingApproval: {},
  Refused: { reason: Schema.String },
  Unanswered: {},
})

export const ApproveRestatementMessage = UiSchema.TaggedEnum({
  ClickedApprove: {},
  ClickedRetry: {},
})

const refusalWords = (answer: { readonly code?: string | undefined; readonly category?: string | undefined }): string =>
  answer.code === undefined ? "The cell refused the approval." : `The cell refused the approval (${answer.code}).`

export const ApproveRestatement = define({
  name: "ApproveRestatement",
  props: Schema.Struct({ scope: Scope, restatementId: Schema.String }),
  state: ApproveRestatementState,
  message: ApproveRestatementMessage,
  calls: { approve: { actionId: APPROVE_RESTATEMENT, version: "0.1.0", capability: APPROVE_RESTATEMENT } },
  initial: "Ready",
  pending: { Approving: { awaits: "approve", deadlineMs: 15_000 } },
  terminal: ["Approved"],
  error: ["Refused", "Unanswered"],
  lifecycle: { objectType: RESTATEMENT, property: "status" },
})({
  initial: () => ApproveRestatementState.Ready(),
  on: {
    Ready: {
      ClickedApprove: { target: "Approving", next: () => ApproveRestatementState.Approving(), start: { call: "approve", input: ({ props }) => ({ id: props.restatementId }) } },
    },
    Refused: {
      ClickedRetry: { target: "Ready", next: () => ApproveRestatementState.Ready() },
    },
    Unanswered: {
      ClickedApprove: { target: "Approving", next: () => ApproveRestatementState.Approving(), start: { call: "approve", input: ({ props }) => ({ id: props.restatementId }) } },
    },
  },
  outcomes: {
    Approving: {
      accepted: { target: "Approved", next: () => ApproveRestatementState.Approved(), syncs: "approve" },
      refused: { target: "Refused", next: ({ message }) => ApproveRestatementState.Refused({ reason: refusalWords(message) }) },
      pending_approval: { target: "AwaitingApproval", next: () => ApproveRestatementState.AwaitingApproval() },
      network_failure: { target: "Unanswered", next: () => ApproveRestatementState.Unanswered() },
      not_served: { target: "Unanswered", next: () => ApproveRestatementState.Unanswered() },
      timeout: { target: "Unanswered", next: () => ApproveRestatementState.Unanswered() },
    },
  },
})

export const ApproveRestatementView = Html.component(ApproveRestatement.logic).make({
  view: (h, state) =>
    h.div.attr("data-screen", "ApproveRestatement").class("flex flex-wrap items-center gap-2").children(
      ApproveRestatementState.match(state, {
        Ready: () => Button(h, { onPress: ApproveRestatementMessage.ClickedApprove(), variant: "primary", size: "sm" }).children("Approve restatement"),
        Approving: () => Button(h, { onPress: ApproveRestatementMessage.ClickedApprove(), variant: "primary", size: "sm", busy: true }).children("Approving…"),
        Approved: () => StatusChip(h, "success").children("Approved"),
        AwaitingApproval: () => StatusChip(h, "warning").children("Waiting for a second approval"),
        Refused: ({ reason }) =>
          h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-body text-destructive-text").children(
            reason,
            Button(h, { onPress: ApproveRestatementMessage.ClickedRetry(), size: "sm" }).children("Back"),
          ),
        Unanswered: () =>
          h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 text-body text-muted-foreground").children(
            "The cell did not answer; the approval may not have been applied.",
            Button(h, { onPress: ApproveRestatementMessage.ClickedApprove(), size: "sm" }).children("Try again"),
          ),
      }),
    ),
})

export const RestatementActionsNoDeps = Html.component({
  name: "RestatementActions",
  props: Schema.Struct({ scope: Scope, restatementId: Schema.String }),
  model: Schema.Struct({}),
  message: Schema.Never,
  queries: {
    affordances: {
      query: Affordances,
      args: ({ props }) => ({ scope: props.scope, objectKind: RESTATEMENT, objectId: props.restatementId }),
    },
  },
}).make({
  init: () => ({}),
  update: ($) => $.model,
  view: (h) =>
    h.div.attr("aria-label", "Actions on this restatement").class("flex flex-wrap items-center gap-2").children(
      AsyncResult.isSuccess(h.queries.affordances) && offers(h.queries.affordances.value, APPROVE_RESTATEMENT) !== undefined
        ? ApproveRestatementView(h, { key: h.props.restatementId, props: { scope: h.props.scope, restatementId: h.props.restatementId } })
        : null,
    ),
})

export const RestatementActions = Component.provide(RestatementActionsNoDeps, { key: (props) => scopeJson(props.scope), layer: nornCallFor }).pipe(
  Component.provide([Affordances.layer]),
)
