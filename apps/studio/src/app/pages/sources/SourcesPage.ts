import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Database, Map as MapIcon, Plus, Search } from "lucide"

import { ModelGraph } from "../../features/graph/ModelGraph.ts"
import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { RECORDED_HINT, catalogOfModel, type Model } from "#domain/Model"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, EmptyState, Icon, LinkButton, PageHeader, Panel, ReadView } from "#ui"
import type { Concept } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { SourceConnections } from "../../features/connections/SourceConnections.ts"
import { Systems, TypesTable } from "../../features/model/TypeViews.ts"
import { AppRoute } from "../../routes.ts"

export const SourcesMessage = UiSchema.TaggedEnum({
  UpdatedSearch: { text: Schema.String },
  ClickedRetryWorkspace: {},
})

const GROUPS: readonly { readonly label: string; readonly has: (concept: Concept) => boolean }[] = [
  { label: "Object types the systems feed", has: (concept) => concept.definition === "object type" && concept.kind === "concept" },
  { label: "Other object types", has: (concept) => concept.definition === "object type" && concept.kind !== "concept" },
  { label: "Shared interfaces", has: (concept) => concept.definition === "interface" },
]

export const matchesSearch = (concept: Concept, search: string): boolean =>
  `${concept.title} ${concept.summary ?? ""} ${concept.name}`.toLowerCase().includes(search.trim().toLowerCase())

const TheModel = <M>(h: Html.H<M>, model: Model, search: string, onSearch: (text: string) => M) => {
  const concepts = catalogOfModel(model).concepts
  const query = search.trim()
  return h.section.attr("aria-labelledby", "the-model").class("flex flex-col gap-4").children(
    h.div.class("flex flex-wrap items-center gap-3").children(
      h.h2.attr("id", "the-model").class("text-heading").children("The model"),
      h.a.attr("href", AppRoute.SemanticMap.href()).class("inline-flex items-center gap-1 text-meta text-muted-foreground underline-offset-4 hover:text-foreground hover:underline").children(Icon(h, MapIcon, { class: "size-3.5" }), "See it as a map"),
      h.label.class("relative ms-auto block w-full max-w-64").children(
        h.span.class("sr-only").children("Find an object type"),
        Icon(h, Search, { class: "pointer-events-none absolute start-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" }),
        h.input
          .attr("type", "search")
          .attr("placeholder", "Find an object type")
          .class("h-8 w-full rounded-(--radius-search) border border-input bg-background ps-8 pe-3 text-body outline-none placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]")
          .value(search)
          .on("input", ({ value }) => onSearch(value)),
      ),
    ),
    concepts.length === 0
      ? h.div.class("rounded-(--radius-well) border border-line").children(
          EmptyState(h, {
            icon: Database,
            title: "No types installed yet",
            description: "Connect a system or upload a CSV to define your first object type.",
            action: [LinkButton(h, { href: AppRoute.Connections.href(), size: "sm" }).children(Icon(h, Plus, { class: "size-3.5" }), "Connect a source")],
          }),
        )
      : null,
    GROUPS.filter(({ has }) => query !== "" || concepts.some(has)).map(({ label, has }) => {
      const shown = concepts.filter((concept) => has(concept) && matchesSearch(concept, query))
      return h.div.key(label).attr("data-group", label).class("flex flex-col gap-2").children(
        shown.length > 0
          ? Panel(h, { title: label, icon: Database, iconTone: "blue", action: [Badge(h, "info").children(String(shown.length))], children: [TypesTable(h, label, shown)] })
          : h.div.class("rounded-2xl border border-line bg-card").children(EmptyState(h, { icon: Search, title: `Nothing here matches “${query}”.` })),
      )
    }),
  )
}

export const SourcesPageNoDeps = Html.component({
  name: "SourcesPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), view: Schema.optionalKey(Schema.Literals(["objects", "graph"])) }),
  model: Schema.Struct({ search: Schema.String }),
  message: SourcesMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
  },
}).make({
  init: () => ({ search: "" }),
  update: ($, message) =>
    SourcesMessage.match(message, {
      UpdatedSearch: ({ text }) => $.evolve({ search: text }),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
    }),
  head: ({ props }) => [Head.title(props.view === "graph" ? "Model graph" : props.view === "objects" ? "Records" : "Sources")],
  view: (h, state) => {
    const model = modelOf(h.queries.workspace, h.queries.recorded)
    return h.section.attr("data-page", "sources").class("flex flex-col gap-8").children(
      ReadView(h, model, {
        label: "Reading sources and types",
        onRetry: SourcesMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "table",
        class: "flex flex-col gap-8",
        success: (loaded: Model) => {
          const catalog = catalogOfModel(loaded)
          const meta = loaded._tag === "Recorded" ? [Badge(h, "info").attr("title", RECORDED_HINT).children("Recorded")] : []
          if (h.props.view === "graph") return [
            PageHeader(h, { title: "Model graph", meta }),
            ModelGraph(h, { catalog }),
          ]
          if (h.props.view === "objects") {
            const concepts = catalog.concepts.filter((concept) => concept.definition === "object type")
            return [
              PageHeader(h, { title: "Records", meta }),
              concepts.length === 0
                ? EmptyState(h, { icon: Database, title: "No object types installed" })
                : Panel(h, {
                    title: "Object types",
                    icon: Database,
                    iconTone: "blue",
                    children: [
                      h.ul.class("divide-y divide-line").children(
                        concepts.map((concept) =>
                          h.li.key(concept.name).children(
                            h.a
                              .attr("href", AppRoute.Records.href({ params: { type: concept.name } }))
                              .attr("lang", concept.titleLang)
                              .class("block rounded-md px-3 py-3 text-body hover:bg-well focus-visible:outline-2 focus-visible:outline-ring")
                              .children(concept.title),
                          ),
                        ),
                      ),
                    ],
                  }),
            ]
          }
          return [
            PageHeader(h, {
              title: "Sources",
              description: "The systems that feed this workspace, and the one model every system's records are mapped into.",
              meta: [
                ...meta,
                LinkButton(h, { href: AppRoute.Connections.href(), variant: "primary", size: "sm" }).children(Icon(h, Plus, { class: "size-3.5" }), "Connect a source"),
              ],
            }),
            Systems(h, catalog),
            loaded._tag === "Live" ? SourceConnections(h, { props: { scope: loaded.scope } }) : null,
            TheModel(h, loaded, state.search, (text) => SourcesMessage.UpdatedSearch({ text })),
          ]
        },
      }),
    )
  },
})

export const SourcesPage = SourcesPageNoDeps.pipe(Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, RetryWorkspace.layer]))
