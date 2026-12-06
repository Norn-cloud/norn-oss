import { Command, Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Bookmark, Pencil, Save, Trash2, Undo2 } from "lucide"

import { Scope } from "#domain/Account"
import { SavedView, StoredView, VIEW_KIND, cleanView, newViewId, viewDiffers, viewOfQuery } from "#domain/SavedViews"
import { GetTypeViews, SavedViewsTag } from "#queries/SavedViews"
import { NornHost } from "#services/NornHost"
import { Button, Dialog, Form, Icon, TextField } from "#ui"
import { GridQuery } from "./GridMessage.ts"

export const SaveIntent = Schema.Literals(["created", "updated", "renamed", "restored"])
export type SaveIntent = typeof SaveIntent.Type

export const ViewsBarEvents = UiSchema.TaggedEnum({
  OpenedView: { view: Schema.NullOr(StoredView) },
})

export const ViewsBarMessage = UiSchema.TaggedEnum({
  ClickedAllRecords: {},
  ClickedView: { id: Schema.String },
  RequestedOpenCreate: {},
  RequestedCloseCreate: {},
  RequestedOpenRename: {},
  RequestedCloseRename: {},
  UpdatedTitle: { text: Schema.String },
  SubmittedCreate: {},
  SubmittedRename: {},
  ClickedUpdateView: {},
  ClickedDeleteView: {},
  ClickedUndo: {},
  SucceededSaveView: { view: StoredView, intent: SaveIntent },
  FailedSaveView: { problem: Schema.String, intent: SaveIntent },
  SucceededRetireView: { view: StoredView, retired: Schema.Number },
  FailedRetireView: { problem: Schema.String },
})
export type ViewsBarMessage = typeof ViewsBarMessage.Type

const Installed = Schema.Struct({ id: Schema.String, version: Schema.NumberFromString })

const problemOf = (status: number, code: string, message: string, diagnostics: readonly { readonly message: string }[]): string => {
  if (status === 409 && code === "definition.version_conflict") return "Someone changed this view since you opened it. Open it again to see their version."
  const found = diagnostics.map(({ message: text }) => text).join(" ")
  return found !== "" ? found : message !== "" ? message : "The cell refused this view."
}

const lost = () => "The cell did not answer; the view may not have been saved."

export class SaveView extends Command.Service<SaveView>()("records/SaveView", {
  args: { scope: Scope, id: Schema.NullOr(Schema.String), view: SavedView, expectedVersion: Schema.NullOr(Schema.Number), intent: SaveIntent },
  success: ViewsBarMessage,
  invalidates: () => [SavedViewsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, id, view, expectedVersion, intent }) => {
        const payload = cleanView(view)
        const target = id ?? newViewId(view.objectType, view.title, crypto.randomUUID().slice(0, 8))
        return Effect.tryPromise({
          try: (signal) =>
            host.client(scope).post("/v1/definitions:install", { body: { kind: VIEW_KIND, id: target, payload, ...(expectedVersion === null ? {} : { expectedVersion }) }, signal }),
          catch: lost,
        }).pipe(
          Effect.flatMap((result) =>
            result.kind === "refused"
              ? Effect.fail(problemOf(result.status, result.code, result.message, result.diagnostics))
              : Schema.decodeUnknownEffect(Installed)(result.document).pipe(Effect.mapError(() => "The cell's answer to the save could not be read.")),
          ),
          Effect.match({
            onSuccess: (installed) => ViewsBarMessage.SucceededSaveView({ view: { id: installed.id, version: installed.version, scope, view: payload }, intent }),
            onFailure: (problem) => ViewsBarMessage.FailedSaveView({ problem, intent }),
          }),
        )
      }
    }),
  )
}

export class RetireView extends Command.Service<RetireView>()("records/RetireView", {
  args: { stored: StoredView },
  success: ViewsBarMessage,
  invalidates: () => [SavedViewsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ stored }) =>
        Effect.tryPromise({
          try: (signal) => host.client(stored.scope).post("/v1/definitions/{id}:retire", { path: { id: stored.id }, body: { expectedVersion: stored.version }, signal }),
          catch: lost,
        }).pipe(
          Effect.flatMap((result) =>
            result.kind === "refused"
              ? Effect.fail(problemOf(result.status, result.code, result.message, result.diagnostics))
              : Schema.decodeUnknownEffect(Installed)(result.document).pipe(Effect.mapError(() => "The cell's answer to the delete could not be read.")),
          ),
          Effect.match({
            onSuccess: (retired) => ViewsBarMessage.SucceededRetireView({ view: stored, retired: retired.version }),
            onFailure: (problem) => ViewsBarMessage.FailedRetireView({ problem }),
          }),
        )
    }),
  )
}

const Undo = Schema.Struct({ view: StoredView, retired: Schema.Number })

export const ViewsBarModel = Schema.Struct({
  creating: Schema.Boolean,
  renaming: Schema.Boolean,
  title: Schema.String,
  busy: Schema.Boolean,
  notice: Schema.NullOr(Schema.String),
  undo: Schema.NullOr(Undo),
})

const TAB = "inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-body outline-none transition-colors focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]"

export const ViewsBarNoDeps = Html.component({
  name: "ViewsBar",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String, open: Schema.NullOr(StoredView), query: Schema.NullOr(GridQuery) }),
  model: ViewsBarModel,
  message: ViewsBarMessage,
  events: ViewsBarEvents,
  queries: { views: { query: GetTypeViews, args: ({ props }) => ({ scope: props.scope, objectType: props.objectType }) } },
  restore: (model) => ({ ...model, busy: false }),
}).make({
  init: () => ({ creating: false, renaming: false, title: "", busy: false, notice: null, undo: null }),
  update: ($, message) => {
    const open = $.props.open
    const shown = (title: string) => ($.props.query === null ? undefined : viewOfQuery(title, $.props.objectType, $.props.query))
    return ViewsBarMessage.match(message, {
      ClickedAllRecords: () => $.emit(ViewsBarEvents.OpenedView({ view: null })),
      ClickedView: ({ id }) => {
        const views = AsyncResult.isSuccess($.queries.views) ? $.queries.views.value : []
        const view = views.find((candidate) => candidate.id === id)
        return view === undefined ? $.model : $.emit(ViewsBarEvents.OpenedView({ view }))
      },
      RequestedOpenCreate: () => $.evolve({ creating: true, title: "", notice: null }),
      RequestedCloseCreate: () => $.evolve({ creating: false }),
      RequestedOpenRename: () => $.evolve({ renaming: true, title: open?.view.title ?? "", notice: null }),
      RequestedCloseRename: () => $.evolve({ renaming: false }),
      UpdatedTitle: ({ text }) => $.evolve({ title: text }),
      SubmittedCreate: () => {
        const view = shown($.model.title.trim())
        if (view === undefined || $.model.title.trim() === "" || $.model.busy) return $.model
        return $.evolve({ busy: true }).run(SaveView.make({ scope: $.props.scope, id: null, view, expectedVersion: null, intent: "created" }))
      },
      SubmittedRename: () => {
        if (open === null || $.model.title.trim() === "" || $.model.busy) return $.model
        return $.evolve({ busy: true }).run(SaveView.make({ scope: open.scope, id: open.id, view: { ...open.view, title: $.model.title.trim() }, expectedVersion: open.version, intent: "renamed" }))
      },
      ClickedUpdateView: () => {
        const view = open === null ? undefined : shown(open.view.title)
        if (open === null || view === undefined || $.model.busy) return $.model
        return $.evolve({ busy: true }).run(SaveView.make({ scope: open.scope, id: open.id, view: { ...open.view, ...view }, expectedVersion: open.version, intent: "updated" }))
      },
      ClickedDeleteView: () => (open === null || $.model.busy ? $.model : $.evolve({ busy: true }).run(RetireView.make({ stored: open }))),
      ClickedUndo: () => {
        const undo = $.model.undo
        if (undo === null || $.model.busy) return $.model
        return $.evolve({ busy: true }).run(SaveView.make({ scope: undo.view.scope, id: undo.view.id, view: undo.view.view, expectedVersion: undo.retired, intent: "restored" }))
      },
      SucceededSaveView: ({ view, intent }) =>
        $.evolve({
          busy: false,
          creating: false,
          renaming: false,
          undo: null,
          notice: intent === "created" ? `Saved “${view.view.title}”.` : intent === "restored" ? `Restored “${view.view.title}”.` : intent === "renamed" ? `Renamed to “${view.view.title}”.` : "View updated.",
        }).emit(ViewsBarEvents.OpenedView({ view })),
      FailedSaveView: ({ problem, intent }) => $.evolve({ busy: false, notice: intent === "restored" ? `Not restored. ${problem}` : problem }),
      SucceededRetireView: ({ view, retired }) => $.evolve({ busy: false, notice: `Deleted “${view.view.title}”.`, undo: { view, retired } }).emit(ViewsBarEvents.OpenedView({ view: null })),
      FailedRetireView: ({ problem }) => $.evolve({ busy: false, notice: problem }),
    })
  },
  view: (h, model) => {
    const open = h.props.open
    const views = AsyncResult.isSuccess(h.queries.views) ? h.queries.views.value : []
    const shown = open === null || h.props.query === null ? undefined : viewOfQuery(open.view.title, open.view.objectType, h.props.query)
    const changed = open !== null && shown !== undefined && viewDiffers(open.view, shown)
    const tab = (active: boolean) => [TAB, active ? "bg-card text-foreground shadow-control ring-1 ring-(--panel-border)" : "text-muted-foreground hover:text-foreground"]
    return h.div.class("flex flex-col gap-2").children(
      h.div.attr("role", "tablist").attr("aria-label", "Views").class("flex flex-wrap items-center gap-1.5").children(
        h.button.attr("type", "button").attr("role", "tab").attr("aria-selected", open === null ? "true" : "false").class(...tab(open === null)).on("click", ViewsBarMessage.ClickedAllRecords()).children("All records"),
        views.map((stored) =>
          h.button
            .key(stored.id)
            .attr("type", "button")
            .attr("role", "tab")
            .attr("aria-selected", open?.id === stored.id ? "true" : "false")
            .class(...tab(open?.id === stored.id))
            .on("click", ViewsBarMessage.ClickedView({ id: stored.id }))
            .children(Icon(h, Bookmark, { class: "size-3.5" }), stored.view.title),
        ),
        AsyncResult.isFailure(h.queries.views) ? h.span.class("text-meta text-muted-foreground").children("Saved views could not be read.") : null,
        h.span.class("flex-1"),
        open === null
          ? null
          : [
              Button(h, { onPress: ViewsBarMessage.ClickedUpdateView(), size: "sm", disabled: !changed, busy: model.busy })
                .attr("title", changed ? "Save the grid's filter, sort and columns into this view" : "The grid shows this view as saved")
                .children(Icon(h, Save, { class: "size-3.5" }), "Update view"),
              Button(h, { onPress: ViewsBarMessage.RequestedOpenRename(), size: "sm", variant: "ghost" }).children(Icon(h, Pencil, { class: "size-3.5" }), "Rename"),
              Button(h, { onPress: ViewsBarMessage.ClickedDeleteView(), size: "sm", variant: "destructive", disabled: model.busy }).children(Icon(h, Trash2, { class: "size-3.5" }), "Delete"),
            ],
        Button(h, { onPress: ViewsBarMessage.RequestedOpenCreate(), size: "sm", disabled: h.props.query === null }).children(Icon(h, Bookmark, { class: "size-3.5" }), "Save as view"),
      ),
      model.notice === null
        ? null
        : h.p.attr("role", "status").class("flex items-center gap-2 text-meta text-muted-foreground").children(
            model.notice,
            model.undo === null ? null : Button(h, { onPress: ViewsBarMessage.ClickedUndo(), size: "xs", variant: "ghost", disabled: model.busy }).children(Icon(h, Undo2, { class: "size-3" }), "Undo"),
          ),
      Dialog(h, {
        key: "create",
        open: model.creating,
        title: "Save as view",
        description: "The cell keeps the grid's filter, sort and columns under this name.",
        onRequestOpen: ViewsBarMessage.RequestedOpenCreate(),
        onRequestClose: ViewsBarMessage.RequestedCloseCreate(),
        children: [
          Form(h, ViewsBarMessage.SubmittedCreate()).children(
            TextField(h, { key: "create-title", label: "View name", name: "title", value: model.title, onUpdate: (text) => ViewsBarMessage.UpdatedTitle({ text }) }),
            Button(h, { onPress: ViewsBarMessage.SubmittedCreate(), variant: "primary", size: "sm", submit: true, busy: model.busy, disabled: model.title.trim() === "" }).children("Save view"),
          ),
        ],
      }),
      Dialog(h, {
        key: "rename",
        open: model.renaming,
        title: "Rename view",
        onRequestOpen: ViewsBarMessage.RequestedOpenRename(),
        onRequestClose: ViewsBarMessage.RequestedCloseRename(),
        children: [
          Form(h, ViewsBarMessage.SubmittedRename()).children(
            TextField(h, { key: "rename-title", label: "View name", name: "title", value: model.title, onUpdate: (text) => ViewsBarMessage.UpdatedTitle({ text }) }),
            Button(h, { onPress: ViewsBarMessage.SubmittedRename(), variant: "primary", size: "sm", submit: true, busy: model.busy, disabled: model.title.trim() === "" }).children("Rename"),
          ),
        ],
      }),
    )
  },
})

export const ViewsBar = ViewsBarNoDeps.pipe(Component.provide([GetTypeViews.layer, SaveView.layer, RetireView.layer]))
