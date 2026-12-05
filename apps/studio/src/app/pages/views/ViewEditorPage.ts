import { Command, Component, Head, Router, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowDown, ArrowUp, Bookmark, Eye, Plus, Rows3, Trash2 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { failureWords } from "#domain/Definition"
import { catalogOfModel } from "#domain/Model"
import {
  ClauseOp,
  DEFAULT_SPACES,
  LIMITS,
  OP_WORDS,
  SavedView,
  SortKey,
  StoredView,
  VALUELESS,
  cellText,
  clauseOf,
  clauseValueText,
  opsFor,
  sortKeys,
  sortText,
  viewField,
  viewTitle,
} from "#domain/SavedView"
import { DefinitionsTag, RefreshDefinitions } from "#queries/Definitions"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetRecordsPreview } from "#queries/Records"
import { GetView, saveView } from "#queries/Views"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { withHttp } from "#services/CellJson"
import { Badge, Button, CheckToggle, EmptyState, Icon, LinkButton, NativeSelect, Panel, ReadView, TextInput } from "#ui"
import type { Concept, Field } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { AppRoute } from "../../routes.ts"

const HIDDEN_FIELDS = new Set(["id", "label", "display_name"])

const DraftClause = Schema.Struct({
  property: Schema.String,
  op: ClauseOp,
  value: Schema.String,
})
type DraftClause = typeof DraftClause.Type

const FieldIssue = Schema.Struct({
  field: Schema.NullOr(Schema.String),
  code: Schema.String,
  message: Schema.String,
})

const ViewEditorMessage = UiSchema.TaggedEnum({
  UpdatedTitle: { text: Schema.String },
  UpdatedDescription: { text: Schema.String },
  UpdatedSpace: { text: Schema.String },
  PickedObjectType: { objectType: Schema.String },
  ClickedAddClause: {},
  PickedClauseProperty: { index: Schema.Number, property: Schema.String },
  PickedClauseOp: { index: Schema.Number, op: ClauseOp },
  UpdatedClauseValue: { index: Schema.Number, value: Schema.String },
  ClickedRemoveClause: { index: Schema.Number },
  ClickedAddSort: {},
  PickedSortProperty: { index: Schema.Number, property: Schema.String },
  ToggledSortDirection: { index: Schema.Number },
  ClickedRemoveSort: { index: Schema.Number },
  ToggledColumn: { id: Schema.String },
  ClickedSave: {},
  SucceededSave: { id: Schema.String },
  RejectedSave: { issues: Schema.Array(FieldIssue), summary: Schema.String },
  ConflictedSave: {},
  FailedSave: { reason: Schema.String },
  NavigatedAfterSave: {},
  ClickedReload: {},
})

export class SaveViewCommand extends Command.Service<SaveViewCommand>()("views/SaveView", {
  args: { scope: Scope, id: Schema.NullOr(Schema.String), view: SavedView, expectedVersion: Schema.NullOr(Schema.Number) },
  success: ViewEditorMessage,
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, view, expectedVersion }: { readonly scope: Scope; readonly id: string | null; readonly view: SavedView; readonly expectedVersion: number | null }) =>
      saveView(scope, id, view, expectedVersion).pipe(
        Effect.match({
          onSuccess: (installed) => {
            if (installed._tag === "Saved") return ViewEditorMessage.SucceededSave({ id: installed.id })
            if (installed._tag === "Conflict") return ViewEditorMessage.ConflictedSave()
            return ViewEditorMessage.RejectedSave({
              issues: installed.findings.map(({ code, message, pointer }) => ({ field: viewField(pointer), code, message })),
              summary: failureWords(installed.findings, "The cell refused this view."),
            })
          },
          onFailure: (error) => ViewEditorMessage.FailedSave({ reason: cellErrorWords(error) }),
        }),
      ),
    ),
  )
}

const fieldsOf = (concept: Concept | undefined): readonly Field[] => (concept?.fields ?? []).filter(({ id }) => !HIDDEN_FIELDS.has(id))

const clausesFromView = (view: SavedView | undefined): readonly DraftClause[] =>
  (view?.filter?.all ?? []).map((clause) => ({
    property: clause.property,
    op: clause.op,
    value: clauseValueText(clause),
  }))

const draftToView = (
  model: {
    readonly title: string
    readonly description: string
    readonly space: string
    readonly objectType: string
    readonly clauses: readonly DraftClause[]
    readonly sort: readonly SortKey[]
    readonly columns: readonly string[]
  },
  fields: readonly { readonly id: string; readonly kind: string }[],
): SavedView => {
  const sort = sortText(model.sort)
  const filter = model.clauses.length === 0 ? undefined : { all: model.clauses.map((clause) => clauseOf(clause.property, clause.op, clause.value, fields.find(({ id }) => id === clause.property)?.kind ?? "text")) }
  return {
    title: model.title,
    objectType: model.objectType,
    ...(model.description.trim() === "" ? {} : { description: model.description }),
    ...(model.space.trim() === "" ? {} : { space: model.space }),
    ...(filter === undefined ? {} : { filter }),
    ...(sort === undefined ? {} : { sort }),
    ...(model.columns.length === 0 ? {} : { columns: model.columns }),
  }
}

export const ViewEditorFormNoDeps = Html.component({
  name: "ViewEditorForm",
  props: Schema.Struct({
    scope: Scope,
    stored: Schema.NullOr(StoredView),
    types: Schema.Array(Schema.Struct({ name: Schema.String, title: Schema.String, fields: Schema.Array(Schema.Struct({ id: Schema.String, label: Schema.String, kind: Schema.String })) })),
  }),
  model: Schema.Struct({
    title: Schema.String,
    description: Schema.String,
    space: Schema.String,
    objectType: Schema.String,
    clauses: Schema.Array(DraftClause),
    sort: Schema.Array(SortKey),
    columns: Schema.Array(Schema.String),
    saving: Schema.Boolean,
    conflict: Schema.Boolean,
    error: Schema.NullOr(Schema.String),
    issues: Schema.Array(FieldIssue),
  }),
  message: ViewEditorMessage,
  events: UiSchema.TaggedEnum({ RequestedReload: {} }),
  queries: {
    preview: {
      query: GetRecordsPreview,
      args: ({ props, model }) => {
        if (model.objectType === "") return undefined
        const type = props.types.find(({ name }) => name === model.objectType)
        const fields = type?.fields ?? []
        const filter = model.clauses.length === 0 ? "" : JSON.stringify({ all: model.clauses.map((clause) => clauseOf(clause.property, clause.op, clause.value, fields.find(({ id }) => id === clause.property)?.kind ?? "text")) })
        return { scope: props.scope, objectType: model.objectType, sort: sortText(model.sort) ?? "", filter, limit: 8 }
      },
    },
  },
}).make({
  init: ($) => {
    const view = $.props.stored?.view
    const objectType = view?.objectType ?? $.props.types[0]?.name ?? ""
    return {
      title: view?.title ?? "",
      description: view?.description ?? "",
      space: view?.space ?? "",
      objectType,
      clauses: clausesFromView(view),
      sort: sortKeys(view?.sort),
      columns: view?.columns ?? [],
      saving: false,
      conflict: false,
      error: null,
      issues: [],
    }
  },
  update: ($, message) => {
    const type = $.props.types.find(({ name }) => name === $.model.objectType)
    const fields = type?.fields ?? []
    const kindOf = (property: string): string => fields.find(({ id }) => id === property)?.kind ?? "text"
    return ViewEditorMessage.match(message, {
      UpdatedTitle: ({ text }) => $.evolve({ title: text, error: null }),
      UpdatedDescription: ({ text }) => $.evolve({ description: text, error: null }),
      UpdatedSpace: ({ text }) => $.evolve({ space: text, error: null }),
      PickedObjectType: ({ objectType }) => $.evolve({ objectType, clauses: [], sort: [], columns: [], error: null, issues: [] }),
      ClickedAddClause: () => {
        const first = fields[0]
        if (first === undefined || $.model.clauses.length >= LIMITS.clauses) return $.model
        const op = opsFor(first.kind)[0] ?? "eq"
        return $.evolve({ clauses: (clauses) => [...clauses, { property: first.id, op, value: first.kind === "boolean" ? "true" : "" }] })
      },
      PickedClauseProperty: ({ index, property }) => {
        const nextKind = kindOf(property)
        const nextOp = opsFor(nextKind)[0] ?? "eq"
        return $.evolve({
          clauses: (clauses) => clauses.map((clause, current) => (current === index ? { property, op: nextOp, value: nextKind === "boolean" ? "true" : "" } : clause)),
        })
      },
      PickedClauseOp: ({ index, op }) =>
        $.evolve({
          clauses: (clauses) => clauses.map((clause, current) => (current === index ? { ...clause, op, value: VALUELESS.has(op) ? "" : clause.value } : clause)),
        }),
      UpdatedClauseValue: ({ index, value }) =>
        $.evolve({
          clauses: (clauses) => clauses.map((clause, current) => (current === index ? { ...clause, value } : clause)),
        }),
      ClickedRemoveClause: ({ index }) => $.evolve({ clauses: (clauses) => clauses.filter((_, current) => current !== index) }),
      ClickedAddSort: () => {
        const unused = fields.find((field) => !$.model.sort.some(({ property }) => property === field.id))
        if (unused === undefined || $.model.sort.length >= LIMITS.sortKeys) return $.model
        return $.evolve({ sort: (sort) => [...sort, { property: unused.id, direction: "asc" as const }] })
      },
      PickedSortProperty: ({ index, property }) =>
        $.evolve({
          sort: (sort) => sort.map((entry, current) => (current === index ? { ...entry, property } : entry)),
        }),
      ToggledSortDirection: ({ index }) =>
        $.evolve({
          sort: (sort) => sort.map((entry, current) => (current === index ? { ...entry, direction: entry.direction === "asc" ? ("desc" as const) : ("asc" as const) } : entry)),
        }),
      ClickedRemoveSort: ({ index }) => $.evolve({ sort: (sort) => sort.filter((_, current) => current !== index) }),
      ToggledColumn: ({ id }) =>
        $.evolve({
          columns: (columns) => (columns.includes(id) ? columns.filter((column) => column !== id) : [...columns, id]),
        }),
      ClickedSave: () => {
        const view = draftToView($.model, fields)
        return $.evolve({ saving: true, conflict: false, error: null, issues: [] }).run(
          SaveViewCommand.make({
            scope: $.props.scope,
            id: $.props.stored?.id ?? null,
            view,
            expectedVersion: $.props.stored?.version ?? null,
          }),
        )
      },
      SucceededSave: ({ id }) =>
        $.evolve({ saving: false }).run(
          Router.push(AppRoute, AppRoute.View({ params: { id } })).pipe(Command.map(() => ViewEditorMessage.NavigatedAfterSave())),
        ),
      RejectedSave: ({ issues, summary }) => $.evolve({ saving: false, issues, error: summary }),
      ConflictedSave: () => $.evolve({ saving: false, conflict: true, error: "Someone changed this view since it was read; reload to see their revision." }),
      FailedSave: ({ reason }) => $.evolve({ saving: false, error: reason }),
      NavigatedAfterSave: () => $.model,
      ClickedReload: () => $.emit({ _tag: "RequestedReload" }),
    })
  },
  view: (h, model) => {
    const send = ViewEditorMessage
    const type = h.props.types.find(({ name }) => name === model.objectType)
    const fields = type?.fields ?? []
    const fieldInvalid = (name: string): boolean => model.issues.some(({ field }) => field === name)
    const shownColumns = model.columns.length > 0 ? fields.filter(({ id }) => model.columns.includes(id)) : fields.slice(0, 6)
    return h.div.class("grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]").children(
      h.div.class("flex flex-col gap-5").children(
        model.error === null
          ? null
          : h.div.attr("role", "alert").class("flex flex-wrap items-center justify-between gap-2 rounded-(--radius-row) border border-destructive/25 bg-destructive/10 px-3.5 py-2.5 text-body text-destructive-text").children(
              h.span.children(model.error),
              model.conflict ? Button(h, { onPress: send.ClickedReload(), size: "xs", variant: "outline" }).children("Reload") : null,
            ),
        Panel(h, {
          title: "View details",
          icon: Bookmark,
          children: [
            h.div.class("flex flex-col gap-4 p-4").children(
              TextInput(h, { label: "Title", field: "title", value: model.title, placeholder: "Open orders awaiting approval", invalid: fieldInvalid("title"), onInput: (text) => send.UpdatedTitle({ text }) }),
              TextInput(h, { label: "Description", field: "description", value: model.description, placeholder: "Optional note for readers of this view", invalid: fieldInvalid("description"), onInput: (text) => send.UpdatedDescription({ text }) }),
              h.div.class("grid gap-4 sm:grid-cols-2").children(
                NativeSelect(h, {
                  label: "Object type",
                  field: "objectType",
                  value: model.objectType,
                  invalid: fieldInvalid("objectType"),
                  options: h.props.types.map((entry) => ({ value: entry.name, label: entry.title })),
                  onChange: (objectType) => send.PickedObjectType({ objectType }),
                }),
                TextInput(h, { label: "Space", field: "space", value: model.space, placeholder: DEFAULT_SPACES.join(", "), invalid: fieldInvalid("space"), onInput: (text) => send.UpdatedSpace({ text }) }),
              ),
              h.div.class("flex flex-wrap gap-1.5").children(
                DEFAULT_SPACES.map((space) =>
                  Button(h, { onPress: send.UpdatedSpace({ text: space }), size: "xs", variant: model.space === space ? "primary" : "outline" }).key(space).children(space),
                ),
              ),
            ),
          ],
        }),
        Panel(h, {
          title: "Filter",
          action: [
            Button(h, { onPress: send.ClickedAddClause(), size: "xs", variant: "outline", disabled: fields.length === 0 || model.clauses.length >= LIMITS.clauses }).children(Icon(h, Plus, { class: "size-3" }), "Add condition"),
          ],
          children: [
            model.clauses.length === 0
              ? h.p.class("px-4 py-3 text-meta text-muted-foreground").children("No filter conditions. All records of this type are included.")
              : h.ul.class("divide-y divide-line").children(
                  model.clauses.map((clause, index) => {
                    const kind = fields.find(({ id }) => id === clause.property)?.kind ?? "text"
                    const allowedOps = opsFor(kind)
                    return h.li.key(`clause:${index}`).class("flex flex-wrap items-end gap-2 px-4 py-3").children(
                      h.div.class("min-w-36 flex-1").children(
                        NativeSelect(h, {
                          label: "Property",
                          hideLabel: true,
                          value: clause.property,
                          options: fields.map((field) => ({ value: field.id, label: field.label })),
                          onChange: (property) => send.PickedClauseProperty({ index, property }),
                        }),
                      ),
                      h.div.class("min-w-32").children(
                        NativeSelect(h, {
                          label: "Operator",
                          hideLabel: true,
                          value: clause.op,
                          options: allowedOps.map((op) => ({ value: op, label: OP_WORDS[op] })),
                          onChange: (value) => {
                            const decoded = Schema.decodeUnknownOption(ClauseOp)(value)
                            return send.PickedClauseOp({ index, op: decoded._tag === "Some" ? decoded.value : "eq" })
                          },
                        }),
                      ),
                      VALUELESS.has(clause.op)
                        ? null
                        : kind === "boolean"
                          ? h.div.class("min-w-28").children(
                              NativeSelect(h, {
                                label: "Value",
                                hideLabel: true,
                                value: clause.value === "false" ? "false" : "true",
                                options: [{ value: "true", label: "Yes" }, { value: "false", label: "No" }],
                                onChange: (value) => send.UpdatedClauseValue({ index, value }),
                              }),
                            )
                          : h.div.class("min-w-32 flex-1").children(
                              TextInput(h, {
                                label: "Value",
                                hideLabel: true,
                                value: clause.value,
                                placeholder: "Value",
                                onInput: (value) => send.UpdatedClauseValue({ index, value }),
                              }),
                            ),
                      Button(h, { onPress: send.ClickedRemoveClause({ index }), size: "sm", variant: "ghost" }).children(Icon(h, Trash2, { class: "size-3.5" })),
                    )
                  }),
                ),
          ],
        }),
        Panel(h, {
          title: "Sort and columns",
          action: [
            Button(h, { onPress: send.ClickedAddSort(), size: "xs", variant: "outline", disabled: fields.length === 0 || model.sort.length >= LIMITS.sortKeys }).children(Icon(h, Plus, { class: "size-3" }), "Add sort"),
          ],
          children: [
            h.div.class("flex flex-col gap-4 p-4").children(
              model.sort.length === 0
                ? h.p.class("text-meta text-muted-foreground").children("Default cell ordering.")
                : h.ul.class("flex flex-col gap-2").children(
                    model.sort.map((entry, index) =>
                      h.li.key(`sort:${index}`).class("flex items-center gap-2").children(
                        h.div.class("min-w-40 flex-1").children(
                          NativeSelect(h, {
                            label: "Sort field",
                            hideLabel: true,
                            value: entry.property,
                            options: fields.map((field) => ({ value: field.id, label: field.label })),
                            onChange: (property) => send.PickedSortProperty({ index, property }),
                          }),
                        ),
                        Button(h, { onPress: send.ToggledSortDirection({ index }), size: "sm", variant: "outline" }).children(
                          Icon(h, entry.direction === "asc" ? ArrowUp : ArrowDown, { class: "size-3.5" }),
                          entry.direction === "asc" ? "Ascending" : "Descending",
                        ),
                        Button(h, { onPress: send.ClickedRemoveSort({ index }), size: "sm", variant: "ghost" }).children(Icon(h, Trash2, { class: "size-3.5" })),
                      ),
                    ),
                  ),
              fields.length === 0
                ? null
                : h.div.class("flex flex-col gap-2 border-t border-line pt-3").children(
                    h.p.class("text-meta text-muted-foreground").children("Visible columns (leave unchecked to use the default columns)"),
                    h.div.class("flex flex-wrap gap-3").children(
                      fields.map((field) =>
                        h.div.key(field.id).children(
                          CheckToggle(h, {
                            label: field.label,
                            checked: model.columns.includes(field.id),
                            onToggle: () => send.ToggledColumn({ id: field.id }),
                          }),
                        ),
                      ),
                    ),
                  ),
            ),
          ],
        }),
        h.div.class("flex flex-wrap items-center gap-2").children(
          Button(h, { onPress: send.ClickedSave(), variant: "primary", size: "md", busy: model.saving, disabled: model.title.trim() === "" || model.objectType === "" }).children(
            model.saving ? "Checking and saving…" : h.props.stored === null ? "Create view" : "Save changes",
          ),
          LinkButton(h, { href: h.props.stored === null ? AppRoute.Views.href() : AppRoute.View.href({ params: { id: h.props.stored.id } }), variant: "ghost", size: "md" }).children("Cancel"),
        ),
      ),
      h.div.class("flex flex-col gap-4").children(
        Panel(h, {
          title: "Preview",
          icon: Rows3,
          action: [
            AsyncResult.isSuccess(h.queries.preview) && h.queries.preview.value.total !== undefined && h.queries.preview.value.total !== null
              ? Badge(h).children(`${h.queries.preview.value.total.approximate ? "At least " : ""}${h.queries.preview.value.total.count} matching`)
              : null,
          ],
          children: [
            model.objectType === ""
              ? EmptyState(h, { icon: Rows3, title: "Pick an object type", description: "Choose an object type to preview matching records." })
              : ReadView(h, h.queries.preview, {
                  label: "Previewing records",
                  onRetry: send.ClickedReload(),
                  describe: cellErrorWords,
                  skeleton: "table",
                  success: (page) =>
                    page.records.length === 0
                      ? [EmptyState(h, { icon: Rows3, title: "No matching records", description: "Adjust the filter or add records to this object type." })]
                      : [
                          h.div.class("overflow-x-auto").children(
                            h.table.class("w-full border-collapse text-body").children(
                              h.thead.class("border-b border-line text-start text-meta text-muted-foreground").children(
                                h.tr.children(
                                  h.th.class("px-3 py-2 text-start font-normal").children("Record"),
                                  ...shownColumns.map((column) => h.th.key(column.id).class("px-3 py-2 text-start font-normal").children(column.label)),
                                ),
                              ),
                              h.tbody.class("divide-y divide-line").children(
                                page.records.map((record) =>
                                  h.tr.key(record.id).class("hover:bg-well-hover").children(
                                    h.td.class("px-3 py-2 font-mono text-meta text-foreground").children(record.id),
                                    ...shownColumns.map((column) =>
                                      h.td.key(column.id).class("px-3 py-2 text-body text-muted-foreground").children(record.withheld === true ? "Withheld" : cellText(record.values?.[column.id])),
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ],
                }),
          ],
        }),
      ),
    )
  },
})

const ViewEditorScreenMessage = UiSchema.TaggedEnum({
  RequestedReloadEditor: {},
  ReadStoredView: {},
  ClickedRetry: {},
})

export const ViewEditorPageNoDeps = Html.component({
  name: "ViewEditorPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.NullOr(Schema.String) }),
  model: Schema.Struct({ reloads: Schema.Number, awaiting: Schema.Boolean }),
  message: ViewEditorScreenMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    stored: {
      query: GetView,
      args: ({ props }) => (props.scope === null || props.id === null ? undefined : { scope: props.scope, id: props.id }),
      onChange: (result) => (AsyncResult.isSuccess(result) && !result.waiting ? ViewEditorScreenMessage.ReadStoredView() : undefined),
    },
  },
}).make({
  init: () => ({ reloads: 0, awaiting: false }),
  update: ($, message) =>
    ViewEditorScreenMessage.match(message, {
      RequestedReloadEditor: () => $.evolve({ awaiting: true }).run(RefreshDefinitions.make()),
      ReadStoredView: () => ($.model.awaiting ? $.evolve({ awaiting: false, reloads: (reloads) => reloads + 1 }) : $.model),
      ClickedRetry: () => $.run(RetryWorkspace.make()).run(RefreshDefinitions.make()),
    }),
  head: ($) => [Head.title($.props.id === null ? "New view" : AsyncResult.isSuccess($.queries.stored) && $.queries.stored.value !== null ? viewTitle($.queries.stored.value.view) : "View")],
  view: (h, model) => {
    const { scope, id } = h.props
    const stored = h.queries.stored
    const title = id === null ? "New view" : AsyncResult.isSuccess(stored) && stored.value !== null ? viewTitle(stored.value.view) : "View"
    return h.section.attr("data-view-edit", id ?? "new").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        h.h1.class("text-title tracking-[-0.02em]").children(title),
        id === null ? null : h.span.class("ms-auto").children(LinkButton(h, { href: AppRoute.View.href({ params: { id } }), size: "sm" }).children(Icon(h, Eye), "Open")),
      ),
      scope === null
        ? h.p.attr("role", "status").class("text-muted-foreground").children("This workspace has no data cell yet.")
        : ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
            label: "Reading the model",
            onRetry: ViewEditorScreenMessage.ClickedRetry(),
            describe: cellErrorWords,
            skeleton: "cards",
            success: (loaded) => {
              const types = catalogOfModel(loaded)
                .concepts.filter(({ definition }) => definition === "object type")
                .map((concept) => ({
                  name: concept.name,
                  title: concept.title,
                  fields: fieldsOf(concept).map((field) => ({ id: field.id, label: field.label ?? field.id.replaceAll("_", " "), kind: field.scalar.kind })),
                }))
              if (types.length === 0) {
                return [h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: Bookmark, title: "No object types installed", description: "Install an object type before creating saved views." }))]
              }
              return id === null
                ? [ViewEditorFormNoDeps(h, { key: `new:${model.reloads}`, props: { scope, stored: null, types }, onEmit: { RequestedReload: () => ViewEditorScreenMessage.RequestedReloadEditor() } })]
                : [
                    ReadView(h, stored, {
                      label: "Reading the view",
                      onRetry: ViewEditorScreenMessage.ClickedRetry(),
                      describe: cellErrorWords,
                      skeleton: "cards",
                      success: (found) =>
                        found === null
                          ? [h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: Bookmark, title: `No view ${id} is saved.` }))]
                          : [ViewEditorFormNoDeps(h, { key: `${found.id}:${model.reloads}`, props: { scope, stored: found, types }, onEmit: { RequestedReload: () => ViewEditorScreenMessage.RequestedReloadEditor() } })],
                    }),
                  ]
            },
          }),
    )
  },
})

export const ViewEditorPage = ViewEditorPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetView.layer, GetRecordsPreview.layer, RetryWorkspace.layer, RefreshDefinitions.layer, SaveViewCommand.layer]),
)
