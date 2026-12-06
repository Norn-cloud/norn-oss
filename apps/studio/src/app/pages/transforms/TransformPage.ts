import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Blend, GitBranch, ListTree, Rows3 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import type { Model } from "#domain/Model"
import { columnTitle, describeStep, exactValue, grainsOf, nodeDeclaration, nodeDefinition, scaleOf, transformsOf, type TransformPlan } from "#domain/Transforms"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetTransformLineage, GetTransformPlan, GetTransformRows, RetryTransform } from "#queries/Transforms"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, Button, DataTable, EmptyState, LinkButton, Panel, ReadView, StatusChip, Tabs } from "#ui"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { ColumnList, PlanGraph, RowsGrid } from "../../features/transforms/TransformParts.ts"
import { AppRoute } from "../../routes.ts"

export const TransformTab = Schema.Literals(["rows", "lineage", "plan"])
export type TransformTab = typeof TransformTab.Type

export const Lens = Schema.Literals(["operator", "volume"])

export const TransformMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
  ClickedRetryRead: {},
  SelectedTab: { tab: Schema.String },
  ClickedTrace: { rowId: Schema.String },
  ClickedNext: { after: Schema.String },
  ClickedPrevious: {},
  PickedNode: { node: Schema.String },
  PickedLens: { lens: Lens },
})

const TransformRoute = AppRoute.cases.Transform

const liveScope = (workspace: AsyncResult.AsyncResult<{ readonly _tag: "Live"; readonly scope: Scope } | { readonly _tag: "Recorded" }, unknown>): Scope | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value.scope : undefined

const isTab = Schema.is(TransformTab)

const PlanTab = <M>(h: Html.H<M>, options: { readonly model: Model; readonly id: string; readonly plan: TransformPlan; readonly picked: string | null; readonly lens: "operator" | "volume"; readonly volumes: Readonly<Record<string, number>> | undefined; readonly messages: { readonly pick: (node: string) => M; readonly lens: (lens: "operator" | "volume") => M } }) => {
  const { plan, volumes } = options
  const selected = options.picked ?? plan.output
  const focus = plan.nodes.find((node) => node.id === selected)
  const declared = nodeDeclaration(options.model.artifacts, options.id, selected)
  const definition = nodeDefinition(options.model.artifacts, options.id, selected)
  const inputs = new Map(plan.inputs.map(({ alias, objectType }) => [alias, objectType]))
  return h.div.class("flex flex-col gap-4").children(
    Panel(h, {
      title: "Definition graph",
      icon: GitBranch,
      action: [
        h.div.attr("role", "radiogroup").attr("aria-label", "Shade nodes by").class("inline-flex rounded-full bg-(--well) p-0.5 text-meta ring-1 ring-line ring-inset").children(
          (["operator", "volume"] as const).map((option) =>
            h.button
              .key(option)
              .attr("type", "button")
              .attr("role", "radio")
              .attr("aria-checked", options.lens === option ? "true" : "false")
              .attr("title", option === "volume" && volumes === undefined ? "This cell does not report node volumes" : "")
              .attr("disabled", option === "volume" && volumes === undefined ? "" : undefined)
              .class("rounded-full px-2.5 py-0.5 text-muted-foreground capitalize outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50 aria-checked:bg-card aria-checked:text-foreground max-sm:min-h-[44px]")
              .on("click", options.messages.lens(option))
              .children(option),
          ),
        ),
      ],
      children: [
        PlanGraph(h, { plan, selected, volumes: options.lens === "volume" ? volumes : undefined, onPick: options.messages.pick }),
        h.p.class("border-t border-(--well-border) px-3.5 py-2 text-meta text-muted-foreground").children(plan.inputs.map(({ alias, objectType }) => `${alias}: ${objectType}`).join(" · ")),
      ],
    }),
    h.div.class("grid gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,24rem)]").children(
      Panel(h, {
        title: "Nodes",
        icon: ListTree,
        children: [
          DataTable<M, TransformPlan["nodes"][number]>(h, {
            label: "Plan nodes",
            rows: plan.nodes,
            rowKey: (node) => node.id,
            onRow: (node) => options.messages.pick(node.id),
            columns: [
              { id: "node", header: "Node", cell: (node) => h.span.class("inline-flex items-center gap-2").children(h.span.class(node.id === selected ? "underline underline-offset-4" : "").children(node.id), node.id === plan.output ? Badge(h).children("output") : null) },
              { id: "op", header: "Operator", cell: (node) => h.span.class("font-mono text-meta").children(node.op) },
              { id: "reads", header: "Reads", hideBelow: "sm", cell: (node) => h.span.class("font-mono text-meta").children(node.inputs.join(", ")) },
              { id: "rows", header: "Rows", width: "6rem", cell: (node) => h.span.class("block text-end font-mono tabular-nums").children(volumes?.[node.id] === undefined ? "—" : String(volumes[node.id] ?? "")) },
            ],
          }),
        ],
      }),
      focus === undefined
        ? null
        : Panel(h, {
            title: `Node ${focus.id}`,
            icon: Rows3,
            children: [
              h.div.class("flex flex-col gap-3 p-3").children(
                h.div.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(Badge(h).children(focus.op), h.span.children(`grain ${focus.grain.length === 0 ? "one row" : focus.grain.join(", ")}`)),
                declared === undefined ? null : h.p.attr("aria-label", `What ${focus.id} does`).class("text-body").children(describeStep(declared, inputs)),
                definition === undefined
                  ? null
                  : h.details.class("text-meta").children(
                      h.summary.class("cursor-pointer text-muted-foreground").children("Definition"),
                      h.pre.attr("aria-label", `Definition of ${focus.id}`).class("max-h-64 overflow-auto pt-2 font-mono leading-relaxed whitespace-pre-wrap").children(definition),
                    ),
                ColumnList(h, `Columns of ${focus.id}`, focus),
              ),
            ],
          }),
    ),
  )
}

export const TransformPageNoDeps = Html.component({
  name: "TransformPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), route: TransformRoute }),
  model: Schema.Struct({
    tab: TransformTab,
    traced: Schema.NullOr(Schema.String),
    cursors: Schema.Array(Schema.String),
    picked: Schema.NullOr(Schema.String),
    lens: Lens,
  }),
  message: TransformMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    rows: {
      query: GetTransformRows,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        return scope === undefined || model.tab !== "rows" ? undefined : { scope, id: props.route.params.id, after: model.cursors.at(-1) ?? null }
      },
    },
    volumes: {
      query: GetTransformRows,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        return scope === undefined || model.tab !== "plan" ? undefined : { scope, id: props.route.params.id, after: null }
      },
    },
    lineage: {
      query: GetTransformLineage,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        return scope === undefined || model.tab !== "lineage" || model.traced === null ? undefined : { scope, id: props.route.params.id, rowId: model.traced }
      },
    },
    plan: {
      query: GetTransformPlan,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        return scope === undefined || model.tab === "rows" ? undefined : { scope, id: props.route.params.id }
      },
    },
  },
}).make({
  init: () => ({ tab: "rows" as const, traced: null, cursors: [], picked: null, lens: "operator" as const }),
  update: ($, message) =>
    TransformMessage.match(message, {
      ClickedRetry: () => $.run(RetryWorkspace.make()),
      ClickedRetryRead: () => $.run(RetryTransform.make()),
      SelectedTab: ({ tab }) => (isTab(tab) ? $.evolve({ tab }) : $.model),
      ClickedTrace: ({ rowId }) => $.evolve({ traced: rowId, tab: "lineage" }),
      ClickedNext: ({ after }) => $.evolve({ cursors: (cursors) => [...cursors, after] }),
      ClickedPrevious: () => $.evolve({ cursors: (cursors) => cursors.slice(0, -1) }),
      PickedNode: ({ node }) => $.evolve({ picked: node }),
      PickedLens: ({ lens }) => $.evolve({ lens }),
    }),
  head: ({ props }) => [Head.title(props.route.params.id)],
  view: (h, model) => {
    const id = h.props.route.params.id
    const live = liveScope(h.queries.workspace) !== undefined
    const readFailed = { onRetry: TransformMessage.ClickedRetryRead(), describe: cellErrorWords, skeleton: "table" as const }
    return h.section.class("flex flex-col gap-4").children(
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading transform",
        onRetry: TransformMessage.ClickedRetry(),
        describe: cellErrorWords,
        skeleton: "lines",
        success: (loaded) => {
          const entry = transformsOf(loaded.artifacts).find((transform) => transform.id === id)
          if (entry === undefined) {
            return [
              h.div.class("rounded-(--radius-well) border border-line bg-card").children(
                EmptyState(h, { icon: Blend, title: "Transform not found", description: `No transform named ${id} is installed.`, action: [LinkButton(h, { href: AppRoute.Transforms.href(), size: "sm" }).children("All transforms")] }),
              ),
            ]
          }
          const grains = grainsOf(loaded.artifacts, id)
          const planResult = h.queries.plan
          const output = AsyncResult.isSuccess(planResult) ? planResult.value.nodes.find((node) => node.id === planResult.value.output) : undefined
          const scale = (name: string) => {
            const column = output?.columns.find((candidate) => candidate.name === name)
            return column === undefined ? undefined : scaleOf(column.type)
          }
          return [
            h.header.class("flex flex-wrap items-baseline gap-3").children(
              h.h1.class("text-title tracking-[-0.02em] text-foreground").children(entry.title),
              h.span.class("font-mono text-meta text-muted-foreground").children(entry.id),
              h.a.attr("href", AppRoute.Transforms.href()).class("text-meta underline-offset-4 hover:underline max-sm:inline-flex max-sm:min-h-[44px] max-sm:items-center").children("All transforms"),
            ),
            live
              ? Tabs(h, {
                  label: "Transform",
                  value: model.tab,
                  tabs: [
                    { value: "rows", label: "Rows" },
                    { value: "lineage", label: "Lineage" },
                    { value: "plan", label: "Plan" },
                  ],
                  onSelect: (tab) => TransformMessage.SelectedTab({ tab }),
                  panel: (tab) =>
                    tab !== model.tab
                      ? []
                      : tab === "rows"
                        ? [
                            ReadView(h, h.queries.rows, {
                              ...readFailed,
                              label: "Reading transform rows",
                              success: (page) => [
                                h.div.class("flex flex-col gap-3").children(
                                  h.div.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
                                    h.span.children(`${page.totalRows} rows`),
                                    h.span.children(`· engine ${page.engine}`),
                                    h.span.children(`· at commit ${page.commits}`),
                                    page.complete ? StatusChip(h, "success").children("complete") : StatusChip(h, "warning").children("incomplete for you"),
                                    Object.entries(page.withheld).map(([input, withheld]) => StatusChip(h, "warning").key(input).children(`${withheld} ${input} withheld`)),
                                    page.excluded > 0 ? StatusChip(h, "warning").children(`${page.excluded} quarantined`) : null,
                                  ),
                                  RowsGrid(h, page, grains, (rowId) => TransformMessage.ClickedTrace({ rowId })),
                                  h.nav.attr("aria-label", "Pages").class("flex gap-2").children(
                                    Button(h, { onPress: TransformMessage.ClickedPrevious(), size: "sm", disabled: model.cursors.length === 0 }).children("Previous"),
                                    Button(h, { onPress: TransformMessage.ClickedNext({ after: page.nextAfter ?? "" }), size: "sm", disabled: page.nextAfter === null }).children("Next"),
                                  ),
                                ),
                              ],
                            }),
                          ]
                        : tab === "lineage"
                          ? [
                              model.traced === null
                                ? EmptyState(h, { icon: ListTree, title: "Pick a row", description: "Choose a row's records on the Rows tab to see where it comes from." })
                                : ReadView(h, h.queries.lineage, {
                                    ...readFailed,
                                    label: "Reading lineage",
                                    success: (lineage) => [
                                      h.div.class("flex flex-col gap-3").children(
                                        h.div.class("flex flex-wrap gap-x-4 gap-y-1 text-body").children(
                                          Object.entries(lineage.values).map(([name, value]) =>
                                            h.span.key(name).children(
                                              h.span.class("text-muted-foreground").children(columnTitle(output?.columns.find((column) => column.name === name) ?? { name })),
                                              " ",
                                              h.span.class("font-mono").children(exactValue(value, scale(name))),
                                            ),
                                          ),
                                        ),
                                        DataTable(h, {
                                          label: "Input records",
                                          rows: lineage.members,
                                          rowKey: (member) => `${member.input}/${member.id}`,
                                          columns: [
                                            { id: "input", header: "Input", cell: (member) => member.input },
                                            { id: "type", header: "Type", hideBelow: "sm", cell: (member) => h.span.class("font-mono text-meta").children(member.objectType) },
                                            {
                                              id: "record",
                                              header: "Record",
                                              cell: (member) =>
                                                h.a.attr("href", AppRoute.SourceRecord.href({ params: { concept: member.objectType, "*": member.id } })).class("font-mono underline-offset-4 hover:underline").children(member.id),
                                            },
                                            { id: "version", header: "Version", width: "6rem", cell: (member) => h.span.class("block text-end font-mono tabular-nums").children(member.version) },
                                          ],
                                        }),
                                      ),
                                    ],
                                  }),
                            ]
                          : [
                              ReadView(h, h.queries.plan, {
                                ...readFailed,
                                label: "Reading transform plan",
                                success: (plan) => [
                                  PlanTab(h, {
                                    model: loaded,
                                    id,
                                    plan,
                                    picked: model.picked,
                                    lens: model.lens,
                                    volumes: AsyncResult.isSuccess(h.queries.volumes) ? h.queries.volumes.value.nodeRows : undefined,
                                    messages: { pick: (node) => TransformMessage.PickedNode({ node }), lens: (lens) => TransformMessage.PickedLens({ lens }) },
                                  }),
                                ],
                              }),
                            ],
                })
              : h.div.class("rounded-(--radius-well) border border-line bg-card").children(
                  EmptyState(h, { icon: Blend, title: "Recorded definitions", description: "This transform's rows, lineage and plan are read from a connected cell. The recording carries only its definition." }),
                ),
          ]
        },
      }),
    )
  },
})

export const TransformPage = TransformPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetTransformRows.layer, GetTransformLineage.layer, GetTransformPlan.layer, RetryWorkspace.layer, RetryTransform.layer]),
)
