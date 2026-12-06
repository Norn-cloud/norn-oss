import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { Scope, scopeKey } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { GetQuestionCatalog, RefreshAnswers } from "#queries/Questions"
import { PageHeader, ReadView } from "#ui"
import { QuestionLayers } from "../../../features/questions/Layers.ts"
import { QuestionBuilder } from "../../../features/questions/QuestionBuilder.ts"

export const MetricNewMessage = UiSchema.TaggedEnum({ ClickedRetryCatalog: {} })

export const MetricNewPageNoDeps = Html.component({
  name: "MetricNewPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({}),
  message: MetricNewMessage,
  queries: { catalog: { query: GetQuestionCatalog, args: ({ props }) => props.scope } },
}).make({
  init: () => ({}),
  update: ($, message) => MetricNewMessage.match(message, { ClickedRetryCatalog: () => $.run(RefreshAnswers.make()) }),
  head: () => [Head.title("Explore a metric")],
  view: (h) =>
    h.section.class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      PageHeader(h, { title: "Explore a metric", description: "Pick what to measure, how to group it, which records count and over which dates, then Run. The server checks the question before it answers." }),
      ReadView(h, h.queries.catalog, {
        label: "Reading metric catalogue",
        onRetry: MetricNewMessage.ClickedRetryCatalog(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (catalog) => [
          QuestionBuilder(h, {
            key: h.props.scope === null ? "none" : scopeKey(h.props.scope),
            props: { scope: h.props.scope, catalog, initial: null, unsupported: null, usable: false },
            onEmit: { Used: () => undefined },
          }),
        ],
      }),
    ),
})

export const MetricNewPage = MetricNewPageNoDeps.pipe(Component.provide(QuestionLayers))
