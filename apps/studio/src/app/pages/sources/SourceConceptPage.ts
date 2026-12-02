import { LifecycleView } from "../../features/lifecycle/LifecycleView.ts"
import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Database, Rows3, Shapes } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { markingsOf } from "#domain/Markings"
import { RECORDED_HINT, catalogOfModel, type Model } from "#domain/Model"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, EmptyState, Icon, LinkButton, Panel, ReadView } from "#ui"
import { conceptTitle, type Catalog, type Concept } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { FactsTable, LinksList, SourceMatrix, TypeRules, conceptHref, recordsHref } from "../../features/model/TypeViews.ts"
import { RecordsGrid } from "../../features/records/RecordsGrid.ts"
import { AppRoute } from "../../routes.ts"

export const SourceConceptMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
})

const Definition = <M>(h: Html.H<M>, catalog: Catalog, concept: Concept, model: Model) => {
  const recorded = model._tag === "Recorded"
  const systems = [...new Set(concept.feeds.map(({ system }) => system))]
  return h.article.class("flex flex-col gap-6").children(
    h.header.class("flex flex-col gap-2").children(
      h.div.class("flex flex-wrap items-center gap-3").children(
        h.h1.attr("lang", concept.titleLang).class("min-w-0 flex-1 text-title tracking-[-0.02em]").children(concept.title),
        concept.definition === "object type" ? LinkButton(h, { href: recordsHref(concept.name), size: "sm" }).children(Icon(h, Rows3, { class: "size-3.5" }), "Open records") : null,
      ),
      h.div.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
        Badge(h, "info").children(concept.definition === "interface" ? "Shared interface" : systems.length > 0 ? `Fed by ${systems.join(", ")}` : "No connected system feeds it"),
        recorded ? Badge(h).attr("title", RECORDED_HINT).children("Recorded") : null,
        h.span.class("font-mono").children(concept.name),
      ),
      concept.summary === undefined ? null : h.p.attr("lang", concept.summaryLang).class("max-w-2xl text-body text-muted-foreground").children(concept.summary),
      concept.parents.length === 0
        ? null
        : h.p.class("text-body").children(
            "A kind of ",
            concept.parents.map((parent, index) =>
              h.span.key(parent).children(index > 0 ? ", " : "", catalog.byName.has(parent) ? h.a.attr("href", conceptHref(parent)).class("underline-offset-4 hover:underline").children(conceptTitle(parent)) : conceptTitle(parent)),
            ),
          ),
    ),
    Panel(h, { title: "Facts recorded", icon: Shapes, children: [FactsTable(h, concept, markingsOf(model.artifacts))] }),
    concept.relationships.length === 0 ? null : Panel(h, { title: "Links", icon: Shapes, children: [LinksList(h, catalog, concept)] }),
    TypeRules(h, concept),
    Panel(h, {
      title: "Where its records come from",
      icon: Database,
      children: [concept.feeds.length > 0 ? SourceMatrix(h, concept) : h.p.class("px-4 py-3 text-body text-muted-foreground").children("No connected system maps records into it directly.")],
    }),
  )
}

export const SourceConceptPageNoDeps = Html.component({
  name: "SourceConceptPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), concept: Schema.String }),
  model: Schema.Struct({}),
  message: SourceConceptMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
  },
}).make({
  init: () => ({}),
  update: ($, message) => SourceConceptMessage.match(message, { ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()) }),
  head: ($) => {
    const model = modelOf($.queries.workspace, $.queries.recorded)
    const concept = AsyncResult.isSuccess(model) ? catalogOfModel(model.value).byName.get($.props.concept) : undefined
    return [Head.title(concept?.title ?? conceptTitle($.props.concept))]
  },
  view: (h) =>
    h.section.attr("data-page", "source-concept").class("flex flex-col gap-6").children(
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading type definition",
        onRetry: SourceConceptMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "lines",
        class: "flex flex-col gap-8",
        success: (loaded: Model) => {
          const catalog = catalogOfModel(loaded)
          const concept = catalog.byName.get(h.props.concept)
          if (concept === undefined) {
            return [
              EmptyState(h, {
                icon: Shapes,
                title: "Type not found",
                description: `No object type named ${h.props.concept} is installed.`,
                action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children("See all sources and types")],
              }),
            ]
          }
          return [
            Definition(h, catalog, concept, loaded),
            loaded._tag === "Live" && concept.lifecycles.length > 0 ? LifecycleView(h, { props: { scope: loaded.scope, objectType: concept.name } }) : null,
            concept.definition === "object type"
              ? RecordsGrid(h, { key: `${concept.name}:${loaded._tag === "Live" ? `${loaded.scope.orgId}:${loaded.scope.environmentId}` : "recorded"}`, props: { scope: h.props.scope, objectType: concept.name, initial: null } })
              : null,
          ]
        },
      }),
    ),
})

export const SourceConceptPage = SourceConceptPageNoDeps.pipe(Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, RetryWorkspace.layer]))
