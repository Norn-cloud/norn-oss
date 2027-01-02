import type { ExactJson } from "./exact-json.ts"

type Change = { readonly at: readonly string[] } & (
  | { readonly op: "set"; readonly value: unknown }
  | { readonly op: "remove" }
  | { readonly op: "insert"; readonly after: string | null; readonly value: unknown }
  | { readonly op: "move"; readonly after: string | null }
  | { readonly op: "splice"; readonly start: number; readonly remove: number; readonly insert: readonly unknown[] }
)

type Tree = object | string | number | boolean | null
type Edit = (node: Tree) => Tree | undefined

const isRecord = (node: unknown): node is Readonly<Record<string, Tree>> => typeof node === "object" && node !== null && !Array.isArray(node)
const isList = (node: unknown): node is readonly Tree[] => Array.isArray(node)
const isCount = (value: unknown) => Number.isSafeInteger(value) && value as number >= 0

function isChange(change: unknown): change is Change {
  if (!isRecord(change)) return false
  const { op, at, after, start, remove, insert } = change
  if (!isList(at) || !at.every(step => typeof step === "string")) return false
  const placed = after === null || typeof after === "string"
  switch (op) {
    case "set": return Object.hasOwn(change, "value")
    case "remove": return true
    case "insert": return placed && Object.hasOwn(change, "value")
    case "move": return placed
    case "splice": return isCount(start) && isCount(remove) && isList(insert)
    default: return false
  }
}

const placeOf = (list: readonly Tree[], id: string) => list.findIndex(item => isRecord(item) && item["id"] === id)

function edit(node: Tree, path: readonly string[], change: Edit): Tree | undefined {
  const [step, ...rest] = path
  if (step === undefined) return change(node)
  if (isList(node)) {
    const place = placeOf(node, step)
    const next = place < 0 ? undefined : edit(node[place]!, rest, change)
    return next === undefined ? undefined : node.with(place, next)
  }
  if (!isRecord(node) || !Object.hasOwn(node, step)) return undefined
  const next = edit(node[step]!, rest, change)
  return next === undefined ? undefined : { ...node, [step]: next }
}

function insertAfter(list: readonly Tree[], after: string | null, value: Tree): Tree | undefined {
  const place = after === null ? -1 : placeOf(list, after)
  return after !== null && place < 0 ? undefined : list.toSpliced(place + 1, 0, value)
}

function applyOne(tree: Tree, change: Change, value: Tree, added: readonly Tree[]): Tree | undefined {
  const last = change.at.at(-1)
  const inParent = (visit: (parent: Tree, step: string) => Tree | undefined) =>
    last === undefined ? undefined : edit(tree, change.at.slice(0, -1), parent => visit(parent, last))
  switch (change.op) {
    case "set":
      if (last === undefined) return value
      return inParent((parent, step) => {
        if (isRecord(parent)) return { ...parent, [step]: value }
        const place = isList(parent) ? placeOf(parent, step) : -1
        return isList(parent) && place >= 0 ? parent.with(place, value) : undefined
      })
    case "remove":
      return inParent((parent, step) => {
        if (isList(parent)) {
          const place = placeOf(parent, step)
          return place < 0 ? undefined : parent.toSpliced(place, 1)
        }
        if (!isRecord(parent) || !Object.hasOwn(parent, step)) return undefined
        const { [step]: _removed, ...kept } = parent
        return kept
      })
    case "insert":
      return edit(tree, change.at, list => isList(list) ? insertAfter(list, change.after, value) : undefined)
    case "move":
      return inParent((parent, step) => {
        const place = isList(parent) ? placeOf(parent, step) : -1
        return isList(parent) && place >= 0 ? insertAfter(parent.toSpliced(place, 1), change.after, parent[place]!) : undefined
      })
    case "splice":
      return edit(tree, change.at, list =>
        isList(list) && change.start <= list.length && change.remove <= list.length - change.start
          ? list.slice(0, change.start).concat(added, list.slice(change.start + change.remove))
          : undefined)
  }
}

/** Required fields: `body`, `exact`. */
export interface LiveDocument {
  readonly body: unknown
  readonly exact: ExactJson
}

export function applyLiveChanges(document: LiveDocument, ops: unknown, exactOps: ExactJson | undefined): LiveDocument | undefined {
  if (!isList(ops) || !isList(exactOps) || !ops.every(isChange)) return undefined
  let body: Tree | undefined = document.body as Tree
  let exact: Tree | undefined = document.exact
  for (const [index, change] of ops.entries()) {
    const precise = exactOps[index]
    if (!isRecord(precise)) return undefined
    const inserted = precise["insert"]
    body = applyOne(body, change, "value" in change ? change.value as Tree : null, change.op === "splice" ? change.insert as readonly Tree[] : [])
    exact = applyOne(exact, change, precise["value"] ?? null, isList(inserted) ? inserted : [])
    if (body === undefined || exact === undefined) return undefined
  }
  return { body, exact: exact as ExactJson }
}
