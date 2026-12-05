import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowRight, GitBranch } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import type { Workspace } from "#domain/Workspace"
import { columnsOf, countsOf, declaredStates, stateWords, type Facets, type LifecycleShape } from "#domain/Lifecycle"
import { GetStateCounts, RetryStateCounts } from "#queries/Lifecycle"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, Icon, Panel, ReadView } from "#ui"
import { catalogOf, type Concept } from "../../../lib/catalog.ts"

export const LifecycleMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

const conceptOf = (workspace: AsyncResult.AsyncResult<Workspace, unknown>, objectType: string): Concept | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? catalogOf(workspace.value.artifacts).byName.get(objectType) : undefined

const StateCard = <M>(h: Html.H<M>, options: { readonly state: string; readonly label: string; readonly count: string | undefined; readonly start: boolean; readonly ending: boolean }) =>
  h.li
    .key(options.state)
    .attr("data-state", options.state)
    .class(
      "flex min-w-36 flex-col gap-1 rounded-(--radius-row) border bg-card px-3 py-2 shadow-(--panel-shadow)",
      options.ending ? "border-(--tint-outcome)/50" : options.start ? "border-(--tint-start)/50" : "border-(--panel-border)",
    )
    .children(
      h.span.class("flex items-center gap-1.5 text-body text-foreground").children(
        h.span.attr("aria-hidden", "true").class("size-2 shrink-0 rounded-full", options.ending ? "bg-(--tint-outcome)" : options.start ? "bg-(--tint-start)" : "bg-(--tint-state)"),
        options.label,
      ),
      h.span.class("flex flex-wrap items-baseline gap-2").children(
        h.span.attr("data-count", options.count ?? "").class("text-heading tabular-nums").children(options.count ?? "–"),
        options.start ? h.span.class("text-meta text-muted-foreground").children("start") : null,
        options.ending ? h.span.class("text-meta text-muted-foreground").children("ending") : null,
      ),
    )

const Chart = <M>(h: Html.H<M>, concept: Concept, lifecycle: LifecycleShape, facets: Facets | undefined) => {
  const field = concept.fields.find((candidate) => candidate.id === lifecycle.property)
  const label = (state: string) => field?.valueLabels?.get(state) ?? stateWords(state)
  const counts = facets === undefined ? undefined : countsOf(facets, lifecycle.property)
  const prefix = facets?.lowerBound === true ? "≥ " : ""
  const countFor = (state: string) => (counts === undefined ? undefined : `${prefix}${(counts.get(state) ?? 0).toLocaleString("en-US")}`)
  const states = [...new Set([...declaredStates(lifecycle), ...(counts === undefined ? [] : [...counts.keys()])])]
  const columns = columnsOf(lifecycle, states)
  const terminal = new Set(lifecycle.terminal ?? [])
  const initial = new Set(lifecycle.initial)
  const transitions = lifecycle.transitions ?? []
  return h.div.class("flex flex-col gap-4 p-4").children(
    h.ol.attr("aria-label", "States").class("flex flex-wrap items-start gap-2").children(
      columns.map((column, index) =>
        h.li.key(String(index)).class("flex items-center gap-2").children(
          index === 0 ? null : Icon(h, ArrowRight, { class: "size-4 shrink-0 text-subtle-foreground rtl:rotate-180" }),
          h.ol.class("flex flex-col gap-2").children(column.map((state) => StateCard(h, { state, label: label(state), count: countFor(state), start: initial.has(state), ending: terminal.has(state) }))),
        ),
      ),
    ),
    transitions.length === 0
      ? null
      : h.ul.attr("aria-label", "Steps").class("flex flex-col gap-1 text-meta text-muted-foreground").children(
          transitions.map((transition) =>
            h.li.key(transition.id).attr("data-transition", transition.id).children(`${stateWords(transition.id)}: ${transition.from.map(label).join(", ")} → ${label(transition.to)}`),
          ),
        ),
  )
}

export const LifecycleChartNoDeps = Html.component({
  name: "LifecycleChart",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String, index: Schema.Number }),
  model: Schema.Struct({}),
  message: LifecycleMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    counts: {
      query: GetStateCounts,
      args: ({ props, queries }) => {
        const lifecycle = conceptOf(queries.workspace, props.objectType)?.lifecycles[props.index]
        return lifecycle === undefined ? undefined : { scope: props.scope, objectType: props.objectType, property: lifecycle.property }
      },
    },
  },
}).make({
  init: () => ({}),
  update: ($, message) => LifecycleMessage.match(message, { ClickedRetry: () => $.run(RetryStateCounts.make()) }),
  view: (h) => {
    const concept = conceptOf(h.queries.workspace, h.props.objectType)
    const lifecycle = concept?.lifecycles[h.props.index]
    if (concept === undefined || lifecycle === undefined) return h.div.class("hidden")
    const field = concept.fields.find((candidate) => candidate.id === lifecycle.property)
    const counts = h.queries.counts
    return h.div.attr("data-lifecycle", `${h.props.objectType}.${lifecycle.property}`).children(
      Panel(h, {
        title: `Lifecycle · ${field?.label ?? stateWords(lifecycle.property)}`,
        icon: GitBranch,
        action: AsyncResult.isSuccess(counts) && counts.value.lowerBound ? [Badge(h).children("Counts are lower bounds")] : [],
        children: [
          AsyncResult.isFailure(counts)
            ? h.div.class("flex flex-col gap-2").children(
                Chart(h, concept, lifecycle, undefined),
                ReadView(h, counts, { label: "Reading state counts", onRetry: LifecycleMessage.ClickedRetry(), describe: cellErrorWords, success: () => [] }),
              )
            : Chart(h, concept, lifecycle, AsyncResult.isSuccess(counts) ? counts.value : undefined),
        ],
      }),
    )
  },
})

const LifecycleChart = LifecycleChartNoDeps.pipe(Component.provide([GetStateCounts.layer, RetryStateCounts.layer]))

export const LifecycleViewNoDeps = Html.component({
  name: "LifecycleView",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String }),
  model: Schema.Struct({}),
  message: LifecycleMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
  },
}).make({
  init: () => ({}),
  update: ($, message) => LifecycleMessage.match(message, { ClickedRetry: () => $.run(RetryWorkspace.make()) }),
  view: (h) => {
    const lifecycles = conceptOf(h.queries.workspace, h.props.objectType)?.lifecycles ?? []
    return h.div.class("flex flex-col gap-4").children(
      lifecycles.map((lifecycle, index) => LifecycleChart(h, { key: lifecycle.property, props: { scope: h.props.scope, objectType: h.props.objectType, index } })),
    )
  },
})

export const LifecycleView = LifecycleViewNoDeps.pipe(Component.provide([GetWorkspace.layer, RetryWorkspace.layer]))
