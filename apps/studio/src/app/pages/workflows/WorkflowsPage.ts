import { RulesTickBar } from "./RulesBar.ts"
import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Workflow as WorkflowIcon } from "lucide"

import { catalogOf, type Catalog } from "../../../lib/catalog.ts"
import { guardsWords } from "../../../lib/guard-words.ts"
import { words } from "../../../lib/format.ts"
import type { Artifact } from "../../../lib/wire.ts"
import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { backOf, moveFrom, pathTo, treeOf, type Tree } from "#domain/flows/Tree"
import { guardedFields, namer, type FlowList, proseOf, runFlowsByType, workflowAnchor, workflowHeading, workflowKey, workflows, type RunFlow, type Workflow } from "#domain/flows/Workflows"
import type { Workspace } from "#domain/Workspace"
import { FlowsTag, GetFlows, GetRecordedDefinitions, GetRunTypeFlows } from "#queries/Flows"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, Button, EmptyState, LinkButton, PageHeader, Panel, ReadView, StatusChip } from "#ui"
import { StartRun } from "../../features/runs/StartRun.ts"
import { AppRoute } from "../../routes.ts"
import { Chart, chartMove, ProseText } from "./Chart.ts"

export class RetryFlows extends Command.Service<RetryFlows>()("cell/RetryFlows", {
  invalidates: () => [FlowsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}


export const WorkflowsMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
  ClickedRetryFlows: {},
  ToggledTechnical: {},
  PickedElement: { workflow: Schema.String, id: Schema.NullOr(Schema.String) },
  HoveredElement: { workflow: Schema.String, id: Schema.NullOr(Schema.String) },
  ClickedShowAll: { workflow: Schema.String },
  PressedChartKey: { workflow: Schema.String, key: Schema.String },
})

export const WorkflowsModel = Schema.Struct({
  technical: Schema.Boolean,
  pinned: Schema.Record(Schema.String, Schema.String),
  hover: Schema.NullOr(Schema.Struct({ workflow: Schema.String, id: Schema.String })),
  expanded: Schema.Array(Schema.String),
})
export type WorkflowsModel = typeof WorkflowsModel.Type

const without = (record: Readonly<Record<string, string>>, key: string): Readonly<Record<string, string>> =>
  Object.fromEntries(Object.entries(record).filter(([name]) => name !== key))

const pinIn = (record: Readonly<Record<string, string>>, key: string, id: string | null): Readonly<Record<string, string>> => (id === null ? without(record, key) : { ...record, [key]: id })

const artifactsOf = (workspace: AsyncResult.AsyncResult<Workspace, CellError>, recorded: AsyncResult.AsyncResult<readonly Artifact[], unknown>): readonly Artifact[] => {
  if (AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live") return workspace.value.artifacts
  return AsyncResult.isSuccess(recorded) ? recorded.value : []
}

const KEYS: ReadonlySet<string> = new Set(["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "Escape"])

const Condition = <M>(h: Html.H<M>, transition: Workflow["steps"][number]["transition"]) => {
  const guards = transition.guards ?? []
  if (guards.length === 0) return h.span.class("text-muted-foreground").children("Always")
  const fields = guardedFields(guards)
  const plain = guardsWords(guards)
  return h.div.class("space-y-1").children(
    h.div.children(
      transition.description !== undefined
        ? ProseText(h, proseOf(transition.description))
        : plain !== null
          ? `Requires: ${plain}`
          : fields.length > 0
            ? `Requires: ${fields.join(", ")}`
            : "A declared condition",
    ),
    h.details.class("text-meta text-muted-foreground").children(
      h.summary.class("cursor-pointer select-none").children("Declared rule"),
      h.code.class("block pt-1 font-mono text-meta break-words whitespace-normal").children(guards.join(" and ")),
    ),
  )
}

const StepDetail = <M>(h: Html.H<M>, workflow: Workflow, step: Workflow["steps"][number], name: (value: string) => string) => {
  const { transition, actions } = step
  return h.div.class("grid gap-4 p-4 text-body").children(
    h.div.children(h.div.children(name(transition.id)), h.div.class("text-muted-foreground").children(`${transition.from.map(name).join(" or ")} → ${name(transition.to)}`)),
    h.div.class("space-y-1").children(h.div.class("text-meta text-muted-foreground").children("Allowed only when"), Condition(h, transition)),
    h.div.class("space-y-1").children(
      h.div.class("text-meta text-muted-foreground").children("Action"),
      actions.length === 0 ? h.div.class("text-muted-foreground").children("None declared") : null,
      actions.map((action) =>
        h.div.key(action.actionId).class("space-y-1").children(
          h.span.class("inline-flex h-8 items-center rounded-(--radius-search) border border-line px-3 text-body text-muted-foreground").attr("aria-disabled", "true").children(action.title ?? words(action.actionId)),
          h.div.class("text-meta text-muted-foreground").children("Not available yet: the server does not accept actions here yet."),
        ),
      ),
    ),
    h.div.class("space-y-1").children(
      h.div.class("text-meta text-muted-foreground").children("Laws that govern it"),
      workflow.laws.length === 0
        ? h.div.class("text-muted-foreground").children(`None declared on ${words(workflow.objectType)}`)
        : h.ul.class("space-y-3").children(
            workflow.laws.map((law) =>
              h.li.key(law.id).class("space-y-1").children(
                h.div.class("flex flex-wrap items-center gap-2").children(
                  h.bdi.class("font-mono text-meta text-foreground").children(law.id),
                  StatusChip(h, law.severity === "error" ? "accent" : "warning").children(law.severity === "error" ? "Must hold" : "Warning"),
                ),
                h.p.class("text-meta text-muted-foreground").children(law.rationale),
              ),
            ),
          ),
    ),
  )
}

const StateDetail = <M>(h: Html.H<M>, workflow: Workflow, state: string, name: (value: string) => string) => {
  const into = workflow.steps.filter(({ transition }) => transition.to === state).map(({ transition }) => name(transition.id))
  const out = workflow.steps.filter(({ transition }) => transition.from.includes(state)).map(({ transition }) => `${name(transition.id)} → ${name(transition.to)}`)
  return h.div.class("space-y-2 p-4 text-body").children(
    h.div.children(name(state)),
    h.div.children(h.span.class("text-muted-foreground").children("Reached by: "), into.join(", ") || "nothing; it is where records start"),
    h.div.children(h.span.class("text-muted-foreground").children("Leads to: "), out.join(", ") || "nothing; it ends here"),
    workflow.lifecycle.immutable?.includes(state) === true ? h.div.class("text-muted-foreground").children("Its details are locked here.") : null,
  )
}

const Breadcrumb = <M>(h: Html.H<M>, tree: Tree, pinned: string, name: (value: string) => string) => {
  const back = backOf(tree, pinned)
  const path = back === undefined ? pathTo(tree, pinned).path : [...pathTo(tree, back.from).path, pinned]
  const label = (id: string): string => {
    if (back !== undefined && id === pinned) return `${name(back.transition.id)} (back to ${name(back.to)})`
    const node = tree.nodes.find((each) => each.id === id)
    return node === undefined ? id : name(node.kind === "state" ? node.state : node.transition.id)
  }
  const steps = path.filter((id) => (id === pinned && back !== undefined) || tree.nodes.find((node) => node.id === id)?.kind === "step").length
  return h.p.class("px-3.5 pt-2 text-meta text-muted-foreground").children(`${steps} ${steps === 1 ? "step" : "steps"} from the start · ${path.map(label).join(" › ")}`)
}

interface CardOptions {
  readonly workflow: Workflow
  readonly flows: ReadonlyMap<string, RunFlow>
  readonly catalog: Catalog
  readonly recorded: boolean
  readonly model: WorkflowsModel
}

const WorkflowCard = (h: Html.H<WorkflowsMessage>, options: CardOptions) => {
  const { workflow, model } = options
  const key = workflowKey(workflow)
  const { lifecycle } = workflow
  const flow = options.flows.get(workflow.objectType)
  const name = namer(flow, model.technical)
  const heading = workflowHeading(workflow, options.flows, options.catalog)
  const tree = treeOf(lifecycle)
  const pinned = model.pinned[key]
  const hover = model.hover?.workflow === key ? model.hover.id : undefined
  const node = pinned === undefined ? undefined : tree.nodes.find(({ id }) => id === pinned)
  const back = backOf(tree, pinned)
  const stepped = node?.kind === "step" ? node.transition : back?.transition
  const step = stepped === undefined ? undefined : workflow.steps.find(({ transition }) => transition.id === stepped.id)
  const about = !model.technical && flow !== undefined ? `Each run of the ${flow.title.toLowerCase()} automation moves through these states.` : workflow.description
  const summary = [
    `Starts as ${lifecycle.initial.map(name).join(" or ")}.`,
    lifecycle.terminal !== undefined && lifecycle.terminal.length > 0 ? `Ends as ${lifecycle.terminal.map(name).join(" or ")}.` : undefined,
    lifecycle.immutable !== undefined && lifecycle.immutable.length > 0 ? `Its details are locked while ${lifecycle.immutable.map(name).join(" or ")}.` : undefined,
  ].filter((part) => part !== undefined).join(" ")
  return h.section.key(key).attr("id", workflowAnchor(workflow)).class("scroll-mt-4 space-y-3").children(
    h.div.class("space-y-1 px-1").children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        h.h2.attr("data-workflow-heading", "").class("text-heading font-medium").children(
          heading.title === undefined ? h.code.class("font-mono").children(workflow.objectType) : h.span.attr("lang", heading.titleLang ?? "en").children(heading.title),
          ": ",
          heading.property === undefined ? h.code.class("font-mono").children(lifecycle.property) : h.span.attr("lang", heading.propertyLang ?? "en").children(heading.property),
        ),
        options.recorded ? Badge(h).attr("title", "Definitions the server admitted, replayed exactly. Not a live connection.").children("Recorded") : null,
      ),
      h.p.class("max-w-[80ch] text-meta text-muted-foreground").children(about === undefined ? null : ProseText(h, proseOf(`${about} `)), summary),
    ),
    h.div.class("grid gap-3", pinned === undefined ? "" : "xl:grid-cols-[minmax(0,1fr)_20rem]").children(
      Panel(h, {
        title: "Steps",
        action: ["Select a state or step to see its condition, action and laws; arrow keys move, Esc clears"],
        children: [
          pinned === undefined ? null : Breadcrumb(h, tree, pinned, name),
          h.div.class("bg-canvas-surface").children(
            Chart(h, {
              workflow,
              tree,
              name,
              pinned,
              hover,
              expanded: model.expanded.includes(key),
              messages: {
                pick: (id) => WorkflowsMessage.PickedElement({ workflow: key, id }),
                hover: (id) => WorkflowsMessage.HoveredElement({ workflow: key, id }),
                expand: WorkflowsMessage.ClickedShowAll({ workflow: key }),
                key: (pressed) => (KEYS.has(pressed) ? WorkflowsMessage.PressedChartKey({ workflow: key, key: pressed }) : undefined),
              },
            }),
          ),
        ],
      }),
      pinned === undefined
        ? null
        : Panel(h, {
            title: node?.kind === "state" ? "Pinned state" : "Pinned step",
            action: [Button(h, { onPress: WorkflowsMessage.PickedElement({ workflow: key, id: null }), variant: "ghost", size: "xs" }).children("Clear")],
            children: [step === undefined ? null : StepDetail(h, workflow, step, name), node?.kind === "state" ? StateDetail(h, workflow, node.state, name) : null],
          }),
    ),
  )
}

const flowsWords = (error: CellError): string =>
  error._tag === "CellRefused" && error.status === 404 ? "Automations are not served by this cell yet." : cellErrorWords(error)

const Automations = (h: Html.H<WorkflowsMessage>, scope: Scope, flows: AsyncResult.AsyncResult<FlowList, CellError>) =>
  Panel(h, {
    title: "Automations",
    icon: WorkflowIcon,
    children: [
      ReadView(h, flows, {
        label: "Reading automations",
        onRetry: WorkflowsMessage.ClickedRetryFlows(),
        describe: flowsWords,
        success: ({ items }) => [
          items.length === 0
            ? EmptyState(h, { icon: WorkflowIcon, title: "None installed", description: "No automation is installed in this cell yet." })
            : h.ul.class("divide-y divide-line").children(
                items.map((item) =>
                  h.li.key(item.id).attr("data-flow", item.id).class("flex flex-wrap items-center justify-between gap-3 px-4 py-3").children(
                    h.div.class("min-w-0").children(
                      h.div.children(item.flow?.title ?? item.title ?? item.id),
                      h.div.class("font-mono text-meta text-muted-foreground").children(`${item.id}${item.flow?.version === undefined || item.flow.version === null || item.flow.version === "" ? "" : ` · ${item.flow.version}`}`),
                    ),
                    item.canStart === false
                      ? h.span.class("text-meta text-muted-foreground").children("Your role cannot start this.")
                      : StartRun(h, { key: item.id, props: { scope, flow: item.id, label: "Run", variant: "primary" } }),
                  ),
                ),
              ),
        ],
      }),
    ],
  })

export const WorkflowsPageNoDeps = Html.component({
  name: "WorkflowsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: WorkflowsModel,
  message: WorkflowsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: {
      query: GetRecordedDefinitions,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined),
    },
    flows: {
      query: GetFlows,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" ? queries.workspace.value.scope : undefined),
    },
    runTypes: {
      query: GetRunTypeFlows,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" ? queries.workspace.value.scope : undefined),
    },
  },
}).make({
  init: () => ({ technical: false, pinned: {}, hover: null, expanded: [] }),
  update: ($, message) =>
    WorkflowsMessage.match(message, {
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryFlows: () => $.run(RetryFlows.make()),
      ToggledTechnical: () => $.evolve({ technical: (technical) => !technical }),
      PickedElement: ({ workflow, id }) => $.evolve({ pinned: (pinned) => pinIn(pinned, workflow, id) }),
      HoveredElement: ({ workflow, id }) => $.evolve({ hover: id === null ? null : { workflow, id } }),
      ClickedShowAll: ({ workflow }) => $.evolve({ expanded: (expanded) => (expanded.includes(workflow) ? expanded : [...expanded, workflow]) }),
      PressedChartKey: ({ workflow, key }) => {
        if (key === "Escape") return $.evolve({ pinned: (pinned) => without(pinned, workflow), hover: null })
        const found = workflows(artifactsOf($.queries.workspace, $.queries.recorded)).find((each) => workflowKey(each) === workflow)
        if (found === undefined) return $.model
        const tree = treeOf(found.lifecycle)
        const active = ($.model.hover?.workflow === workflow ? $.model.hover.id : undefined) ?? $.model.pinned[workflow]
        const next = chartMove(tree, active, key, moveFrom)
        return next === undefined ? $.model : $.evolve({ pinned: (pinned) => pinIn(pinned, workflow, next), hover: { workflow, id: next } })
      },
    }),
  head: () => [Head.title("Workflows")],
  view: (h, model) =>
    h.section.class("flex flex-col gap-6").children(
      PageHeader(h, {
        title: "Workflows",
        description: "How each business process moves: its states, the steps between them, the condition each step requires, and the laws that govern it.",
        meta: [
          Button(h, { onPress: WorkflowsMessage.ToggledTechnical(), variant: "ghost", size: "xs" }).attr("aria-pressed", model.technical ? "true" : "false").children(model.technical ? "Showing technical names" : "Show technical names"),
        ],
      }),
      ReadView(h, h.queries.workspace, {
        label: "Reading workflows",
        onRetry: WorkflowsMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace: Workspace) => {
          const live = workspace._tag === "Live"
          const artifacts = artifactsOf(h.queries.workspace, h.queries.recorded)
          const waiting = !live && !AsyncResult.isSuccess(h.queries.recorded)
          const found = workflows(artifacts)
          const flows = AsyncResult.isSuccess(h.queries.runTypes) ? runFlowsByType(h.queries.runTypes.value) : new Map<string, RunFlow>()
          const catalog = catalogOf(artifacts)
          return [
            workspace._tag === "Live" ? RulesTickBar(h, { props: { scope: workspace.scope } }) : null,
            workspace._tag === "Live" ? Automations(h, workspace.scope, h.queries.flows) : null,
            waiting
              ? ReadView(h, h.queries.recorded, { label: "Reading workflows", onRetry: WorkflowsMessage.ClickedRetryWorkspace(), describe: (error) => `The recording could not be read: ${error.issue}`, skeleton: "cards", success: () => [] })
              : found.length === 0
                ? h.div.class("rounded-(--radius-well) border border-line").children(
                    EmptyState(h, {
                      icon: WorkflowIcon,
                      title: "No workflows yet",
                      description: "No record type in this workspace declares lifecycle states yet.",
                      action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm", variant: "outline" }).children("Open Sources")],
                    }),
                  )
                : h.div.class("flex flex-col gap-6").children(found.map((workflow) => WorkflowCard(h, { workflow, flows, catalog, recorded: !live, model }))),
          ]
        },
      }),
    ),
})

export const WorkflowsPage = WorkflowsPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, RetryWorkspace.layer, GetRecordedDefinitions.layer, GetFlows.layer, GetRunTypeFlows.layer, RetryFlows.layer]),
)

export type WorkflowsMessage = typeof WorkflowsMessage.Type
