import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"

import { Scope } from "#domain/Account"
import { Affordances, type Affordance } from "#services/Affordances"
import { Button } from "#ui"
import { ActionSheet } from "./ActionSheet.ts"

export const RecordActionsMessage = UiSchema.TaggedEnum({
  ClickedAction: { actionId: Schema.String },
  RequestedCloseActionSheet: {},
})

export const RecordActionsProps = Schema.Struct({ scope: Scope, objectType: Schema.String, objectId: Schema.String })

const offered = (result: AsyncResult.AsyncResult<readonly Affordance[], unknown>): readonly Affordance[] => (AsyncResult.isSuccess(result) ? result.value : [])

export const RecordActionsNoDeps = Html.component({
  name: "RecordActions",
  props: RecordActionsProps,
  model: Schema.Struct({ open: Schema.NullOr(Schema.String) }),
  message: RecordActionsMessage,
  queries: {
    affordances: { query: Affordances, args: ({ props }) => ({ scope: props.scope, objectKind: props.objectType, objectId: props.objectId }) },
  },
}).make({
  init: () => ({ open: null }),
  update: ($, message) =>
    RecordActionsMessage.match(message, {
      ClickedAction: ({ actionId }) => $.evolve({ open: actionId }),
      RequestedCloseActionSheet: () => $.evolve({ open: null }),
    }),
  view: (h, model) => {
    const items = offered(h.queries.affordances)
    const open = model.open === null ? undefined : items.find((item) => item.actionId === model.open)
    return h.div.attr("aria-label", "Actions on this record").class("flex flex-wrap items-center gap-2").children(
      items.map((item) =>
        Button(h, { onPress: RecordActionsMessage.ClickedAction({ actionId: item.actionId }), size: "sm" })
          .key(item.actionId)
          .attr("title", item.description ?? item.title)
          .children(item.title),
      ),
      open === undefined
        ? null
        : ActionSheet(h, {
            key: open.actionId,
            props: { scope: h.props.scope, actionId: open.actionId, seed: { [open.objectIdField]: h.props.objectId } },
            onEmit: { RequestedClose: () => RecordActionsMessage.RequestedCloseActionSheet() },
          }),
    )
  },
})

export const RecordActions = RecordActionsNoDeps.pipe(Component.provide([Affordances.layer]))
