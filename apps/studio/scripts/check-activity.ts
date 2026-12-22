import { activityView, foldTitle, keepFeed, readKey, type ActivityFeed, type ActivityLook, type ActivityRow } from "../exact/activity.ts"
import { memberModel, missingDuties, projectModel } from "../exact/generated-model.ts"

function assert(value: unknown, message: string, seen?: unknown): asserts value {
  if (!value) throw Error(message + (seen === undefined ? "" : " " + JSON.stringify(seen)))
}

let seed = 20261222, named = 0, duties = 0
const next = (limit: number) => { seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x9e3779b9 | 0; return (seed >>> 0) % limit }
const one = <T>(items: readonly T[]): T => items[next(items.length)]!
const day = 86_400_000, start = 100 * day
const people = ["Kim", "Sam", "Mona"], steps = ["opened shift", "counted till", "Changed", "2 actions"]
const kinds = ["changed", "created", "refused"], groups = ["", "till/T-1", "till/T-2"]

function row(place: number): ActivityRow {
  const hidden = next(5) === 0, by = hidden ? "" : one(people), at = start + next(3 * day)
  return { id: "row-" + place, kind: hidden ? "changed" : one(kinds), title: "Row " + place, note: "", at: hidden ? -1 : at, date: hidden ? new Date(at).toISOString().slice(0, 10) : "",
    step: hidden ? "Changed" : one(steps), group: hidden ? one(groups.slice(1)) : one(groups), icon: "document", tone: "neutral", by, action: "", initials: by.slice(0, 1), doubt: "", time: "", partial: hidden, reason: "", needs: "", count: 1 }
}

function feedOf(rows: ActivityRow[]): ActivityFeed {
  const dayOf = (item: ActivityRow) => item.date || new Date(item.at).toISOString().slice(0, 10)
  const days = [...new Set(rows.map(dayOf))].sort().reverse().map(id => ({ id, near: "", label: id, rows: rows.filter(item => dayOf(item) === id) }))
  return { state: "ready", days, about: new Map(), stages: [], more: false, stopped: "", type: "", whole: true, refusals: true, from: start, to: start + 3 * day, objects: [], actions: [], people: [] }
}

const look: ActivityLook = { open: [], top: 0, from: 0, to: 0, sure: true, grouped: true, view: "list", by: "", find: "", locale: "en" }

for (let round = 0; round < 600; round++) {
  const rows = Array.from({ length: 1 + next(30) }, (_, place) => row(place)), feed = feedOf(rows), all = activityView(feed, look)
  assert(all.count === rows.length && keepFeed(feed).count === rows.length, "every loaded row is counted once", rows)
  assert(all.strip.bars.reduce((sum, bar) => sum + bar.count, 0) === rows.length, "the strip counts every row", rows)
  assert(all.strip.bars.reduce((sum, bar) => sum + bar.refused, 0) === rows.filter(item => item.kind === "refused").length, "the strip counts every refusal", rows)
  const from = start + next(day), to = from + 1 + next(2 * day), part = activityView(feed, { ...look, from, to })
  const inside = rows.filter(item => item.date ? Date.parse(item.date) >= from && Date.parse(item.date) + day <= to : item.at >= from && item.at < to)
  assert(part.days.flatMap(item => item.rows.map(kept => kept.id)).sort().join() === inside.map(item => item.id).sort().join(), "a chosen period shows exactly its own rows", { from, to })
  assert(JSON.stringify(part.strip) === JSON.stringify(all.strip), "choosing a period leaves the strip alone")
  if (rows.some(item => item.date)) assert(!all.line.rows.some(item => item.kind === "quiet"), "a time is never called quiet while a change has no exact time", rows)
}

for (let round = 0; round < 5000; round++) {
  const run = Array.from({ length: 2 + next(5) }, (_, place) => ({ ...row(place), group: "till/T-1" })), locale = one(["en", "ar"]), title = foldTitle(run, locale)
  assert(title.includes("T-1"), "a joined row names its record", run)
  if (locale === "ar" && title.startsWith("\u2068")) assert([...title.matchAll(/\u2068[^\u2068\u2069]+\u2069/g)].length === title.split("\u2068").length - 1, "a record and each person keep their own place in Arabic", { title, run })
  assert(people.every(name => !title.includes(name) || run.some(item => item.by === name)), "a joined row names only people who took part", run)
  assert(!run.at(-1)!.by || title.includes(run.at(-1)!.by), "a joined row names who came first", run)
  if (run.some(item => !item.by)) assert(!people.some(name => title.startsWith(name)), "a hidden change is never given to a person", { title, run })
}

for (let round = 0; round < 4000; round++) {
  const digits = () => Array.from({ length: 1 + next(17) }, () => next(10)).join(""), key = "c" + digits() + "-" + digits(), read = readKey(key)
  assert(!read || read.kind === "change" && Number.isSafeInteger(read.at) && Number.isSafeInteger(read.commit) && Number.isFinite(new Date(read.at).getTime()), "an address never gives an unusable place", key)
}

const extension = (value: object) => ({ extensions: { "norn.v2/1.0.0": value } }), text = { kind: "text", maxBytes: 64 }
const roles = ["clerk", "lead", "auditor"], objects = ["Order", "Voucher", "Shipment"], acts = ["approve", "close", "issue"]
const some = <T>(items: readonly T[]) => items.filter(() => next(2) === 0)

for (let round = 0; round < 300; round++) {
  const grants = acts.map(act => ({ id: "shop." + act, on: "shop." + one(objects), to: some(roles) })), readers = objects.map(name => ({ type: "shop." + name, to: some(roles) }))
  const artifacts = [
    ...objects.map(name => ({ kind: "entity", artifactId: "shop." + name + ".entity", payload: extension({ object: { name: "shop." + name, properties: { code: { type: text } }, unique: [["code"]] } }) })),
    ...grants.map(({ id, on }) => ({ kind: "action", artifactId: id + ".action", payload: { actionId: id, ...extension({ action: { access: id, contract: { actionId: id, bindings: [{ mode: "pin", name: "item", objectType: on }] }, inputSchema: {} }, refusals: [] }) } })),
    ...grants.map(({ id, to }) => ({ kind: "policy", artifactId: id + ".policy", payload: { policyId: id, ...extension({ access: { policyId: id, roles: to, grants: {}, reveal: {} } }), rules: [] } })),
    ...readers.map(({ type, to }) => ({ kind: "policy", artifactId: type + ".read", payload: { policyId: type + ".read", rules: to.length ? [{ actions: ["norn.read"], resourceType: type, allOf: [{ role: { anyOf: to } }] }] : [] } })),
  ]
  const held = some(roles), model = memberModel(artifacts, held, "r1"), seen = new Set(model.objects.map(item => item.type))
  for (const { id } of grants) {
    const needed = projectModel(artifacts).actions.find(item => item.id === id)?.roles ?? [], missing = missingDuties(artifacts, id, held)
    assert(needed.some(role => held.includes(role)) ? !missing.length : missing.join() === needed.join(), "only a person who holds none of an action's duties is missing one", { id, needed, held, missing })
  }
  assert(model.named.every(item => item.objects.length > 0 && item.objects.every(type => seen.has(type))), "an action is named only on records the reader can open", { named: model.named, seen: [...seen] })
  named += model.named.length
  duties += grants.filter(({ id }) => missingDuties(artifacts, id, held).length).length
}
assert(named > 100 && duties > 100, "the samples reach named actions and missing duties", { named, duties })
console.log("Activity checks passed for counts, periods, joined rows, addresses, named actions and duties.")
