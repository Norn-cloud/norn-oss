import { join } from "node:path"
import type * as AST from "effect/SchemaAST"
import { readFileSync } from "node:fs"
import { BlueprintSchema, type Blueprint } from "../exact/studio-schema.ts"
import { isDeepStrictEqual } from "node:util"
import { fill } from "../exact/area-text.ts"
import { appIcon } from "../exact/blueprint.ts"
import { reviewStory, type ReleaseStory, type RightChange } from "../exact/release-review.ts"
import { messages } from "./exact-strings.ts"
import { sampleStudio } from "../test/studio-walk.ts"
import { createFinancePolicyReader } from "./studio-finance.ts"
import { accessText, changedUnits, releaseChanges, type ReleaseChanges, type Sides } from "./studio-release-changes.ts"
import { readSourceRules, rowTest } from "./source-rules.ts"
import { listedChanges, releaseStory } from "./studio-release-story.ts"
import { nothingOpen, sealedGroups, sealedStory } from "./studio-closed.ts"
import { releaseGroup } from "./studio-impact-view.ts"
import { impact } from "./studio-compile.ts"

type Plain = Record<string, any>
type Put = (value: unknown) => Blueprint
type Change = { path: string; project: Blueprint }
const none = (rule: string, found: readonly string[]) => { if (found.length) throw Error(rule + "\n" + found.join("\n")) }
const open = (ast: AST.AST): AST.AST => ast._tag === "Suspend" ? open(ast.thunk()) : ast
const choices = (ast: AST.AST): AST.AST[] => { const own = open(ast); return own._tag === "Union" ? own.types.flatMap(choices) : [own] }
const present = (ast: AST.AST) => choices(ast).filter(item => item._tag !== "Undefined")

function made(ast: AST.AST, depth = 0): unknown {
  const own = present(ast)[0]!
  if (own._tag === "Objects") return Object.fromEntries([...own.propertySignatures.map(item => [String(item.name), made(item.type, depth + 1)]), ...(own.indexSignatures.length ? [["extra", made(own.indexSignatures[0]!.type, depth + 1)]] : [])])
  if (own._tag === "Arrays") return own.rest[0] && depth < 9 ? [made(own.rest[0], depth + 1)] : []
  if (own._tag === "Literal") return own.literal
  return own._tag === "Boolean" ? true : own._tag === "Number" ? 1 : own._tag === "String" ? "extra" : {}
}
const fits = (ast: AST.AST, value: unknown) => {
  const own = open(ast)
  if (own._tag === "Literal") return own.literal === value
  if (own._tag === "Objects") return typeof value === "object" && value !== null && !Array.isArray(value) && own.propertySignatures.every(({ name, type }) => {
    const literal = open(type)
    return literal._tag !== "Literal" || (value as Plain)[String(name)] === literal.literal
  })
  return own._tag === "Arrays" ? Array.isArray(value) : own._tag.toLowerCase() === typeof value
}
const seen = new Set<string>()
const recursive = /\.(?:type|spec|sampleCsv)$/

function* changes(ast: AST.AST, value: unknown, path: string, put: Put): Generator<Change> {
  if (seen.has(path)) return
  seen.add(path)
  const all = present(ast), own = all.find(item => fits(item, value)) ?? all[0]!
  if (recursive.test(path)) { yield { path, project: put(path.endsWith(".type") ? { kind: "text", maxBytes: 77 } : path.endsWith(".spec") ? { ...value as Plain, extra: "x" } : "a,b\n1,2") }; return }
  if (own._tag === "Objects") {
    const held = value as Plain
    for (const { name, type } of own.propertySignatures) {
      const key = String(name), within = path ? path + "." + key : key, now = held[key]
      if (now === undefined) yield { path: within + " (new)", project: put({ ...held, [key]: made(type) }) }
      yield* changes(type, now ?? made(type), within, next => put({ ...held, [key]: next }))
    }
    if (own.indexSignatures.length) yield { path: path + ".*", project: put({ ...held, [Object.keys(held)[0] ?? "extra"]: made(own.indexSignatures[0]!.type) }) }
  } else if (own._tag === "Arrays") {
    const held = value as unknown[], item = own.rest[0]
    if (!item) return
    yield { path: path + "[] (new)", project: put([...held, made(item)]) }
    if (held.length) yield { path: path + "[] (gone)", project: put(held.slice(1)) }
    if (held.length > 1) yield { path: path + " order", project: put(held.toReversed()) }
    const full = held.toSorted((left, right) => JSON.stringify(right).length - JSON.stringify(left).length)[0]
    yield* changes(item, full ?? made(item), path + "[]", next => put(full === undefined ? [...held, next] : held.with(held.indexOf(full), next)))
  } else if (own._tag === "Literal") {
    const other = all.find(option => option._tag === "Literal" && option.literal !== value)
    if (other) yield { path, project: put((other as AST.Literal).literal) }
  } else yield { path, project: put(own._tag === "Boolean" ? !value : own._tag === "Number" ? Number(value) + 1 : value + " two") }
}

function repaired(project: Blueprint, live: Blueprint): Blueprint {
  const next = structuredClone(project), duty = live.duties[0]!.id
  for (const object of next.objects) if (!live.objects.some(item => item.source === object.source) && object.source === "extra") object.kind = "records"
  for (const app of next.apps) if (app.source === "extra") app.source = live.objects.find(item => item.kind === "records")!.source
  for (const rule of next.sourceRules ?? []) for (const test of [rule, rule.source, rule.next, rule.before].flatMap(item => item?.conditions ?? [])) Object.assign(test, { field: test.field.replaceAll(" ", "_"), value: test.value.replaceAll(" ", "_") })
  for (const object of next.objects) {
    const keys = object.model.roles.map(role => role.key)
    for (const key of keys) object.bindings[key] ??= duty
    for (const step of object.model.steps) if (!keys.includes(step.role)) step.role = keys.find(key => key !== step.role && key !== live.objects.find(item => item.source === object.source)?.model.steps.find(item => item.key === step.key)?.role) ?? keys[0]!
    for (const holder of [...object.model.steps, ...object.model.rules]) for (const test of holder.when ?? []) Object.assign(test, { field: test.field.replaceAll(" ", "_"), value: test.value.replaceAll(" ", "_") })
  }
  for (const app of next.apps) {
    const object = next.objects.find(item => item.source === app.source), roles = object?.model.roles.map(role => role.key) ?? []
    for (const page of app.surfaces ?? []) if (page.role && !roles.includes(page.role)) page.role = page.role.includes("two") ? "" : roles[0] ?? ""
    if (app.feed && !next.apps.some(item => item.id === app.feed!.app)) app.feed.app = next.apps.filter(item => item !== app).at(app.feed.app.includes("two") ? 0 : -1)!.id
    for (const step of app.pipeline?.steps ?? []) for (const test of step.when ?? []) Object.assign(test, { field: test.field.replaceAll(" ", "_"), value: test.value.replaceAll(" ", "_") })
  }
  return next
}

const full = (live: Blueprint): Blueprint => {
  const next = structuredClone(live), object = next.objects.find(item => item.kind === "records" && item.model.steps.length)!, app = next.apps.find(item => item.source === object.source)!
  for (const item of next.objects) if (item.kind === "records" && item.model.fields.length) for (const rule of item.model.rules) rule.conditions = [{ field: item.model.fields[0]!.key, operator: "present", value: "" }]
  object.model.steps[0]!.when = [{ field: object.model.fields[0]!.key, operator: "eq", value: "7" }]
  const page = next.apps.find(item => item.pipeline)!
  page.surfaces = [{ id: "second-page", title: "Second page", space: "Desk", accent: "amber", icon: "list", size: 5, role: "", view: "", titleField: "", summaryField: "", blocks: ["first"] }]
  app.feed = { app: page.id, view: "", columns: [{ column: "Name", field: "reference" }], inbox: false }
  return repaired(next, next)
}

const access = /^(?:(?:assignments|groups|duties|modules)(?! order)|domains\[\]\.(?:access|scope|readerRoles)|objects\[\]\.bindings|.*\.(?:markings?\b|roles\[\] \((?:new|gone)|(?:create|edit)$|steps\[\]\.role$))/
const generic = / order$|^sourceRules\[\](?:$|\.(?:object|source|next|before|by|at))/
const kept = new Set(["objects[] (gone)", "objects[].source", "objects[].kind", "apps[].source", "objects[].bindings.*"])
const studio = await sampleStudio()
try {
  const policy = createFinancePolicyReader(join(import.meta.dir, "../exact")), people = [{ id: "alex", name: "Alex" }, { id: "kim", name: "Kim" }]
  const source = readFileSync(join(import.meta.dir, "../packs/app-receivables/src/receivables.norn.ts"), "utf8"), modules = [{ path: "receivables.norn.ts", source }]
  const ruled = readSourceRules(modules).find(object => object.rows.some(row => row.parts.length))!, row = ruled.rows.find(item => item.parts.length)!, test = rowTest(row)
  const live = full(studio.project())
  live.sourceRules = [{ object: ruled.id, key: row.key, label: row.label, ...test, off: true, by: "alex", at: "2026-01-01T00:00:00.000Z" }]
  live.modules = [{ namespace: "stock_room", digest: "a".repeat(64), roles: ["stock_clerk"], objects: [] }]
  const compare = (sides: Sides) => releaseChanges(sides, people, "alex", { before: policy, after: policy }, each => listedChanges(each, modules))
  const found = new Map<string, { silent: string[]; told: number; refused: string[]; quiet: boolean }>()
  for (const { path, project: raw } of changes(BlueprintSchema.ast, live, "", value => value as Blueprint)) {
    const project = repaired(raw, live), sides = { live, project }, key = path.replace(/ \(new\)$/, "")
    if (!changedUnits(sides).length) continue
    const entry = found.get(key) ?? { silent: [], told: 0, refused: [], quiet: true }
    found.set(key, entry)
    let result: ReleaseChanges
    try { result = compare(sides) } catch (error) { entry.refused.push((error as Error).message); continue }
    if (result.access.length) entry.quiet = false
    if (result.unknown.length) entry.silent.push(...result.unknown)
    else entry.told++
  }
  const list = [...found]
  none("A kind of change has no text on the review page.", list.flatMap(([path, item]) => !item.told && item.silent.length && !generic.test(path) ? [path + ": " + item.silent.join(", ")] : []))
  none("A kind of change could not be compared.", list.flatMap(([path, item]) => !item.told && !item.silent.length && !kept.has(path) ? [path + ": " + item.refused.join(", ")] : []))
  none("A change to who may do what is missing from Access.", list.flatMap(([path, item]) => access.test(path) && item.quiet && !kept.has(path) ? [path] : []))
  const sentences = [...readFileSync(join(import.meta.dir, "studio-release-changes.ts"), "utf8").matchAll(/"([^"\n]*\{[a-z]+\}[^"\n]*)"/g)].map(match => match[1]!)
  none("A sentence about access has no Arabic.", sentences.filter(text => !Object.hasOwn(messages, text)))
  if (found.size < 300 || sentences.length < 35) throw Error("Only " + found.size + " kinds of change and " + sentences.length + " sentences were reached.")

  const roles = [...live.duties.map(duty => duty.id), "stock_clerk"].filter(duty => !live.assignments.some(grant => grant.duty === duty && people.some(person => person.id === grant.user)))
  const named = (id: string) => live.duties.find(duty => duty.id === id)?.label ?? "Stock clerk"
  const lines = (project: Blueprint) => accessText(compare({ live, project }).access)
  none("A role given or taken is not named on the review page.", [...new Set([...roles.slice(0, 3), "stock_clerk"])].flatMap(duty => {
    const given = lines({ ...live, assignments: [...live.assignments, { user: "alex", duty }, { user: "kim", duty }] })
    const swapped = lines({ ...live, assignments: [...live.assignments.slice(1), { user: "alex", duty }] })
    const says = (list: string[], start: string) => list.some(line => line.startsWith(start) && line.includes(named(duty)))
    return says(given, "You are giving yourself ") && says(given, "Kim is given ") && says(swapped, "You are giving yourself ") && swapped.some(line => /^(?:You are taking |.* is taken from )/.test(line)) ? [] : [duty]
  }))
  const quiet = "Nobody gains or loses access.", base: ReleaseStory = { access: [], unknown: [], failed: false, released: false, checked: true, rules: [], changes: [], effects: [], gains: [], losses: [], findings: [], pages: [], unsure: [], concerns: [], differs: [], closed: [] }
  const page = (story: Partial<ReleaseStory>) => { const { others, parts } = reviewStory("en", { ...base, ...story }); return [...others, ...parts.flatMap(part => part.lines)].map(line => line.text) }
  none("The review page hides an access change, an unknown change or a failed comparison.", [
    ...(page({}).includes(quiet) ? [] : ["nothing changed"]),
    ...([{ access: compare({ live, project: { ...live, assignments: [] } }).access }, { unknown: Array.from({ length: 40 }, (_, at) => "Part " + at) }, { failed: true }, { pages: [{ id: "kim", person: "Kim", self: false, gains: [], losses: ["Orders"], arabic: {}, rights: { gains: [], losses: [] } }] }, { unsure: [{ kind: "role", role: "Clerk" }] }] as Partial<ReleaseStory>[])
      .flatMap((story, at) => page(story).includes(quiet) || page(story).length < (story.access ?? story.unknown ?? [1]).length ? ["case " + at] : []),
  ])
  const saved = { ...live, apps: live.apps.map(app => app.icon || app.titleField || app.summaryField ? app : { ...app, titleField: "", summaryField: "", icon: appIcon({ kind: live.objects.find(object => object.source === app.source)?.kind ?? "records" }) }) }
  none("Saving a page without a change is listed as a change.", isDeepStrictEqual(saved, live) ? ["no app to try"] : [...compare({ live, project: saved }).unknown, ...compare({ live: saved, project: live }).unknown])
  const right = (name: string, object = "Orders"): RightChange => ({ kind: "act", type: "", limit: "", name, object, arabic: { name: "", object: "" } }), many = Array.from({ length: 9 }, (_, at) => right("Step " + at))
  const swapped = compare({ live, project: { ...live, assignments: [...live.assignments.slice(1), { user: "kim", duty: "stock_clerk" }] } }).access
  none("The review page drops a role or a right.", ([[], [right("Approve")], many] as const).flatMap(gains => ([[], [right("Reject", "Payouts")], many] as const).flatMap(losses => {
    const change = (id: string) => ({ id, person: id, self: false, gains: [], losses: [], arabic: {}, rights: { gains: [...gains], losses: [...losses] } })
    const shown = reviewStory("en", { ...base, access: swapped, pages: people.map(person => change(person.id)) }).parts.flatMap(part => part.lines).map(line => line.text + " " + line.names).join("\n").replace(/[\u2066-\u2069\u200f]/g, "")
    return [...swapped.filter(item => item.who).map(item => fill(item.text, item.values)), ...[...gains, ...losses].map(item => item.name)].filter(text => !shown.includes(text))
  })))
  const shut = nothingOpen(["receivables"]), unlocked = nothingOpen([])
  const limits = row.parts.map(part => ruled.fields.find(field => field.key === part.field)!.label), secrets = [row.label, "Private wording", "الصياغة الخاصة", ...limits]
  const edits: NonNullable<Blueprint["sourceRules"]>[] = [[], [{ ...live.sourceRules[0]!, off: false }], [{ ...live.sourceRules[0]!, label: "Private wording", arabic: "الصياغة الخاصة" }]]
  none("The review page tells someone about a rule on records their roles don’t open.", edits.flatMap(sourceRules => [live, { ...live, sourceRules }]).flatMap((one, at, all) => {
    const sides = { live: at % 2 ? live : all[at + 1]!, project: one }
    const given = { ...compare(sides), gains: [], losses: [], concerns: [] }, told = releaseStory(sides.live, sides.project, modules, given), groups = [releaseGroup("Changes", impact(sides.live, sides.project, modules, Infinity))]
    const sealed = sealedStory(told, shut), open = sealedStory(told, unlocked), shown = JSON.stringify([sealed, sealedGroups(groups, sides, modules, shut), reviewStory("en", sealed), reviewStory("ar", sealed)])
    if (!told.rules.length) return ["case " + at + " changes no rule"]
    return [...secrets.filter(text => shown.includes(text)).map(text => "case " + at + " shows " + text), ...(sealed.closed.length === 1 && reviewStory("en", sealed).parts.some(part => part.lines.some(line => line.text.includes(ruled.label))) ? [] : ["case " + at + " says nothing"]),
      ...(open.rules.length === told.rules.length && !open.closed.length ? [] : ["case " + at + " hides an open rule"])]
  }))
  console.log("The review page names every change: " + found.size + " kinds of change, " + sentences.length + " sentences about access.")
} finally { studio.close() }
