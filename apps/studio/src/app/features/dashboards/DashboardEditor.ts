import { Command, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowDown, ArrowUp, Copy, LayoutDashboard, Pencil, Plus, Redo2, Save, Trash2, Undo2 } from "lucide"

import { Scope } from "#domain/Account"
import { Finding, Question } from "#domain/Answer"
import { cellErrorWords } from "#domain/Cell"
import { Dashboard, StoredDashboard, VIEWS, dashboardField, defaultView, freshTileId, layoutTiles, questionJson, questionOf, tileTitle, viewKey, viewOf, type Tile } from "#domain/Dashboard"
import { duplicate, edit, historyOf, move, redo, remove, replace, undo } from "#domain/Editing"
import { QuestionCatalog, UNEDITABLE, declarationsOf, draftOf, issuesOf, questionFitsDraft } from "#domain/Question"
import { saveDashboard } from "#queries/Dashboards"
import { AdmitDefinition } from "#queries/Definitions"
import { withHttp } from "#services/CellJson"
import { Badge, Button, Drawer, EmptyState, Icon, IconButton, NativeSelect, TextInput } from "#ui"
import { AppNavigation } from "../../navigation.ts"
import { IssueList } from "../answers/AnswerParts.ts"
import { QuestionBuilder } from "../questions/QuestionBuilder.ts"
import { TileAnswer, viewIcon } from "./TileAnswer.ts"

export const DashboardEditorMessage = UiSchema.TaggedEnum({
  UpdatedTitle: { value: Schema.String },
  ChangedTileView: { index: Schema.Number, value: Schema.String },
  ChangedTileWidth: { index: Schema.Number, value: Schema.String },
  ClickedEditTile: { index: Schema.Number },
  ClickedAddTile: {},
  RequestedCloseTileEditor: {},
  UsedQuestion: { question: Question, title: Schema.String },
  ClickedMoveTile: { index: Schema.Number, to: Schema.Number },
  ClickedDuplicateTile: { index: Schema.Number },
  ClickedRemoveTile: { index: Schema.Number },
  ClickedUndo: {},
  ClickedRedo: {},
  ClickedSave: {},
  ClickedOverwrite: {},
  ClickedReloadTheirs: {},
  SucceededSaveDashboard: { id: Schema.String, version: Schema.Number },
  RejectedSaveDashboard: { findings: Schema.Array(Finding) },
  ConflictedSaveDashboard: {},
  FailedSaveDashboard: { reason: Schema.String },
})
type Message = typeof DashboardEditorMessage.Type

export const DashboardEditorEvents = UiSchema.TaggedEnum({ RequestedReload: {} })

export class SaveDashboard extends Command.Service<SaveDashboard>()("dashboards/SaveDashboard", {
  args: { scope: Scope, id: Schema.NullOr(Schema.String), dashboard: Dashboard, expectedVersion: Schema.NullOr(Schema.Number) },
  success: DashboardEditorMessage,
  mode: "queue",
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, dashboard, expectedVersion }: { readonly scope: Scope; readonly id: string | null; readonly dashboard: Dashboard; readonly expectedVersion: number | null }) =>
      saveDashboard(scope, id, dashboard, expectedVersion).pipe(
        Effect.match({
          onSuccess: (installed): Message =>
            installed._tag === "Saved"
              ? DashboardEditorMessage.SucceededSaveDashboard({ id: installed.id, version: installed.version })
              : installed._tag === "Conflict"
                ? DashboardEditorMessage.ConflictedSaveDashboard()
                : DashboardEditorMessage.RejectedSaveDashboard({ findings: installed.findings }),
          onFailure: (error) => DashboardEditorMessage.FailedSaveDashboard({ reason: cellErrorWords(error) }),
        }),
      ),
    ),
  )
}

const DashboardHistory = Schema.Struct({ past: Schema.Array(Dashboard), present: Dashboard, future: Schema.Array(Dashboard) })

const NEW = -1

const same = (left: Dashboard, right: Dashboard): boolean => JSON.stringify(left) === JSON.stringify(right)

const TileCard = (h: Html.H<Message>, options: { readonly tile: Tile; readonly index: number; readonly count: number; readonly invalid: boolean; readonly scope: Scope; readonly catalog: QuestionCatalog }) => {
  const { tile, index } = options
  const send = DashboardEditorMessage
  return h.div
    .key(tile.id)
    .attr("data-field", `tile.${index}`)
    .attr("data-invalid", options.invalid ? "true" : "false")
    .class("flex flex-col gap-3 rounded-(--radius-panel) border bg-card p-3 shadow-(--panel-shadow)", tile.layout.w === 2 && "lg:col-span-2", options.invalid ? "border-destructive" : "border-(--panel-border)")
    .children(
      h.div.class("flex flex-wrap items-center justify-between gap-2").children(
        h.div.class("flex items-center gap-2 text-body").children(Icon(h, viewIcon(tile.view), { class: "size-4 text-(--chart-1)" }), tileTitle(tile)),
        h.div.class("flex items-center").children(
          IconButton(h, { icon: ArrowUp, label: `Move tile ${index + 1} up`, onPress: send.ClickedMoveTile({ index, to: index - 1 }), size: "sm", disabled: index === 0 }),
          IconButton(h, { icon: ArrowDown, label: `Move tile ${index + 1} down`, onPress: send.ClickedMoveTile({ index, to: index + 1 }), size: "sm", disabled: index === options.count - 1 }),
          IconButton(h, { icon: Copy, label: `Duplicate tile ${index + 1}`, onPress: send.ClickedDuplicateTile({ index }), size: "sm" }),
          IconButton(h, { icon: Trash2, label: `Remove tile ${index + 1}`, onPress: send.ClickedRemoveTile({ index }), size: "sm" }),
        ),
      ),
      h.div.class("flex flex-wrap items-end gap-2").children(
        h.div.class("w-40").children(NativeSelect(h, { label: `Tile ${index + 1} view`, hideLabel: true, value: viewKey(tile.view), options: VIEWS, onChange: (value) => send.ChangedTileView({ index, value }) })),
        h.div.class("w-36").children(NativeSelect(h, { label: `Tile ${index + 1} width`, hideLabel: true, value: String(tile.layout.w), options: [{ value: "1", label: "Half width" }, { value: "2", label: "Full width" }], onChange: (value) => send.ChangedTileWidth({ index, value }) })),
        Button(h, { onPress: send.ClickedEditTile({ index }), size: "sm" }).children(Icon(h, Pencil), "Edit question"),
      ),
      h.div.class("rounded-(--radius-well) border border-(--well-border) bg-(--well)").children(TileAnswer(h, { key: tile.id, props: { scope: options.scope, tile, declarations: declarationsOf(options.catalog) } })),
    )
}

export const DashboardEditor = Html.component({
  name: "DashboardEditor",
  props: Schema.Struct({ scope: Scope, catalog: QuestionCatalog, stored: Schema.NullOr(StoredDashboard) }),
  model: Schema.Struct({
    history: DashboardHistory,
    saved: Dashboard,
    at: Schema.NullOr(Schema.Struct({ id: Schema.String, version: Schema.Number })),
    editing: Schema.NullOr(Schema.Number),
    saving: Schema.Boolean,
    conflict: Schema.Boolean,
    findings: Schema.Array(Finding),
    error: Schema.NullOr(Schema.String),
  }),
  message: DashboardEditorMessage,
  events: DashboardEditorEvents,
  queries: {
    admit: {
      query: AdmitDefinition,
      debounce: "400 millis",
      args: ({ props, model }) => {
        const dashboard = model.history.present
        if (dashboard.title.trim() === "" && dashboard.tiles.length === 0) return undefined
        return { scope: props.scope, kind: "dashboard" as const, id: model.at?.id ?? "studio.dashboard.draft", payload: dashboard }
      },
    },
  },
}).make({
  init: ($) => {
    const stored = $.props.stored
    const dashboard = stored?.dashboard ?? { title: "", tiles: [] }
    return { history: historyOf(dashboard), saved: dashboard, at: stored === null ? null : { id: stored.id, version: stored.version }, editing: null, saving: false, conflict: false, findings: [], error: null }
  },
  update: ($, message) => {
    const dashboard = $.model.history.present
    const change = (next: Dashboard) => $.evolve({ history: (history) => edit(history, next), findings: [] })
    const tiles = (next: readonly Tile[]) => change({ ...dashboard, tiles: layoutTiles(next) })
    const at = (index: number) => dashboard.tiles[index]
    const save = (overwrite: boolean) => {
      const dirty = !same(dashboard, $.model.saved)
      if ($.model.saving || (!overwrite && !dirty)) return $.model
      return $.evolve({ saving: true, error: null, conflict: false }).run(SaveDashboard.make({ scope: $.props.scope, id: $.model.at?.id ?? null, dashboard, expectedVersion: overwrite ? null : $.model.at?.version ?? null }))
    }
    return DashboardEditorMessage.match(message, {
      UpdatedTitle: ({ value }) => change({ ...dashboard, title: value }),
      ChangedTileView: ({ index, value }) => {
        const tile = at(index)
        return tile === undefined ? $.model : tiles(replace(dashboard.tiles, index, { ...tile, view: viewOf(value) }))
      },
      ChangedTileWidth: ({ index, value }) => {
        const tile = at(index)
        return tile === undefined ? $.model : tiles(replace(dashboard.tiles, index, { ...tile, layout: { ...tile.layout, w: Number(value) } }))
      },
      ClickedEditTile: ({ index }) => $.evolve({ editing: index }),
      ClickedAddTile: () => $.evolve({ editing: NEW }),
      RequestedCloseTileEditor: () => $.evolve({ editing: null }),
      UsedQuestion: ({ question, title }) => {
        const editing = $.model.editing
        if (editing === null) return $.model
        if (editing === NEW) {
          const view = defaultView(question)
          return tiles([...dashboard.tiles, { id: freshTileId(dashboard.tiles), title, question: questionJson(question), view, layout: { x: 0, y: 0, w: view.kind === "number" ? 1 : 2, h: 1 } }]).evolve({ editing: null })
        }
        const tile = at(editing)
        return tile === undefined ? $.evolve({ editing: null }) : tiles(replace(dashboard.tiles, editing, { ...tile, title, question: questionJson(question) })).evolve({ editing: null })
      },
      ClickedMoveTile: ({ index, to }) => tiles(move(dashboard.tiles, index, to)),
      ClickedDuplicateTile: ({ index }) => tiles(duplicate(dashboard.tiles, index, (tile) => ({ ...tile, id: freshTileId(dashboard.tiles) }))),
      ClickedRemoveTile: ({ index }) => tiles(remove(dashboard.tiles, index)),
      ClickedUndo: () => $.evolve({ history: undo }),
      ClickedRedo: () => $.evolve({ history: redo }),
      ClickedSave: () => save(false),
      ClickedOverwrite: () => save(true),
      ClickedReloadTheirs: () => $.emit(DashboardEditorEvents.RequestedReload()),
      SucceededSaveDashboard: ({ id, version }) => {
        const fresh = $.model.at === null
        const step = $.evolve({ saving: false, at: { id, version }, saved: dashboard, findings: [], conflict: false })
        return fresh ? step.run(AppNavigation.DashboardEdit.replace({ params: { id } }).pipe(Command.asNoop)) : step
      },
      RejectedSaveDashboard: ({ findings }) => $.evolve({ saving: false, findings }),
      ConflictedSaveDashboard: () => $.evolve({ saving: false, conflict: true }),
      FailedSaveDashboard: ({ reason }) => $.evolve({ saving: false, error: reason.startsWith("Not saved") ? reason : `Not saved. ${reason}` }),
    })
  },
  view: (h, model) => {
    const props = h.props
    const dashboard = model.history.present
    const send = DashboardEditorMessage
    const admission = h.queries.admit
    const live = AsyncResult.isSuccess(admission) && admission.value._tag === "Rejected" ? admission.value.findings : []
    const issues = issuesOf(model.findings.length > 0 ? model.findings : live, dashboardField)
    const invalid = (field: string) => issues.some((issue) => issue.field === field)
    const dirty = !same(dashboard, model.saved)
    const editing = model.editing
    const open = editing === null || editing === NEW ? undefined : dashboard.tiles[editing]
    const question = open === undefined ? Option.none() : questionOf(open)
    return h.div.attr("data-dashboard-editor", "").class("flex flex-col gap-4").children(
      h.div.class("flex flex-wrap items-center gap-2 rounded-(--radius-well) border border-line bg-card px-2 py-1.5 shadow-control").children(
        IconButton(h, { icon: Undo2, label: "Undo", onPress: send.ClickedUndo(), size: "sm", disabled: model.history.past.length === 0 }),
        IconButton(h, { icon: Redo2, label: "Redo", onPress: send.ClickedRedo(), size: "sm", disabled: model.history.future.length === 0 }),
        model.at === null ? null : Badge(h).children(`Version ${model.at.version}`),
        h.span.class("text-meta text-muted-foreground").children(dirty ? "Unsaved changes" : model.at === null ? "Not saved yet" : "Saved"),
        h.span.class("ms-auto").children(Button(h, { onPress: send.ClickedSave(), variant: "primary", size: "sm", busy: model.saving, disabled: !dirty }).children(Icon(h, Save), model.saving ? "Saving…" : "Save")),
      ),
      model.error === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.error),
      model.conflict
        ? h.div.attr("role", "alert").class("flex flex-wrap items-center gap-2 rounded-(--radius-well) border border-destructive/40 bg-card p-3 text-body").children(
            h.span.children("Someone saved a newer version of this dashboard since you opened it."),
            Button(h, { onPress: send.ClickedReloadTheirs(), size: "sm" }).children("Reload theirs"),
            Button(h, { onPress: send.ClickedOverwrite(), variant: "destructive", size: "sm" }).children("Overwrite with mine"),
          )
        : null,
      IssueList(h, { title: "The cell refused this dashboard", issues }),
      h.div.class("max-w-xl").children(TextInput(h, { label: "Title", field: "title", value: dashboard.title, placeholder: "e.g. Weekly operations", invalid: invalid("title"), onInput: (value) => send.UpdatedTitle({ value }) })),
      h.div.attr("data-field", "tiles").class("grid items-start gap-4 lg:grid-cols-2").children(
        dashboard.tiles.length === 0 ? h.div.class("rounded-(--radius-well) border border-dashed border-line bg-card lg:col-span-2").children(EmptyState(h, { icon: LayoutDashboard, title: "No questions on this dashboard yet." })) : null,
        dashboard.tiles.map((tile, index) => TileCard(h, { tile, index, count: dashboard.tiles.length, invalid: invalid(`tile.${index}`), scope: props.scope, catalog: props.catalog })),
      ),
      h.div.children(Button(h, { onPress: send.ClickedAddTile(), size: "sm" }).children(Icon(h, Plus), "Add question")),
      Drawer(h, {
        key: "tile-editor",
        open: editing !== null,
        title: open === undefined ? "Add a question" : `Edit “${tileTitle(open)}”`,
        description: "The server's checker must admit the question before it joins the dashboard.",
        onRequestOpen: send.RequestedCloseTileEditor(),
        onRequestClose: send.RequestedCloseTileEditor(),
        children: [
          editing === null
            ? null
            : QuestionBuilder(h, {
                key: `tile-${editing}`,
                props: {
                  scope: props.scope,
                  catalog: props.catalog,
                  initial: Option.match(question, { onNone: () => null, onSome: (stored) => draftOf(stored, open?.title) }),
                  unsupported: Option.match(question, { onNone: () => null, onSome: (stored) => (questionFitsDraft(stored, props.catalog) ? null : UNEDITABLE) }),
                  usable: true,
                },
                onEmit: { Used: ({ question: used, title }) => send.UsedQuestion({ question: used, title }) },
              }),
        ],
      }),
    )
  },
})
