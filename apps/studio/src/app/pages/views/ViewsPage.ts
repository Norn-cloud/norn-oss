import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Bookmark, Copy, Eye, Pencil, Plus, Trash2, Undo2 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { savedAt } from "#domain/Format"
import { SavedView } from "#domain/SavedView"
import { DefinitionsTag, ListDefinitions, RefreshDefinitions } from "#queries/Definitions"
import { deleteStoredView, duplicateStoredView, restoreStoredView } from "#queries/Views"
import { withHttp } from "#services/CellJson"
import { Button, EmptyState, Icon, KpiTile, LinkButton, PageHeader, Panel, ReadView, StatStrip } from "#ui"
import { AppRoute } from "../../routes.ts"

export const ViewsMessage = UiSchema.TaggedEnum({
  ClickedShowMore: { cursor: Schema.String },
  ClickedDuplicate: { id: Schema.String },
  SucceededDuplicateView: {},
  FailedDuplicateView: { reason: Schema.String },
  ClickedDelete: { id: Schema.String },
  ClickedKeep: {},
  ClickedConfirmDelete: { id: Schema.String, version: Schema.Number, title: Schema.String },
  SucceededDeleteView: { id: Schema.String, version: Schema.Number, title: Schema.String, view: SavedView },
  FailedDeleteView: { reason: Schema.String },
  ClickedUndoDelete: {},
  SucceededRestoreView: {},
  FailedRestoreView: { reason: Schema.String },
  ClickedRetry: {},
})

export class DuplicateView extends Command.Service<DuplicateView>()("views/DuplicateView", {
  args: { scope: Scope, id: Schema.String },
  success: ViewsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id }: { readonly scope: Scope; readonly id: string }) =>
      duplicateStoredView(scope, id).pipe(Effect.match({ onSuccess: () => ViewsMessage.SucceededDuplicateView(), onFailure: (reason) => ViewsMessage.FailedDuplicateView({ reason }) })),
    ),
  )
}

export class DeleteView extends Command.Service<DeleteView>()("views/DeleteView", {
  args: { scope: Scope, id: Schema.String, version: Schema.Number, title: Schema.String },
  success: ViewsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, version, title }: { readonly scope: Scope; readonly id: string; readonly version: number; readonly title: string }) =>
      deleteStoredView(scope, id, version).pipe(
        Effect.match({ onSuccess: (deleted) => ViewsMessage.SucceededDeleteView({ id, version: deleted.version, title, view: deleted.view }), onFailure: (reason) => ViewsMessage.FailedDeleteView({ reason }) }),
      ),
    ),
  )
}

export class RestoreView extends Command.Service<RestoreView>()("views/RestoreView", {
  args: { scope: Scope, id: Schema.String, version: Schema.Number, view: SavedView },
  success: ViewsMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, version, view }: { readonly scope: Scope; readonly id: string; readonly version: number; readonly view: SavedView }) =>
      restoreStoredView(scope, id, view, version).pipe(Effect.match({ onSuccess: () => ViewsMessage.SucceededRestoreView(), onFailure: (reason) => ViewsMessage.FailedRestoreView({ reason }) })),
    ),
  )
}

const RemovedView = Schema.Struct({ id: Schema.String, version: Schema.Number, title: Schema.String, view: SavedView })

export const ViewsPageNoDeps = Html.component({
  name: "ViewsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({
    cursors: Schema.Array(Schema.NullOr(Schema.String)),
    confirming: Schema.NullOr(Schema.String),
    busy: Schema.NullOr(Schema.String),
    error: Schema.NullOr(Schema.String),
    removed: Schema.NullOr(RemovedView),
  }),
  message: ViewsMessage,
  queries: {
    pages: {
      queryMany: ListDefinitions,
      args: ({ props, model }) => {
        const scope = props.scope
        return scope === null ? [] : model.cursors.map((cursor) => ({ scope, kind: "view" as const, cursor }))
      },
    },
  },
}).make({
  init: () => ({ cursors: [null], confirming: null, busy: null, error: null, removed: null }),
  update: ($, message) => {
    const scope = $.props.scope
    return ViewsMessage.match(message, {
      ClickedShowMore: ({ cursor }) => $.evolve({ cursors: (cursors) => (cursors.includes(cursor) ? cursors : [...cursors, cursor]) }),
      ClickedDuplicate: ({ id }) => (scope === null ? $.model : $.evolve({ busy: id, error: null }).run(DuplicateView.make({ scope, id }))),
      SucceededDuplicateView: () => $.evolve({ busy: null }),
      FailedDuplicateView: ({ reason }) => $.evolve({ busy: null, error: reason }),
      ClickedDelete: ({ id }) => $.evolve({ confirming: id, error: null }),
      ClickedKeep: () => $.evolve({ confirming: null }),
      ClickedConfirmDelete: ({ id, version, title }) => (scope === null ? $.model : $.evolve({ confirming: null, busy: id, error: null }).run(DeleteView.make({ scope, id, version, title }))),
      SucceededDeleteView: ({ id, version, title, view }) => $.evolve({ busy: null, removed: { id, version, title, view } }),
      FailedDeleteView: ({ reason }) => $.evolve({ busy: null, error: reason }),
      ClickedUndoDelete: () =>
        scope === null || $.model.removed === null
          ? $.model
          : $.evolve({ busy: $.model.removed.id, error: null }).run(RestoreView.make({ scope, id: $.model.removed.id, version: $.model.removed.version, view: $.model.removed.view })),
      SucceededRestoreView: () => $.evolve({ busy: null, removed: null }),
      FailedRestoreView: ({ reason }) => $.evolve({ busy: null, error: reason }),
      ClickedRetry: () => $.run(RefreshDefinitions.make()),
    })
  },
  head: () => [Head.title("Views")],
  view: (h, model) => {
    const send = ViewsMessage
    const first = h.queries.pages[0]?.result
    const loaded = h.queries.pages.flatMap(({ result }) => (AsyncResult.isSuccess(result) ? [result.value] : []))
    const items = loaded.flatMap((page) => page.items).filter((item, index, all) => all.findIndex((other) => other.id === item.id) === index)
    const last = loaded.at(-1)
    const next = last !== undefined && last.cursor !== null && !model.cursors.includes(last.cursor) ? last.cursor : null
    const loadingMore = h.queries.pages.slice(1).some(({ result }) => AsyncResult.isInitial(result) || AsyncResult.isWaiting(result))
    return h.section.attr("data-views-page", "").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      PageHeader(h, {
        title: "Views",
        description: "Saved slices of your records — filter, sort and columns checked and stored by the cell.",
        meta: h.props.scope === null ? [] : [LinkButton(h, { href: AppRoute.ViewNew.href(), variant: "primary", size: "sm" }).children(Icon(h, Plus), "New view")],
      }),
      h.props.scope === null
        ? h.p.attr("role", "status").class("text-muted-foreground").children("This workspace has no data cell yet.")
        : h.div.class("flex flex-col gap-6").children(
            StatStrip(h).children(
              KpiTile(h, { icon: Bookmark, label: "Saved views", value: first !== undefined && AsyncResult.isSuccess(first) ? String(items.length) : "—", sub: next === null ? "stored on the cell" : "more pages available" }),
            ),
            model.error === null ? null : h.p.attr("role", "alert").class("rounded-(--radius-row) border border-destructive/25 bg-destructive/10 px-3.5 py-2.5 text-body text-destructive-text").children(model.error),
            model.removed === null
              ? null
              : h.div.attr("role", "status").class("flex flex-wrap items-center gap-3 rounded-(--radius-row) border border-line bg-card px-3.5 py-2.5 text-body").children(
                  `Deleted “${model.removed.title || "Untitled view"}”.`,
                  Button(h, { onPress: send.ClickedUndoDelete(), size: "sm", variant: "ghost", busy: model.busy === model.removed.id }).children(Icon(h, Undo2), "Undo"),
                ),
            first === undefined
              ? null
              : ReadView(h, first, {
                  label: "Reading saved views",
                  onRetry: send.ClickedRetry(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: () =>
                    items.length === 0
                      ? [
                          h.div.class("rounded-(--radius-well) border border-dashed border-line bg-card").children(
                            EmptyState(h, {
                              icon: Bookmark,
                              title: "No saved views yet",
                              description: "Save a filter, sort and column layout on any object type; the cell checks it before it is kept.",
                              action: [LinkButton(h, { href: AppRoute.ViewNew.href(), size: "sm" }).children(Icon(h, Plus), "New view")],
                            }),
                          ),
                        ]
                      : [
                          h.div.class("grid gap-4 md:grid-cols-2").children(
                            items.map((item) =>
                              h.div.key(item.id).attr("data-view", item.id).children(
                                Panel(h, {
                                  title: item.title === "" ? "Untitled view" : item.title,
                                  icon: Bookmark,
                                  children: [
                                    h.div.class("flex flex-col gap-3 px-3.5 py-3").children(
                                      h.p.class("text-meta text-muted-foreground").children(`Version ${item.version}${item.updatedAtMs > 0 ? ` · saved ${savedAt(item.updatedAtMs)}` : ""}`),
                                      model.confirming === item.id
                                        ? h.div.class("flex flex-wrap items-center gap-2 text-body").children(
                                            `Delete “${item.title || "Untitled view"}”? Its history stays in the cell.`,
                                            Button(h, { onPress: send.ClickedConfirmDelete({ id: item.id, version: item.version, title: item.title }), variant: "destructive", size: "sm" }).children("Delete"),
                                            Button(h, { onPress: send.ClickedKeep(), variant: "ghost", size: "sm" }).children("Keep"),
                                          )
                                        : h.div.class("flex flex-wrap items-center gap-1").children(
                                            LinkButton(h, { href: AppRoute.View.href({ params: { id: item.id } }), variant: "primary", size: "sm" }).children(Icon(h, Eye), "Open"),
                                            LinkButton(h, { href: AppRoute.ViewEdit.href({ params: { id: item.id } }), variant: "ghost", size: "sm" }).children(Icon(h, Pencil), "Edit"),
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

export const ViewsPage = ViewsPageNoDeps.pipe(
  Component.provide([ListDefinitions.layer, RefreshDefinitions.layer, DuplicateView.layer, DeleteView.layer, RestoreView.layer]),
)
