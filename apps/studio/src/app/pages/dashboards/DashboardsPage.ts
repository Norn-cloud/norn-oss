import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Copy, Eye, LayoutDashboard, Pencil, Plus, Trash2, Undo2 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { Dashboard } from "#domain/Dashboard"
import { savedAt } from "#domain/Format"
import { deleteStored, duplicateStored, restoreStored } from "#queries/Dashboards"
import { DefinitionsTag, ListDefinitions, RefreshDefinitions } from "#queries/Definitions"
import { GetQuestionCatalog } from "#queries/Questions"
import { withHttp } from "#services/CellJson"
import { Button, EmptyState, Icon, KpiTile, LinkButton, PageHeader, Panel, ReadView, StatStrip } from "#ui"
import { DashboardAssistant } from "../../features/dashboards/DashboardAssistant.ts"
import { AppRoute } from "../../routes.ts"
import { DashboardLayers } from "../../features/dashboards/Layers.ts"

export const DashboardsMessage = UiSchema.TaggedEnum({
  ClickedShowMore: { cursor: Schema.String },
  ClickedDuplicate: { id: Schema.String },
  SucceededDuplicateDashboard: {},
  FailedDuplicateDashboard: { reason: Schema.String },
  ClickedDelete: { id: Schema.String },
  ClickedKeep: {},
  ClickedConfirmDelete: { id: Schema.String, version: Schema.Number, title: Schema.String },
  SucceededDeleteDashboard: { id: Schema.String, version: Schema.Number, title: Schema.String, dashboard: Dashboard },
  FailedDeleteDashboard: { reason: Schema.String },
  ClickedUndoDelete: {},
  SucceededRestoreDashboard: {},
  FailedRestoreDashboard: { reason: Schema.String },
  ClickedRetry: {},
})

export class DuplicateDashboard extends Command.Service<DuplicateDashboard>()("dashboards/DuplicateDashboard", {
  args: { scope: Scope, id: Schema.String },
  success: DashboardsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id }: { readonly scope: Scope; readonly id: string }) =>
      duplicateStored(scope, id).pipe(Effect.match({ onSuccess: () => DashboardsMessage.SucceededDuplicateDashboard(), onFailure: (reason) => DashboardsMessage.FailedDuplicateDashboard({ reason }) })),
    ),
  )
}

export class DeleteDashboard extends Command.Service<DeleteDashboard>()("dashboards/DeleteDashboard", {
  args: { scope: Scope, id: Schema.String, version: Schema.Number, title: Schema.String },
  success: DashboardsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, version, title }: { readonly scope: Scope; readonly id: string; readonly version: number; readonly title: string }) =>
      deleteStored(scope, id, version).pipe(
        Effect.match({ onSuccess: (deleted) => DashboardsMessage.SucceededDeleteDashboard({ id, version: deleted.version, title, dashboard: deleted.dashboard }), onFailure: (reason) => DashboardsMessage.FailedDeleteDashboard({ reason }) }),
      ),
    ),
  )
}

export class RestoreDashboard extends Command.Service<RestoreDashboard>()("dashboards/RestoreDashboard", {
  args: { scope: Scope, id: Schema.String, version: Schema.Number, dashboard: Dashboard },
  success: DashboardsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, version, dashboard }: { readonly scope: Scope; readonly id: string; readonly version: number; readonly dashboard: Dashboard }) =>
      restoreStored(scope, id, dashboard, version).pipe(Effect.match({ onSuccess: () => DashboardsMessage.SucceededRestoreDashboard(), onFailure: (reason) => DashboardsMessage.FailedRestoreDashboard({ reason }) })),
    ),
  )
}

const Removed = Schema.Struct({ id: Schema.String, version: Schema.Number, title: Schema.String, dashboard: Dashboard })

export const UndoDelete = <M>(h: Html.H<M>, options: { readonly title: string; readonly busy: boolean; readonly onUndo: M }) =>
  h.div.attr("role", "status").class("flex flex-wrap items-center gap-2 rounded-(--radius-well) border border-line bg-card p-3 text-body shadow-control").children(
    h.span.children(`Deleted “${options.title === "" ? "Untitled dashboard" : options.title}”. Its history stays in the cell.`),
    h.span.class("ms-auto").children(Button(h, { onPress: options.onUndo, size: "sm", busy: options.busy }).children(Icon(h, Undo2), options.busy ? "Restoring…" : "Undo")),
  )

export const DashboardsPageNoDeps = Html.component({
  name: "DashboardsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ more: Schema.Array(Schema.String), confirming: Schema.NullOr(Schema.String), busy: Schema.NullOr(Schema.String), notice: Schema.NullOr(Schema.String), removed: Schema.NullOr(Removed) }),
  message: DashboardsMessage,
  queries: {
    pages: {
      queryMany: ListDefinitions,
      args: ({ props, model }) => {
        const scope = props.scope
        return scope === null ? [] : [null, ...model.more].map((cursor) => ({ scope, kind: "dashboard" as const, cursor }))
      },
    },
    catalog: { query: GetQuestionCatalog, args: ({ props }) => props.scope ?? undefined },
  },
}).make({
  init: () => ({ more: [], confirming: null, busy: null, notice: null, removed: null }),
  update: ($, message) => {
    const scope = $.props.scope
    return DashboardsMessage.match(message, {
      ClickedShowMore: ({ cursor }) => $.evolve({ more: (more) => [...more, cursor] }),
      ClickedDuplicate: ({ id }) => (scope === null || $.model.busy !== null ? $.model : $.evolve({ busy: id, notice: null }).run(DuplicateDashboard.make({ scope, id }))),
      SucceededDuplicateDashboard: () => $.evolve({ busy: null }),
      FailedDuplicateDashboard: ({ reason }) => $.evolve({ busy: null, notice: `Not duplicated. ${reason}` }),
      ClickedDelete: ({ id }) => $.evolve({ confirming: id }),
      ClickedKeep: () => $.evolve({ confirming: null }),
      ClickedConfirmDelete: ({ id, version, title }) => (scope === null ? $.model : $.evolve({ confirming: null, busy: id, notice: null }).run(DeleteDashboard.make({ scope, id, version, title }))),
      SucceededDeleteDashboard: ({ id, version, title, dashboard }) => $.evolve({ busy: null, removed: { id, version, title, dashboard } }),
      FailedDeleteDashboard: ({ reason }) => $.evolve({ busy: null, notice: `Not deleted. ${reason}` }),
      ClickedUndoDelete: () => {
        const removed = $.model.removed
        return scope === null || removed === null ? $.model : $.evolve({ busy: removed.id }).run(RestoreDashboard.make({ scope, id: removed.id, version: removed.version, dashboard: removed.dashboard }))
      },
      SucceededRestoreDashboard: () => $.evolve({ busy: null, removed: null }),
      FailedRestoreDashboard: ({ reason }) => $.evolve({ busy: null, notice: `Not restored. ${reason}` }),
      ClickedRetry: () => $.run(RefreshDefinitions.make()),
    })
  },
  head: () => [Head.title("Dashboards")],
  view: (h, model) => {
    const scope = h.props.scope
    const pages = h.queries.pages
    const first = pages[0]?.result
    const items = pages.flatMap(({ result }) => (AsyncResult.isSuccess(result) ? result.value.items : []))
    const last = pages.at(-1)?.result
    const next = last !== undefined && AsyncResult.isSuccess(last) ? last.value.cursor : null
    const loadingMore = last !== undefined && AsyncResult.isInitial(last) && pages.length > 1
    const latest = items.reduce((at, item) => Math.max(at, item.updatedAtMs), 0)
    const send = DashboardsMessage
    return h.section.attr("data-dashboards", "").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      PageHeader(h, {
        title: "Dashboards",
        description: "Saved sets of questions. Each is a definition the cell checks before it is kept.",
        meta: [h.span.class("ms-auto").children(LinkButton(h, { href: AppRoute.DashboardNew.href(), variant: "primary", size: "sm" }).children(Icon(h, Plus), "New dashboard"))],
      }),
      scope === null
        ? h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: LayoutDashboard, title: "No data cell", description: "This workspace has no data cell yet." }))
        : h.div.class("flex flex-col gap-6").children(
            first === undefined || !AsyncResult.isSuccess(first)
              ? null
              : StatStrip(h).children(
                  KpiTile(h, { label: "Dashboards", value: `${items.length}${next === null ? "" : "+"}`, sub: "kept by the cell", icon: LayoutDashboard, tone: "trend" }),
                  KpiTile(h, { label: "Last saved", value: latest === 0 ? "—" : savedAt(latest), sub: "the newest version of any dashboard", icon: Pencil, tone: "neutral" }),
                ),
            AsyncResult.isSuccess(h.queries.catalog) ? DashboardAssistant(h, { key: "assistant", props: { scope, catalog: h.queries.catalog.value, dashboardId: null } }) : null,
            model.notice === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.notice),
            model.removed === null ? null : UndoDelete(h, { title: model.removed.title, busy: model.busy === model.removed.id, onUndo: send.ClickedUndoDelete() }),
            first === undefined
              ? null
              : ReadView(h, first, {
                  label: "Reading dashboards",
                  onRetry: send.ClickedRetry(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: () =>
                    items.length === 0
                      ? [
                          h.div.class("rounded-(--radius-well) border border-dashed border-line bg-card").children(
                            EmptyState(h, {
                              icon: LayoutDashboard,
                              title: "No dashboards yet",
                              description: "Save a set of questions as a dashboard; the cell checks it before it is kept.",
                              action: [LinkButton(h, { href: AppRoute.DashboardNew.href(), size: "sm" }).children(Icon(h, Plus), "New dashboard")],
                            }),
                          ),
                        ]
                      : [
                          h.div.class("grid gap-4 md:grid-cols-2").children(
                            items.map((item) =>
                              h.div.key(item.id).attr("data-dashboard", item.id).children(
                                Panel(h, {
                                  title: item.title === "" ? "Untitled dashboard" : item.title,
                                  icon: LayoutDashboard,
                                  children: [
                                    h.div.class("flex flex-col gap-3 px-3.5 py-3").children(
                                      h.p.class("text-meta text-muted-foreground").children(`Version ${item.version}${item.updatedAtMs > 0 ? ` · saved ${savedAt(item.updatedAtMs)}` : ""}`),
                                      model.confirming === item.id
                                        ? h.div.class("flex flex-wrap items-center gap-2 text-body").children(
                                            `Delete “${item.title}”? Its history stays in the cell.`,
                                            Button(h, { onPress: send.ClickedConfirmDelete({ id: item.id, version: item.version, title: item.title }), variant: "destructive", size: "sm" }).children("Delete"),
                                            Button(h, { onPress: send.ClickedKeep(), variant: "ghost", size: "sm" }).children("Keep"),
                                          )
                                        : h.div.class("flex flex-wrap items-center gap-1").children(
                                            LinkButton(h, { href: AppRoute.Dashboard.href({ params: { id: item.id } }), variant: "primary", size: "sm" }).children(Icon(h, Eye), "Open"),
                                            LinkButton(h, { href: AppRoute.DashboardEdit.href({ params: { id: item.id } }), variant: "ghost", size: "sm" }).children(Icon(h, Pencil), "Edit"),
                                            Button(h, { onPress: send.ClickedDuplicate({ id: item.id }), variant: "ghost", size: "sm", busy: model.busy === item.id }).children(Icon(h, Copy), "Duplicate"),
                                            Button(h, { onPress: send.ClickedDelete({ id: item.id }), variant: "ghost", size: "sm", disabled: model.busy !== null }).children(Icon(h, Trash2), "Delete"),
                                          ),
                                    ),
                                  ],
                                }),
                              ),
                            ),
                          ),
                          next === null ? null : h.div.children(Button(h, { onPress: send.ClickedShowMore({ cursor: next }), size: "sm", busy: loadingMore }).children(loadingMore ? "Reading…" : "Show more")),
                        ],
                }),
          ),
    )
  },
})

export const DashboardsPage = DashboardsPageNoDeps.pipe(Component.provide([...DashboardLayers, DuplicateDashboard.layer, DeleteDashboard.layer, RestoreDashboard.layer]))
