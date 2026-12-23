import { pickText } from "../exact/generated-labels.ts"
import { fieldLabel, projectModel } from "../exact/generated-model.ts"
import type { RightChange } from "../exact/release-review.ts"

type Reach = "some" | "own" | "all"
type Kind = RightChange["kind"]
type Rule = { kind: Kind; type: string; name: string; reach: Reach; roles: string[][] }
type Right = Omit<Rule, "roles">
export type RightsTable = { rules: Rule[]; named: Set<string>; unclear: Set<string>; open: boolean; artifacts: readonly unknown[] }
export type NameOf = (type: string, action: string) => { name: string; object: string } | undefined

const dict = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const list = (value: unknown) => Array.isArray(value) ? value : []
const strings = (value: unknown) => list(value).filter((item): item is string => typeof item === "string")
const text = (value: unknown) => typeof value === "string" ? value : ""
const local = (id: string) => id.split(".").at(-1)!
const wide: Record<Reach, number> = { some: 1, own: 2, all: 3 }
const kinds: Record<string, Kind> = { "norn.read": "read", "norn.reveal": "show", "norn.declassify": "share" }
const keyOf = ({ kind, type, name }: Right) => JSON.stringify([kind, type, name])

function reachOf(terms: unknown[]): Reach | undefined {
  let reach: Reach = "all"
  for (const term of terms) {
    if (!dict(term)) return undefined
    const [kind = ""] = Object.keys(term), rule = term[kind]
    if (kind === "role" || kind === "marking") continue
    if (!["resource", "context", "rel", "entitlement"].includes(kind)) return undefined
    const own = kind === "resource" && dict(rule) && rule.op === "ne" && dict(rule.value) && rule.value.principalAttribute === "subject_id"
    if (!own) reach = "some"
    else if (reach === "all") reach = "own"
  }
  return reach
}

export function rightsTable(artifacts: readonly unknown[]): RightsTable {
  const table: RightsTable = { rules: [], named: new Set(), unclear: new Set(), open: false, artifacts }
  for (const raw of artifacts) {
    const artifact = dict(raw) && dict(raw.artifact) ? raw.artifact : raw
    if (!dict(artifact) || artifact.kind !== "policy") continue
    const policy = dict(artifact.payload) ? artifact.payload : {}
    if (!Array.isArray(policy.rules) || list(policy.genericRules).length) table.open = true
    const apart = new Map<string, Reach>()
    for (const item of list(policy.separationOfDuties)) if (dict(item)) {
      const action = text(item.action)
      if (!action) table.open = true
      else if (apart.get(action) !== "some") apart.set(action, item.kind === "independentActor" ? "own" : "some")
    }
    for (const rule of list(policy.rules)) {
      const terms = dict(rule) ? list(rule.allOf) : [], roles = terms.flatMap(term => dict(term) && dict(term.role) ? [strings(term.role.anyOf)] : [])
      const reach = dict(rule) ? reachOf(terms) : undefined
      for (const role of roles.flat()) table.named.add(role)
      const markings = terms.flatMap(term => dict(term) && dict(term.marking) ? strings(term.marking.anyOf) : [])
      if (!reach || !dict(rule)) {
        for (const role of roles.flat()) table.unclear.add(role)
        table.open ||= !roles.length
        continue
      }
      for (const action of strings(rule.actions)) {
        const kind = kinds[action] ?? (action.startsWith("norn.") ? undefined : "act")
        if (!kind) { for (const role of roles.flat()) table.unclear.add(role); continue }
        const limit = apart.get(action), base = { kind, reach: limit && wide[limit] < wide[reach] ? limit : reach, roles }
        if (kind === "act" || kind === "read") table.rules.push({ ...base, type: text(rule.resourceType), name: kind === "act" ? action : "" })
        else for (const marking of markings) table.rules.push({ ...base, type: "", name: marking })
      }
    }
  }
  return table
}

export function rightsOf(table: RightsTable, roles: readonly string[]): Map<string, Right> {
  const held = new Set(roles), rights = new Map<string, Right>()
  for (const { roles: needed, ...right } of table.rules) {
    if (!needed.every(any => any.some(role => held.has(role)))) continue
    const known = rights.get(keyOf(right))
    if (!known || wide[known.reach] < wide[right.reach]) rights.set(keyOf(right), right)
  }
  return rights
}

export function rightNames(tables: readonly RightsTable[], own: NameOf) {
  const models = tables.map(table => projectModel(table.artifacts))
  const word = (key: string, locale: string) => models.flatMap(model => pickText(model.words.get(key), locale) ?? [])[0]
  const both = (key: string, spare: string) => ({ english: word(key, "en") ?? spare, arabic: word(key, "ar") ?? "" })
  const object = (type: string) => {
    const made = own(type, "")?.object, found = models.flatMap(model => model.objects.filter(item => item.type === type))[0]
    return made ? { english: made, arabic: "" } : { english: found?.plural ?? fieldLabel(local(type)), arabic: word("plural:" + type, "ar") ?? word("objectType:" + type, "ar") ?? "" }
  }
  return (right: Right): Pick<RightChange, "name" | "object" | "arabic"> & { type?: string } => {
    if (right.kind === "show" || right.kind === "share") {
      const places = models.flatMap(model => model.objects.flatMap(item => item.fields.filter(field => field.marking === right.name).map(field => ({ item, field }))))[0]
      if (!places) return { name: fieldLabel(local(right.name)), object: "", arabic: { name: "", object: "" } }
      const { item, field } = places, place = object(item.type)
      return { type: item.type, name: field.label, object: place.english, arabic: { name: word("property:" + item.type + "." + field.key, "ar") ?? "", object: place.arabic } }
    }
    const bindings = right.kind === "act" ? models.flatMap(model => model.actions.filter(action => action.id === right.name))[0]?.bindings ?? [] : []
    const place = object(bindings.some(item => item.objectType === right.type && item.mode !== "pin") ? right.type : (bindings.find(item => item.mode === "produce") ?? bindings.find(item => item.mode === "consume"))?.objectType ?? right.type), made = right.kind === "act" ? own(right.type, right.name)?.name : undefined
    const name = made ? { english: made, arabic: "" } : right.kind === "act" ? both("action:" + right.name, fieldLabel(local(right.name))) : { english: "", arabic: "" }
    return { name: name.english, object: place.english, arabic: { name: name.arabic, object: place.arabic } }
  }
}

export function rightChanges(before: Map<string, Right>, after: Map<string, Right>, names: ReturnType<typeof rightNames>) {
  const told = (right: Right, limit: RightChange["limit"]): RightChange => ({ kind: right.kind, type: right.type, limit, ...names(right) })
  const gains: RightChange[] = [], losses: RightChange[] = []
  for (const [key, right] of after) {
    const old = before.get(key)
    if (!old) gains.push(told(right, right.reach === "all" ? "" : right.reach))
    else if (wide[old.reach] < wide[right.reach]) gains.push(told(right, right.reach === "all" ? "every" : right.reach))
    else if (wide[old.reach] > wide[right.reach]) losses.push(told(right, right.reach === "own" ? "notOwn" : "notAll"))
  }
  for (const [key, right] of before) if (!after.has(key)) losses.push(told(right, ""))
  const unique = (items: RightChange[]) => [...new Map(items.map(item => [JSON.stringify([item.kind, item.limit, item.name, item.object]), item])).values()]
  return { gains: unique(gains), losses: unique(losses) }
}
