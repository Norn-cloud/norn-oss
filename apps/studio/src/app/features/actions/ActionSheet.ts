import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { GetActionCatalog } from "#queries/Actions"
import { Drawer, ReadView } from "#ui"
import { actionFormFor } from "./ActionForm.ts"

export const ActionSheetMessage = UiSchema.TaggedEnum({
  RequestedCloseSheet: {},
  ClickedRetry: {},
})

export const ActionSheetEvents = UiSchema.TaggedEnum({
  RequestedClose: {},
})

export const ActionSheetNoDeps = Html.component({
  name: "ActionSheet",
  props: Schema.Struct({ scope: Scope, actionId: Schema.String, seed: Schema.Record(Schema.String, Schema.String) }),
  model: Schema.Struct({}),
  message: ActionSheetMessage,
  events: ActionSheetEvents,
  queries: {
    catalog: { query: GetActionCatalog, args: ({ props }) => props.scope },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    ActionSheetMessage.match(message, {
      RequestedCloseSheet: () => $.emit(ActionSheetEvents.RequestedClose()),
      ClickedRetry: () => $.model,
    }),
  view: (h) => {
    const catalog = h.queries.catalog
    const action = AsyncResult.isSuccess(catalog) ? catalog.value.find((candidate) => candidate.actionId === h.props.actionId) : undefined
    const { form } = actionFormFor(h.props.actionId)
    return Drawer(h, {
      open: true,
      title: action?.title ?? "Action",
      ...(action?.description === undefined || action.description === null ? {} : { description: action.description }),
      onRequestOpen: ActionSheetMessage.RequestedCloseSheet(),
      onRequestClose: ActionSheetMessage.RequestedCloseSheet(),
      children: [
        ReadView(h, catalog, {
          label: "Reading the action",
          onRetry: ActionSheetMessage.ClickedRetry(),
          describe: cellErrorWords,
          success: () => [
            action === undefined
              ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("The cell doesn't offer this action to you right now.")
              : form(h, { key: h.props.actionId, props: { scope: h.props.scope, action, seed: h.props.seed } }),
          ],
        }),
      ],
    })
  },
})

export const ActionSheet = ActionSheetNoDeps.pipe(Component.provide([GetActionCatalog.layer]))
