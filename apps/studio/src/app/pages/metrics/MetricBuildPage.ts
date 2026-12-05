import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { ChartLine } from "lucide"

import { Scope, scopeKey } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { AdmitDefinition, GetDefinition, ListDefinitions } from "#queries/Definitions"
import { GetQuestionCatalog, GetRecommendations, RefreshAnswers } from "#queries/Questions"
import { EmptyState, PageHeader, ReadView } from "#ui"
import { QuestionTree, RemoveQuestion, RestoreQuestion, SaveQuestion } from "../../features/questions/QuestionTree.ts"
import { QuestionLayers } from "../../features/questions/Layers.ts"

export const MetricBuildMessage = UiSchema.TaggedEnum({ ClickedRetry: {} })

export const MetricBuildPageNoDeps = Html.component({
  name: "MetricBuildPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({}),
  message: MetricBuildMessage,
  queries: {
    catalog: { query: GetQuestionCatalog, args: ({ props }) => props.scope },
    tree: { query: GetRecommendations, args: ({ props }) => props.scope },
  },
}).make({
  init: () => ({}),
  update: ($, message) => MetricBuildMessage.match(message, { ClickedRetry: () => $.run(RefreshAnswers.make()) }),
  head: () => [Head.title("Explore a metric, step by step")],
  view: (h) =>
    h.section.class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      PageHeader(h, {
        title: "Explore a metric, step by step",
        description: "Choose left to right: what to measure, how to group it, which records count and over which dates. The server recommends a pick in each column from what the cell declares, checks every change and says the question back in plain words.",
      }),
      ReadView(h, h.queries.catalog, {
        label: "Reading the catalogue",
        onRetry: MetricBuildMessage.ClickedRetry(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (catalog) => [
          ReadView(h, h.queries.tree, {
            label: "Reading the question tree",
            onRetry: MetricBuildMessage.ClickedRetry(),
            describe: cellErrorWords,
            skeleton: "cards",
            success: (tree) => [
              tree.measures.length === 0
                ? h.div.class("rounded-(--radius-well) border border-line bg-card").children(EmptyState(h, { icon: ChartLine, title: "Nothing to measure yet", description: "This world declares no measures." }))
                : QuestionTree(h, { key: h.props.scope === null ? "none" : scopeKey(h.props.scope), props: { scope: h.props.scope, tree, catalog } }),
            ],
          }),
        ],
      }),
    ),
})

export const MetricBuildPage = MetricBuildPageNoDeps.pipe(
  Component.provide([...QuestionLayers, GetRecommendations.layer, AdmitDefinition.layer, ListDefinitions.layer, GetDefinition.layer, SaveQuestion.layer, RemoveQuestion.layer, RestoreQuestion.layer]),
)
