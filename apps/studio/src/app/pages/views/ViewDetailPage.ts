import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowLeft, Bookmark, Pencil, Rows3 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { catalogOfModel } from "#domain/Model"
import { Clause as RecordsClause, type Predicate as RecordsPredicate } from "#domain/Records"
import { clauseWords, sortKeys, sortWords, viewTitle, type SavedView } from "#domain/SavedView"
import { GetRecordedDefinitions } from "#queries/Model"
import { DefinitionsTag, RefreshDefinitions } from "#queries/Definitions"
import { GetView } from "#queries/Views"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, EmptyState, Icon, LinkButton, PageHeader, ReadView } from "#ui"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { RecordsGrid, type GridQuery } from "../../features/records/RecordsGrid.ts"
import { AppRoute } from "../../routes.ts"

export const ViewDetailMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

const toRecordsPredicate = (filter: SavedView["filter"]): RecordsPredicate | null => {
  if (filter === undefined || filter.all.length === 0) return null
  const clauses = filter.all.flatMap((clause) => {
    const decoded = Schema.decodeUnknownOption(RecordsClause)(clause)
    return decoded._tag === "Some" ? [decoded.value] : []
  })
  return clauses.length === 0 ? null : { all: clauses }
}

const initialOf = (view: SavedView): GridQuery => ({
  filter: toRecordsPredicate(view.filter),
  sort: sortKeys(view.sort),
  columns: view.columns ?? [],
})

export const ViewDetailPageNoDeps = Html.component({
  name: "ViewDetailPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.String }),
  model: Schema.Struct({}),
  message: ViewDetailMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    stored: {
      query: GetView,
      args: ({ props }) => (props.scope === null ? undefined : { scope: props.scope, id: props.id }),
    },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    ViewDetailMessage.match(message, {
      ClickedRetry: () => $.run(RetryWorkspace.make()).run(RefreshDefinitions.make()),
    }),
  head: ($) => [Head.title(AsyncResult.isSuccess($.queries.stored) && $.queries.stored.value !== null ? viewTitle($.queries.stored.value.view) : "View")],
  view: (h) => {
    const { scope, id } = h.props
    const stored = h.queries.stored
    const found = AsyncResult.isSuccess(stored) ? stored.value : null
    const loaded = modelOf(h.queries.workspace, h.queries.recorded)
    const catalog = AsyncResult.isSuccess(loaded) ? catalogOfModel(loaded.value) : undefined
    const concept = found === null ? undefined : catalog?.byName.get(found.view.objectType)
    const fieldLabel = (property: string): string => concept?.fields.find((field) => field.id === property)?.label ?? property.replaceAll("_", " ")
    return h.section.attr("data-view-detail", id).class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        LinkButton(h, { href: AppRoute.Views.href(), variant: "ghost", size: "sm" }).children(Icon(h, ArrowLeft), "Views"),
        found === null
          ? null
          : h.div.class("ms-auto flex flex-wrap items-center gap-2").children(
              LinkButton(h, { href: AppRoute.Records.href({ params: { type: found.view.objectType } }), variant: "outline", size: "sm" }).children(Icon(h, Rows3), concept?.title ?? found.view.objectType),
              LinkButton(h, { href: AppRoute.ViewEdit.href({ params: { id } }), variant: "primary", size: "sm" }).children(Icon(h, Pencil), "Edit"),
            ),
      ),
      scope === null
        ? h.p.attr("role", "status").class("text-muted-foreground").children("This workspace has no data cell yet.")
        : ReadView(h, stored, {
            label: "Reading the saved view",
            onRetry: ViewDetailMessage.ClickedRetry(),
            describe: cellErrorWords,
            skeleton: "cards",
            class: "flex flex-col gap-6",
            success: (entry) => {
              if (entry === null) {
                return [
                  h.div.class("rounded-(--radius-well) border border-line bg-card").children(
                    EmptyState(h, {
                      icon: Bookmark,
                      title: `No view ${id} is saved.`,
                      description: "It may have been deleted or belong to another workspace.",
                      action: [LinkButton(h, { href: AppRoute.Views.href(), size: "sm" }).children("Back to Views")],
                    }),
                  ),
                ]
              }
              const view = entry.view
              const clauses = view.filter?.all ?? []
              const sortSummary = sortWords(view.sort, fieldLabel)
              return [
                PageHeader(h, {
                  title: viewTitle(view),
                  ...(view.description === undefined ? {} : { description: view.description }),
                  meta: [
                    Badge(h).children(concept?.title ?? view.objectType),
                    view.space === undefined ? null : Badge(h, "info").children(view.space),
                    Badge(h).children(`v${entry.version}`),
                  ],
                }),
                clauses.length === 0 && sortSummary === ""
                  ? null
                  : h.div.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
                      ...clauses.map((clause, index) => Badge(h).key(`clause:${index}`).children(clauseWords(clause, fieldLabel))),
                      sortSummary === "" ? null : Badge(h, "neutral").children(`Sorted by ${sortSummary}`),
                    ),
                RecordsGrid(h, {
                  key: `${entry.id}:v${entry.version}`,
                  props: { scope, objectType: view.objectType, initial: initialOf(view) },
                }),
              ]
            },
          }),
    )
  },
})

export const ViewDetailPage = ViewDetailPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetView.layer, RetryWorkspace.layer, RefreshDefinitions.layer]),
)

export { DefinitionsTag }
