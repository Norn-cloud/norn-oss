/**
 * Fully Qualified Names (FQNs), namespace hierarchy, and deterministic Tarjan SCC
 * cycle detection for the Norn declarative reconciler graph.
 */

export type FQN = string

export interface NamespaceNode {
  readonly id: string
  readonly parent?: NamespaceNode | undefined
}

/** Build a hierarchical namespace chain from path segments (e.g. `["billing", "eu"]`). */
export function makeNamespace(segments: readonly string[]): NamespaceNode | undefined {
  let node: NamespaceNode | undefined = undefined
  for (const segment of segments) {
    if (segment.length === 0) continue
    node = node === undefined ? { id: segment } : { id: segment, parent: node }
  }
  return node
}

/** Flatten a `NamespaceNode` chain into ordered root-to-leaf path segments. */
export function namespaceSegments(namespace: NamespaceNode | undefined): readonly string[] {
  const out: string[] = []
  let current = namespace
  while (current !== undefined) {
    out.push(current.id)
    current = current.parent
  }
  out.reverse()
  return out
}

/** Format a namespace chain and logical resource ID into a canonical `/`-delimited FQN. */
export function formatFqn(namespace: NamespaceNode | undefined, logicalId: string): FQN {
  const prefix = namespaceSegments(namespace)
  return prefix.length === 0 ? logicalId : `${prefix.join("/")}/${logicalId}`
}

/** Split a canonical FQN into its namespace chain and trailing logical ID. */
export function parseFqn(fqn: FQN): {
  readonly namespace: NamespaceNode | undefined
  readonly logicalId: string
} {
  const parts = fqn.split("/").filter((part) => part.length > 0)
  if (parts.length === 0) {
    return { namespace: undefined, logicalId: fqn }
  }
  const logicalId = parts[parts.length - 1] ?? fqn
  return {
    namespace: makeNamespace(parts.slice(0, -1)),
    logicalId,
  }
}

/**
 * Compute all non-trivial strongly connected components (cycles, including self-loops)
 * in a directed graph `node -> upstream dependencies` using Tarjan's algorithm.
 *
 * Returns a map from every node that belongs to a cycle to the full set of nodes in its SCC.
 */
export function findCycles(
  edges: ReadonlyMap<FQN, ReadonlySet<FQN>>,
): ReadonlyMap<FQN, ReadonlySet<FQN>> {
  let index = 0
  const indices = new Map<FQN, number>()
  const lowlinks = new Map<FQN, number>()
  const onStack = new Set<FQN>()
  const stack: FQN[] = []
  const cycles = new Map<FQN, ReadonlySet<FQN>>()

  const allNodes = new Set<FQN>()
  for (const [node, deps] of edges) {
    allNodes.add(node)
    for (const dep of deps) {
      allNodes.add(dep)
    }
  }
  const sortedNodes = [...allNodes].sort()

  const strongConnect = (v: FQN): void => {
    indices.set(v, index)
    lowlinks.set(v, index)
    index += 1
    stack.push(v)
    onStack.add(v)

    const deps = edges.get(v)
    if (deps !== undefined) {
      const sortedDeps = [...deps].sort()
      for (const w of sortedDeps) {
        if (!indices.has(w)) {
          strongConnect(w)
          lowlinks.set(v, Math.min(lowlinks.get(v) ?? 0, lowlinks.get(w) ?? 0))
        } else if (onStack.has(w)) {
          lowlinks.set(v, Math.min(lowlinks.get(v) ?? 0, indices.get(w) ?? 0))
        }
      }
    }

    if (lowlinks.get(v) === indices.get(v)) {
      const component: FQN[] = []
      while (stack.length > 0) {
        const w = stack.pop()
        if (w === undefined) break
        onStack.delete(w)
        component.push(w)
        if (w === v) break
      }

      const isSelfLoop = component.length === 1 && (edges.get(v)?.has(v) ?? false)
      if (component.length > 1 || isSelfLoop) {
        const memberSet = new Set<FQN>(component)
        for (const member of component) {
          cycles.set(member, memberSet)
        }
      }
    }
  }

  for (const node of sortedNodes) {
    if (!indices.has(node)) {
      strongConnect(node)
    }
  }

  return cycles
}

/** Return the flat set of all nodes that participate in any directed cycle. */
export function findCycleMembers(edges: ReadonlyMap<FQN, ReadonlySet<FQN>>): ReadonlySet<FQN> {
  return new Set(findCycles(edges).keys())
}

/** Return true iff two string arrays contain the exact same set of elements. */
export function sameStringSet(a: readonly string[] | undefined, b: readonly string[] | undefined): boolean {
  const left = new Set(a ?? [])
  const right = new Set(b ?? [])
  if (left.size !== right.size) return false
  for (const item of left) {
    if (!right.has(item)) return false
  }
  return true
}
