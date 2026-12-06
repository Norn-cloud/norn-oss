import { Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Eye, LayoutDashboard, Pencil } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { dashboardTitle } from "#domain/Dashboard"
import { declarationsOf } from "#domain/Question"
import { GetDashboard } from "#queries/Dashboards"
import { RefreshDefinitions } from "#queries/Definitions"
import { GetQuestionCatalog, RefreshAnswers } from "#queries/Questions"
import { EmptyState, Icon, LinkButton, ReadView } from "#ui"
import { AppRoute } from "../../routes.ts"
import { DashboardBoard } from "./Board.ts"
import { DashboardEditor } from "./DashboardEditor.ts"

export const DashboardEditorScreenMessage = UiSchema.TaggedEnum({
  RequestedReloadEditor: {},
  ReadStoredDashboard: {},
  ClickedRetry: {},
})

export const DashboardEditorScreen = Html.component({
  name: "DashboardEditorScreen",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.NullOr(Schema.String), readOnly: Schema.optionalKey(Schema.Boolean) }),
  model: Schema.Struct({ reloads: Schema.Number, awaiting: Schema.Boolean }),
  message: DashboardEditorScreenMessage,
  queries: {
    catalog: { query: GetQuestionCatalog, args: ({ props }) => props.scope ?? undefined },
    stored: {
      query: GetDashboard,
      args: ({ props }) => (props.scope === null || props.id === null ? undefined : { scope: props.scope, id: props.id }),
      onChange: (result) => (AsyncResult.isSuccess(result) && !result.waiting ? DashboardEditorScreenMessage.ReadStoredDashboard() : undefined),
    },
  },
}).make({
  init: () => ({ reloads: 0, awaiting: false }),
  update: ($, message) =>
    DashboardEditorScreenMessage.match(message, {
      RequestedReloadEditor: () => $.evolve({ awaiting: true }).run(RefreshDefinitions.make()),
      ReadStoredDashboard: () => ($.model.awaiting ? $.evolve({ awaiting: false, reloads: (reloads) => reloads + 1 }) : $.model),
      ClickedRetry: () => $.run(RefreshAnswers.make()).run(RefreshDefinitions.make()),
    }),
  head: ($) => [Head.title($.props.id === null ? "New dashboard" : AsyncResult.isSuccess($.queries.stored) && $.queries.stored.value !== null ? dashboardTitle($.queries.stored.value.dashboard) : "Dashboard")],
  view: (h, model) => {
    const { scope, id, readOnly } = h.props
    const stored = h.queries.stored
    const title = id === null ? "New dashboard" : AsyncResult.isSuccess(stored) && stored.value !== null ? dashboardTitle(stored.value.dashboard) : "Dashboard"
    return h.section.attr(readOnly ? "data-dashboard" : "data-dashboard-edit", id ?? "new").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        h.h1.class("text-title tracking-[-0.02em]").children(title),
        id === null ? null : h.span.class("ms-auto").children(LinkButton(h, { href: (readOnly ? AppRoute.DashboardEdit : AppRoute.Dashboard).href({ params: { id } }), size: "sm" }).children(Icon(h, readOnly ? Pencil : Eye), readOnly ? "Edit" : "View")),
      ),
      scope === null
        ? h.p.attr("role", "status").class("text-muted-foreground").children("This workspace has no data cell yet.")
        : ReadView(h, h.queries.catalog, {
            label: "Reading the dashboard",
            onRetry: DashboardEditorScreenMessage.ClickedRetry(),
            describe: cellErrorWords,
            skeleton: "cards",
            success: (catalog) =>
              id === null
                ? [DashboardEditor(h, { key: `new:${model.reloads}`, props: { scope, catalog, stored: null }, onEmit: { RequestedReload: () => DashboardEditorScreenMessage.RequestedReloadEditor() } })]
                : [
                    ReadView(h, stored, {
                      label: "Reading the dashboard",
                      onRetry: DashboardEditorScreenMessage.ClickedRetry(),
                      describe: cellErrorWords,
                      skeleton: "cards",
                      success: (found) =>
                        found === null
                          ? [h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: LayoutDashboard, title: `No dashboard ${id} is saved.` }))]
                          : readOnly
                            ? [DashboardBoard(h, { scope, dashboard: found.dashboard, declarations: declarationsOf(catalog), editHref: AppRoute.DashboardEdit.href({ params: { id } }) })]
                            : [DashboardEditor(h, { key: `${found.id}:${model.reloads}`, props: { scope, catalog, stored: found }, onEmit: { RequestedReload: () => DashboardEditorScreenMessage.RequestedReloadEditor() } })],
                    }),
                  ],
          }),
    )
  },
})
