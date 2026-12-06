import type { Html } from "@effect/ui/html"

import { guardsWords } from "../../../lib/guard-words.ts"
import { anchorOf, backOf, pathTo, stepId, visibleOf, type Tree, type TreeNode } from "#domain/flows/Tree"
import { guardedFields, proseOf, type Prose, type Workflow } from "#domain/flows/Workflows"
import { Button } from "#ui"

export const CARD_W = 232
const CARD_H = 92
const GAP_X = 40
const GAP_Y = 44
const STATE_H = 44
const STATE_MARKED_H = 76
const STATE_LINE_H = 26

export interface ChartMessages<M> {
  readonly pick: (id: string | null) => M
  readonly hover: (id: string | null) => M
  readonly expand: M
  readonly key: (key: string) => M | undefined
}

export interface ChartOptions<M> {
  readonly workflow: Workflow
  readonly tree: Tree
  readonly name: (name: string) => string
  readonly pinned: string | undefined
  readonly hover: string | undefined
  readonly expanded: boolean
  readonly messages: ChartMessages<M>
}

const FOCUS = "outline-none focus-visible:outline-2 focus-visible:outline-solid focus-visible:outline-offset-2 focus-visible:outline-ring"

const tile = (faded: boolean, lit: boolean): string =>
  ["absolute rounded-node border border-node-border bg-card text-card-foreground shadow-[var(--node-highlight),var(--elevation-node)] transition-opacity duration-200 motion-reduce:transition-none", faded ? "opacity-35" : "", lit ? "ring-2 ring-ring" : ""].join(" ")

export const ProseText = <M>(h: Html.H<M>, prose: Prose) =>
  h.span.children(prose.map((part, index) => (part.code ? h.code.key(String(index)).class("font-mono text-meta").children(part.text) : part.text)))

const dotColor = (start: boolean, terminal: boolean): string => (start ? "var(--tint-start)" : terminal ? "var(--tint-outcome)" : "var(--tint-state)")

export const stepSub = (transition: Workflow["steps"][number]["transition"]): Prose => {
  if (transition.description !== undefined) return proseOf(transition.description)
  const guards = transition.guards ?? []
  if (guards.length === 0) return proseOf("Always")
  return proseOf(`Requires: ${guardsWords(guards) ?? guardedFields(guards).join(", ")}`)
}

export const Chart = <M>(h: Html.H<M>, options: ChartOptions<M>) => {
  const { workflow, tree, name, pinned, messages } = options
  const { lifecycle } = workflow
  const active = options.hover ?? pinned
  const back = backOf(tree, active)
  const route = active === undefined ? undefined : pathTo(tree, back?.from ?? active)
  const lit = route === undefined ? undefined : new Set([...route.path, ...route.next, ...(back === undefined ? [] : [back.from, back.to])])
  const { shown, hidden: folded } = visibleOf(tree, pinned, options.expanded)
  const visible = tree.nodes.filter(({ id }) => shown.has(id))
  const backsOf = (state: string) => tree.backs.get(state) ?? []
  const isStart = (state: string) => lifecycle.initial.includes(state)
  const isTerminal = (state: string) => lifecycle.terminal?.includes(state) === true
  const marked = (state: string) => isStart(state) || isTerminal(state) || backsOf(state).length > 0
  const heightOf = (node: TreeNode): number =>
    node.kind === "step" ? CARD_H : !marked(node.state) ? STATE_H : STATE_MARKED_H + Math.max(0, backsOf(node.state).length - 1) * STATE_LINE_H
  const layers = [...new Set(visible.map(({ column }) => column))].sort((a, b) => a - b)
  const tops = new Map<number, number>()
  let top = 0
  for (const layer of layers) {
    tops.set(layer, top)
    top += Math.max(...visible.filter(({ column }) => column === layer).map(heightOf)) + GAP_Y
  }
  const at = (node: TreeNode) => ({ x: node.row * (CARD_W + GAP_X), y: tops.get(node.column) ?? 0 })
  const byId = new Map(visible.map((node) => [node.id, node]))
  const width = Math.max(CARD_W, ...visible.map((node) => at(node).x + CARD_W))
  const height = Math.max(top - GAP_Y, 0) + (folded > 0 ? 48 : 0)
  const isLit = (id: string) => lit !== undefined && lit.has(id)
  const faded = (id: string) => lit !== undefined && !lit.has(id)
  const edges = tree.edges.flatMap(({ source, target }) => {
    const from = byId.get(source)
    const to = byId.get(target)
    if (from === undefined || to === undefined) return []
    const a = at(from)
    const b = at(to)
    const sx = a.x + CARD_W / 2
    const sy = a.y + heightOf(from)
    const tx = b.x + CARD_W / 2
    const ty = b.y
    const middle = (sy + ty) / 2
    const on = isLit(source) && isLit(target)
    return [
      h.path
        .key(`${source}>${target}`)
        .attr("d", `M ${sx} ${sy} L ${sx} ${middle} L ${tx} ${middle} L ${tx} ${ty - 2}`)
        .attr("fill", "none")
        .attr("stroke", on ? "var(--edge-active)" : "var(--edge)")
        .attr("stroke-width", on ? "2" : "1.5")
        .attr("opacity", lit !== undefined && !on ? "0.3" : "1")
        .attr("marker-end", on ? "url(#arrow-active)" : "url(#arrow)"),
    ]
  })
  const StateCard = (node: Extract<TreeNode, { kind: "state" }>) => {
    const { x, y } = at(node)
    const start = isStart(node.state)
    const terminal = isTerminal(node.state)
    return h.div
      .key(node.id)
      .attr("data-id", node.id)
      .class(tile(faded(node.id), node.id === active || node.id === back?.from), "px-3.5 py-2.5")
      .style({ left: `${x}px`, top: `${y}px`, width: `${CARD_W}px` })
      .on("pointerenter", messages.hover(node.id))
      .on("pointerleave", messages.hover(null))
      .children(
        h.button
          .attr("type", "button")
          .attr("aria-pressed", pinned === node.id ? "true" : "false")
          .on("click", messages.pick(node.id))
          .class("block w-full rounded-md text-start", FOCUS)
          .children(
            h.span.class("flex items-start gap-2").children(
              h.span.attr("aria-hidden", "true").class("mt-[8px] size-[6px] shrink-0 rounded-full").style({ background: dotColor(start, terminal) }),
              h.span.class("min-w-0 text-body leading-snug text-foreground").children(name(node.state)),
            ),
          ),
        marked(node.state)
          ? h.div.class("mt-2 flex flex-wrap items-center gap-x-2.5 gap-y-1 ps-3.5").children(
              start ? h.span.class("text-meta text-muted-foreground").children("Starts here") : null,
              terminal ? h.span.class("text-meta text-muted-foreground").children("Ends here") : null,
              start && workflow.laws.length > 0 ? h.span.class("rounded-(--radius-chip) px-1.5 text-meta text-muted-foreground ring-1 ring-line ring-inset").children(`${workflow.laws.length} ${workflow.laws.length === 1 ? "law" : "laws"}`) : null,
              backsOf(node.state).map(({ transition, to }) => {
                const id = stepId(transition, node.state)
                return h.span.key(id).class("inline-flex items-center rounded-full border text-meta text-muted-foreground").children(
                  h.button
                    .attr("type", "button")
                    .attr("aria-pressed", pinned === id ? "true" : "false")
                    .on("click", messages.pick(id))
                    .class("rounded-s-full px-2 py-0.5 hover:bg-muted hover:text-foreground", FOCUS)
                    .children(`↺ ${name(transition.id)} → ${name(to)}`),
                  h.button
                    .attr("type", "button")
                    .attr("aria-label", `Go to ${name(to)}`)
                    .attr("title", `Go to ${name(to)}`)
                    .on("click", messages.pick(to))
                    .class("rounded-e-full border-s px-1.5 py-0.5 hover:bg-muted hover:text-foreground", FOCUS)
                    .children("→"),
                )
              }),
            )
          : null,
      )
  }
  const StepCard = (node: Extract<TreeNode, { kind: "step" }>) => {
    const { x, y } = at(node)
    return h.button
      .key(node.id)
      .attr("type", "button")
      .attr("data-id", node.id)
      .attr("aria-pressed", pinned === node.id ? "true" : "false")
      .on("click", messages.pick(node.id))
      .on("pointerenter", messages.hover(node.id))
      .on("pointerleave", messages.hover(null))
      .class(tile(faded(node.id), node.id === active), "block px-3.5 py-2.5 text-start text-body", FOCUS)
      .style({ left: `${x}px`, top: `${y}px`, width: `${CARD_W}px`, minHeight: `${CARD_H}px` })
      .children(
        h.span.class("flex items-start gap-2 leading-snug").children(
          h.span.class("mt-px flex size-5 shrink-0 items-center justify-center rounded-full text-meta text-muted-foreground tabular-nums ring-1 ring-node-border ring-inset").children(String(node.order)),
          h.span.class("line-clamp-2 text-foreground").children(name(node.transition.id)),
        ),
        h.span.class("line-clamp-3 block ps-7 pt-0.5 text-meta text-muted-foreground").children(ProseText(h, stepSub(node.transition))),
      )
  }
  return h.div
    .attr("role", "group")
    .attr("tabindex", "0")
    .attr("aria-label", `${name(workflow.objectType)} lifecycle: arrow keys move along steps, Escape clears`)
    .on("keydown", ({ key }) => messages.key(key), { preventDefault: true })
    .class("w-full overflow-x-auto rounded-lg p-3", FOCUS)
    .children(
      h.div.class("relative").style({ width: `${width}px`, height: `${height + 8}px` }).children(
        h.svg
          .attr("aria-hidden", "true")
          .attr("width", String(width))
          .attr("height", String(height + 8))
          .class("pointer-events-none absolute inset-0 overflow-visible")
          .children(
            h.defs.children(
              h.marker.key("arrow").attr("id", "arrow").attr("viewBox", "0 0 10 10").attr("refX", "9").attr("refY", "5").attr("markerWidth", "7").attr("markerHeight", "7").attr("orient", "auto-start-reverse").children(h.path.attr("d", "M 0 0 L 10 5 L 0 10 z").attr("fill", "var(--edge)")),
              h.marker.key("arrow-active").attr("id", "arrow-active").attr("viewBox", "0 0 10 10").attr("refX", "9").attr("refY", "5").attr("markerWidth", "7").attr("markerHeight", "7").attr("orient", "auto-start-reverse").children(h.path.attr("d", "M 0 0 L 10 5 L 0 10 z").attr("fill", "var(--edge-active)")),
            ),
            edges,
          ),
        visible.map((node) => (node.kind === "state" ? StateCard(node) : StepCard(node))),
        folded > 0 ? h.div.key("more").class("absolute").style({ left: "0px", top: `${top}px` }).children(Button(h, { onPress: messages.expand, variant: "outline", size: "sm" }).children(`+${folded} more states`)) : null,
      ),
    )
}

export const chartMove = (tree: Tree, active: string | undefined, key: string, move: (tree: Tree, at: string, key: string) => string | undefined): string | undefined =>
  move(tree, anchorOf(tree, active ?? tree.spine[0] ?? ""), key)
