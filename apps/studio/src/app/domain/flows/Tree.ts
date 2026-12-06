import type { Schemas } from "../../../lib/wire.ts"

export type Lifecycle = Schemas["NornIrLifecycle"]
export type Transition = Schemas["NornIrTransition"]

export type TreeNode =
  | { readonly kind: "state"; readonly id: string; readonly state: string; readonly column: number; readonly row: number }
  | { readonly kind: "step"; readonly id: string; readonly transition: Transition; readonly from: string; readonly column: number; readonly row: number; readonly order: number }

export interface Back {
  readonly transition: Transition
  readonly to: string
}

export interface Tree {
  readonly spine: readonly string[]
  readonly nodes: readonly TreeNode[]
  readonly edges: readonly { readonly source: string; readonly target: string }[]
  readonly backs: ReadonlyMap<string, readonly Back[]>
}

export const stepId = (transition: Transition, from: string): string => `${transition.id}:${from}`

export function spineOf(lifecycle: Lifecycle): string[] {
  const transitions = lifecycle.transitions ?? []
  const parent = new Map<string, string | undefined>(lifecycle.initial.map((state) => [state, undefined]))
  const order = [...lifecycle.initial]
  for (let index = 0; index < order.length; index += 1) {
    const at = order[index] ?? ""
    for (const { from, to } of transitions) {
      if (from.includes(at) && !parent.has(to)) {
        parent.set(to, at)
        order.push(to)
      }
    }
  }
  const terminal = order.filter((state) => lifecycle.terminal?.includes(state) === true).at(-1)
  if (terminal !== undefined) {
    const path: string[] = []
    for (let at: string | undefined = terminal; at !== undefined; at = parent.get(at)) path.unshift(at)
    return path
  }
  let best: string[] = []
  let budget = 50_000
  const walk = (path: string[]) => {
    budget -= 1
    if (budget < 0) return
    if (path.length > best.length) best = [...path]
    for (const { from, to } of transitions) if (from.includes(path.at(-1) ?? "") && !path.includes(to)) walk([...path, to])
  }
  for (const start of lifecycle.initial) walk([start])
  return best
}

export function treeOf(lifecycle: Lifecycle): Tree {
  const transitions = lifecycle.transitions ?? []
  const spine = spineOf(lifecycle)
  const placed = new Map<string, { column: number; row: number }>()
  const nodes: TreeNode[] = []
  const edges: { source: string; target: string }[] = []
  const backs = new Map<string, Back[]>()
  const rows = new Map<number, number>()
  const take = (column: number, row?: number) => {
    const next = Math.max(row ?? 0, rows.get(column) ?? 0)
    rows.set(column, next + 1)
    return next
  }
  const placeState = (state: string, column: number, row?: number) => {
    const at = { column, row: take(column, row) }
    placed.set(state, at)
    nodes.push({ kind: "state", id: state, state, ...at })
  }
  spine.forEach((state, index) => placeState(state, index * 2, 0))
  let order = 0
  const visit = (queue: string[]) => {
    while (queue.length > 0) {
      const from = queue.shift() ?? ""
      const source = placed.get(from)
      if (source === undefined) continue
      const along = (transition: Transition) => spine.indexOf(from) >= 0 && spine[spine.indexOf(from) + 1] === transition.to
      const outgoing = transitions.filter(({ from: sources }) => sources.includes(from)).sort((a, b) => Number(along(b)) - Number(along(a)))
      for (const transition of outgoing) {
        const target = placed.get(transition.to)
        const onSpine = along(transition)
        if (target !== undefined && !onSpine && target.column <= source.column) {
          backs.set(from, [...(backs.get(from) ?? []), { transition, to: transition.to }])
          continue
        }
        const id = stepId(transition, from)
        const step = { column: source.column + 1, row: take(source.column + 1, onSpine ? 0 : source.row) }
        order += 1
        nodes.push({ kind: "step", id, transition, from, ...step, order })
        edges.push({ source: from, target: id })
        if (target === undefined) {
          placeState(transition.to, step.column + 1, step.row)
          queue.push(transition.to)
        }
        edges.push({ source: id, target: transition.to })
      }
    }
  }
  visit([...spine])
  const unreached = transitions.flatMap(({ from, to }) => [...from, to]).filter((state, index, all) => !placed.has(state) && all.indexOf(state) === index)
  const bottom = Math.max(0, ...rows.values())
  for (const state of unreached) {
    if (placed.has(state)) continue
    placeState(state, 0, bottom)
    visit([state])
  }
  return { spine, nodes, edges, backs }
}

export function pathTo(tree: Tree, id: string): { readonly path: readonly string[]; readonly next: ReadonlySet<string> } {
  const parents = new Map<string, string>()
  const roots = tree.nodes.filter((node) => node.kind === "state" && node.column === 0).sort((a, b) => a.row - b.row).map(({ id: root }) => root)
  const queue = [...roots]
  const seen = new Set(queue)
  while (queue.length > 0) {
    const current = queue.shift() ?? ""
    for (const { source, target } of tree.edges) {
      if (source === current && !seen.has(target)) {
        seen.add(target)
        parents.set(target, current)
        queue.push(target)
      }
    }
  }
  const path: string[] = []
  for (let at: string | undefined = id; at !== undefined && path.length <= tree.nodes.length; at = parents.get(at)) path.unshift(at)
  const next = new Set<string>()
  for (const { source, target } of tree.edges) {
    if (source !== id) continue
    next.add(target)
    for (const edge of tree.edges) if (edge.source === target) next.add(edge.target)
  }
  return { path, next }
}

export function backOf(tree: Tree, id: string | undefined): { readonly transition: Transition; readonly from: string; readonly to: string } | undefined {
  if (id === undefined) return undefined
  for (const [from, list] of tree.backs) for (const { transition, to } of list) if (stepId(transition, from) === id) return { transition, from, to }
  return undefined
}

export const anchorOf = (tree: Tree, id: string): string => backOf(tree, id)?.from ?? id

export function visibleOf(tree: Tree, focus: string | undefined, expanded: boolean): { readonly shown: ReadonlySet<string>; readonly hidden: number } {
  const states = tree.nodes.filter(({ kind }) => kind === "state").length
  if (expanded || states <= 8) return { shown: new Set(tree.nodes.map(({ id }) => id)), hidden: 0 }
  const shown = new Set<string>(focus === undefined ? tree.spine.slice(0, 3) : pathTo(tree, anchorOf(tree, focus)).path)
  for (let hop = 0; hop < 4; hop += 1) {
    const ring = tree.edges.filter(({ source }) => shown.has(source)).map(({ target }) => target)
    for (const id of ring) shown.add(id)
  }
  for (const node of tree.nodes) if (node.kind === "step" && shown.has(node.id)) shown.add(node.from)
  const hidden = tree.nodes.filter((node) => node.kind === "state" && !shown.has(node.id)).length
  return { shown, hidden }
}

export function moveFrom(tree: Tree, at: string, key: string): string | undefined {
  const node = tree.nodes.find(({ id }) => id === at)
  if (node === undefined) return undefined
  if (key === "ArrowDown") return tree.edges.find(({ source }) => source === at)?.target
  if (key === "ArrowUp") return pathTo(tree, at).path.at(-2)
  if (node.kind !== "step") return undefined
  const siblings = tree.nodes.filter((other) => other.kind === "step" && other.from === node.from).sort((a, b) => a.row - b.row)
  const index = siblings.findIndex(({ id }) => id === at)
  return siblings[index + (key === "ArrowRight" ? 1 : -1)]?.id
}
