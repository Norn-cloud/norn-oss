import { isDeepStrictEqual } from "node:util"
import { appIcon } from "../exact/blueprint.ts"
import { fill } from "../exact/area-text.ts"
import type { AccessLine } from "../exact/access-matrix.ts"
import type { Blueprint, DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { accessObjects, roleLabels } from "./studio-access-map.ts"
import { domainImpact } from "./studio-domain-impact.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"
import type { Person } from "./studio-project.ts"

export type Sides = { live: Blueprint; project: Blueprint }
export type Policies = { before: FinancePolicyReader; after: FinancePolicyReader }
type Held = { user: string; duty: string; group: string }
type Right = { role: string; object: string; action: string; roleName: string; objectName: string; actionName: string }

export const accessText = (lines: readonly AccessLine[]) => lines.map(({ text, values }) => fill(text, values))
const words = (value: string) => value.split(/[._-]/).filter(Boolean).join(" ").replace(/^./, first => first.toUpperCase())
const keyed = <T>(items: readonly T[], key: (item: T) => string) => new Map(items.map(item => [key(item), item]))
const beyond = <T>(left: Map<string, T>, right: Map<string, T>) => [...left].flatMap(([key, item]) => right.has(key) ? [] : [item])
const within = (name: string, owner: string) => name + " (" + owner + ")"
const domainName = (domain: DraftDomain) => domain.name || words(domain.namespace)

function held(blueprint: Blueprint) {
  const grants: Held[] = [...blueprint.assignments.map(({ user, duty }) => ({ user, duty, group: "" })),
    ...(blueprint.groups ?? []).flatMap(({ key, members, duties }) => members.flatMap(user => duties.map(duty => ({ user, duty, group: key }))))]
  return keyed(grants, ({ user, duty, group }) => JSON.stringify([user, duty, group]))
}

function policyRights(domain: DraftDomain, rule: DraftDeclaration) {
  const { grants, roles } = rule.spec, read = Array.isArray(roles) ? roles.map(role => [String(role), "read"] as const) : []
  const acts = grants && typeof grants === "object" && !Array.isArray(grants) ? Object.entries(grants).flatMap(([role, list]) => Array.isArray(list) ? list.map(action => [role, String(action)] as const) : []) : []
  return [...read, ...acts].map(([role, action]) => ({ role, action, object: "policy:" + domain.namespace + "." + rule.id, objectName: domainName(domain), actionName: action === "read" ? "View records" : words(action.split(".").at(-1)!) }))
}

function rights(blueprint: Blueprint, readPolicy: FinancePolicyReader, label: (role: string) => string) {
  const list: Right[] = [
    ...accessObjects(blueprint, readPolicy).flatMap(object => object.actions.flatMap(action => [...action.holders.keys()].map(role =>
      ({ role, object: object.source, action: action.id, roleName: label(role), objectName: object.label, actionName: action.label })))),
    ...(blueprint.domains ?? []).flatMap(domain => domain.declarations.filter(item => item.kind === "policy").flatMap(item => policyRights(domain, item)).map(item => ({ ...item, roleName: label(item.role) }))),
  ]
  return keyed(list, item => JSON.stringify([item.role, item.object, item.action]))
}

function labels(blueprint: Blueprint) {
  return keyed((blueprint.domains ?? []).flatMap(domain => [...domain.objects, ...domain.interfaces].flatMap(item => [
    ...(item.markings ?? []).map(label => ({ label, name: within(words(item.name), domainName(domain)), id: domain.namespace + "." + item.name })),
    ...item.fields.flatMap(field => field.marking ? [{ label: field.marking, name: within(words(field.name), words(item.name)), id: domain.namespace + "." + item.name + "." + field.name }] : []),
  ])), item => JSON.stringify([item.id, item.label]))
}

export function accessLines({ live, project }: Sides, people: readonly Person[], actor: string, { before, after }: Policies): AccessLine[] {
  const lines: AccessLine[] = []
  const say = (text: string, values: Record<string, string> = {}, self = false, about: Pick<AccessLine, "who" | "role" | "holders"> = {}) => { lines.push({ text, values, self, ...about }) }
  const oldLabels = roleLabels(live), newLabels = roleLabels(project), names = new Map(people.map(person => [person.id, person.name]))
  const role = (id: string) => {
    const [name = "", ...places] = (newLabels.get(id) ?? oldLabels.get(id) ?? words(id)).split(" · ")
    return places.length ? within(name, places.join(", ")) : name
  }
  const group = (key: string) => (project.groups?.find(item => item.key === key) ?? live.groups?.find(item => item.key === key))?.label ?? key
  const had = held(live), has = held(project)
  const about = (id: string) => ({ role: id, holders: [...new Set([...has.values()].filter(item => item.duty === id).map(item => item.user))] })
  const tell = (item: Held, given: boolean) => {
    const self = item.user === actor, person = names.get(item.user) ?? "Former member"
    const values = { role: role(item.duty), ...(self ? {} : { person }), ...(item.group ? { group: group(item.group) } : {}) }
    say(item.group ? given ? self ? "You are giving yourself {role} through {group}." : "{person} is given {role} through {group}." : self ? "You are taking {role} from yourself through {group}." : "{role} is taken from {person} through {group}."
      : given ? self ? "You are giving yourself {role}." : "{person} is given {role}." : self ? "You are taking {role} from yourself." : "{role} is taken from {person}.", values, self, { who: item.user })
  }
  const given = beyond(has, had), taken = beyond(had, has)
  for (const own of [true, false]) {
    for (const item of given) if ((item.user === actor) === own) tell(item, true)
    for (const item of taken) if ((item.user === actor) === own) tell(item, false)
  }

  const duties = keyed(live.duties, item => item.id), next = keyed(project.duties, item => item.id)
  for (const duty of beyond(next, duties)) say("New role: {role}.", { role: role(duty.id) }, false, about(duty.id))
  for (const duty of beyond(duties, next)) say("Role removed: {role}.", { role: role(duty.id) })
  for (const [id, { label }] of next) { const old = duties.get(id); if (old && old.label !== label) say("Role {name} is now called {title}.", { name: old.label, title: label }) }

  const groups = keyed(live.groups ?? [], item => item.key), nextGroups = keyed(project.groups ?? [], item => item.key)
  for (const item of beyond(nextGroups, groups)) say("New group: {group}.", { group: item.label })
  for (const item of beyond(groups, nextGroups)) say("Group removed: {group}.", { group: item.label })
  for (const [key, item] of new Map([...groups, ...nextGroups])) {
    const old = groups.get(key), now = nextGroups.get(key)
    if (old && now && old.label !== now.label) say("Group {name} is now called {title}.", { name: old.label, title: now.label })
    for (const id of now?.members ?? []) if (!old?.members.includes(id)) say("{person} joins {group}.", { person: names.get(id) ?? "Former member", group: item.label }, false, { who: id })
    for (const id of old?.members ?? []) if (now && !now.members.includes(id)) say("{person} leaves {group}.", { person: names.get(id) ?? "Former member", group: item.label }, false, { who: id })
    for (const id of now?.duties ?? []) if (!old?.duties.includes(id)) say("{group} gives {role}.", { group: item.label, role: role(id) })
    for (const id of old?.duties ?? []) if (now && !now.duties.includes(id)) say("{group} no longer gives {role}.", { group: item.label, role: role(id) })
  }

  for (const object of project.objects) {
    const old = live.objects.find(item => item.source === object.source)
    for (const key of old ? new Set([...Object.keys(old.bindings), ...Object.keys(object.bindings)]) : []) {
      const from = old!.bindings[key], to = object.bindings[key], title = [...object.model.roles, ...old!.model.roles].find(item => item.key === key)?.label ?? words(key)
      if (from !== to) say(to ? "In {name}, {title} is now {role}." : "In {name}, {title} is no longer {role}.", { name: object.name, title, role: role(to ?? from!) })
    }
  }

  const could = rights(live, before, role), can = rights(project, after, role)
  const listed = (items: Right[], text: string) => {
    for (const same of Map.groupBy(items, item => JSON.stringify([item.role, item.object])).values())
      say(text, { role: same[0]!.roleName, name: same[0]!.objectName, details: [...new Set(same.map(item => item.actionName))].join(", ") }, false, about(same[0]!.role))
  }
  listed(beyond(can, could), "{role} can now do this in {name}: {details}")
  listed(beyond(could, can), "{role} can no longer do this in {name}: {details}")

  const domains = keyed(live.domains ?? [], item => item.namespace)
  for (const domain of project.domains ?? []) {
    const old = domains.get(domain.namespace), name = domainName(domain)
    if (old && old.access !== domain.access) say("The access policy of {name} changes from {before} to {after}.", { name, before: old.access, after: domain.access })
    if (old && !isDeepStrictEqual(old.scope, domain.scope)) say("Who shares {name} changes from {before} to {after}.", { name, before: old.scope.map(words).join(", "), after: domain.scope.map(words).join(", ") })
  }
  const ruled = (blueprint: Blueprint) => keyed((blueprint.domains ?? []).flatMap(domain => domain.declarations.filter(item => item.kind === "policy" || item.kind === "marking")
    .map(item => ({ item, name: within(words(item.id), domainName(domain)), id: domain.namespace + " " + item.kind + " " + item.id }))), item => item.id)
  const rules = ruled(live), nextRules = ruled(project)
  const policy = ({ item }: { item: DraftDeclaration }) => item.kind === "policy"
  for (const item of beyond(nextRules, rules)) say(policy(item) ? "New access rule: {name}." : "New protection label: {name}.", { name: item.name })
  for (const item of beyond(rules, nextRules)) say(policy(item) ? "Access rule removed: {name}." : "Protection label removed: {name}.", { name: item.name })
  for (const [id, item] of nextRules) if (rules.has(id) && !isDeepStrictEqual(rules.get(id)!.item, item.item)) say(policy(item) ? "Access rule changed: {name}." : "Protection label changed: {name}.", { name: item.name })
  const marked = labels(live), nextMarked = labels(project)
  for (const item of beyond(nextMarked, marked)) say("{name} is now protected as {label}.", { name: item.name, label: words(item.label) })
  for (const item of beyond(marked, nextMarked)) say("{name} is no longer protected as {label}.", { name: item.name, label: words(item.label) })

  const modules = keyed(live.modules ?? [], item => item.namespace), nextModules = keyed(project.modules ?? [], item => item.namespace)
  const roles = (ids: readonly string[]) => ids.map(role).join(", ")
  for (const item of beyond(nextModules, modules)) say(item.roles.length ? "Installed app added: {name}. It brings these roles: {details}" : "Installed app added: {name}. It brings no roles.", { name: words(item.namespace), ...(item.roles.length ? { details: roles(item.roles) } : {}) })
  for (const item of beyond(modules, nextModules)) say(item.roles.length ? "Installed app removed: {name}. Its roles go with it: {details}" : "Installed app removed: {name}.", { name: words(item.namespace), ...(item.roles.length ? { details: roles(item.roles) } : {}) })
  for (const [id, item] of nextModules) {
    const old = modules.get(id), name = words(id)
    if (!old || isDeepStrictEqual(old, item)) continue
    say("Installed app {name} is a different version. What its roles may do can differ.", { name })
    const more = item.roles.filter(role => !old.roles.includes(role)), fewer = old.roles.filter(role => !item.roles.includes(role))
    if (more.length) say("The new version of {name} brings these roles: {details}", { name, details: roles(more) })
    if (fewer.length) say("The new version of {name} no longer has these roles: {details}", { name, details: roles(fewer) })
  }
  return lines
}

type Plain = { [key: string]: unknown }
export type Unit = { path: string; name: string; undo: () => Blueprint; alone: () => Blueprint }
const identities = ["id", "key", "namespace", "source", "object", "user", "duty", "owner", "effectiveFrom"]
const plain = (value: unknown): value is Plain => typeof value === "object" && value !== null && !Array.isArray(value)
const identity = (item: Plain) => {
  const own = identities.filter(key => typeof item[key] === "string"), used = own.length ? own : typeof item.name === "string" ? ["name"] : []
  return used.length ? JSON.stringify([...used, ...("spec" in item ? ["kind"] : [])].map(key => item[key])) : ""
}
const titled = (item: Plain) => [item.label, item.title, item.name, item.key, item.id, item.namespace].find((value): value is string => typeof value === "string" && value !== "") ?? ""
const indexed = (items: readonly unknown[]) => {
  const found = new Map<string, Plain>()
  for (const item of items) {
    const key = plain(item) ? identity(item) : ""
    if (!key || found.has(key)) return undefined
    found.set(key, item as Plain)
  }
  return found
}
const opaque = new Set(["sourceRules[]", "assignments[]", "modules[]"])

export function changedUnits({ live, project }: Sides): Unit[] {
  const units: Unit[] = []
  type Put = (value: unknown) => Blueprint
  const leaf = (path: string, trail: string[], before: unknown, after: unknown, back: Put, on: Put) =>
    units.push({ path, name: trail.filter(Boolean).join(" · "), undo: () => back(before), alone: () => on(after) })
  function walk(path: string, trail: string[], before: unknown, after: unknown, back: Put, on: Put): void {
    if (isDeepStrictEqual(before, after)) return
    if (plain(before) && plain(after) && !opaque.has(path)) {
      for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
        const place = (target: Plain, put: Put): Put => value => {
          const { [key]: _, ...rest } = target
          return put(value === undefined ? rest : { ...target, [key]: value })
        }
        const list = Array.isArray(before[key] ?? after[key])
        walk(path ? path + "." + key : key, [...trail, words(key.replace(/[A-Z]/g, " $&").toLowerCase())], list ? before[key] ?? [] : before[key], list ? after[key] ?? [] : after[key], place(after, back), place(before, on))
      }
      return
    }
    const old = Array.isArray(before) && indexed(before), next = Array.isArray(after) && indexed(after)
    if (!old || !next || !(old.size + next.size)) { leaf(path, trail, before, after, back, on); return }
    const was = before as unknown[], now = after as unknown[], within = path + "[]"
    for (const [key, item] of next) {
      const prior = old.get(key), at = now.indexOf(item), name = [...trail.slice(0, -1), titled(item) || trail.at(-1)!]
      if (!prior) units.push({ path: within, name: name.join(" · "), undo: () => back(now.toSpliced(at, 1)), alone: () => on([...was, item]) })
      else walk(within, name, prior, item, value => back(now.with(at, value)), value => on(was.with(was.indexOf(prior), value)))
    }
    for (const [key, item] of old) if (!next.has(key)) units.push({ path: within, name: [...trail.slice(0, -1), titled(item) || trail.at(-1)!].join(" · "), undo: () => back([...now, item]), alone: () => on(was.filter(other => other !== item)) })
    const kept = [...next.keys()].filter(key => old.has(key)), order = [...old.keys()].filter(key => next.has(key))
    if (!isDeepStrictEqual(kept, order)) units.push({ path: path + " order", name: [...trail.slice(0, -1), "Order of " + trail.at(-1)!.toLowerCase()].join(" · "),
      undo: () => back([...order.map(key => next.get(key)!), ...[...next].filter(([key]) => !old.has(key)).map(([, item]) => item)]),
      alone: () => on([...kept.map(key => old.get(key)!), ...[...old].filter(([key]) => !next.has(key)).map(([, item]) => item)]) })
  }
  walk("", [], live, project, value => value as Blueprint, value => value as Blueprint)
  return units
}

export function otherChanges(sides: Sides, told: (sides: Sides) => unknown): Unit[] {
  const { live } = sides, units = changedUnits(sides)
  const text = (sides: Sides) => { try { return JSON.stringify(told(sides)) } catch { return undefined } }
  const silent = JSON.stringify(told({ live, project: live })), whole = JSON.stringify(told(sides))
  return units.filter(({ alone, undo }) => {
    const only = text({ live, project: alone() })
    if (only !== undefined && only !== silent) return false
    const without = text({ live, project: undo() })
    return without === undefined || without === whole
  })
}

export type ReleaseChanges = { access: AccessLine[]; unknown: string[] }

function once(read: FinancePolicyReader): FinancePolicyReader {
  const known = new WeakMap<Parameters<FinancePolicyReader>[0], ReturnType<FinancePolicyReader>>()
  return object => {
    const policy = known.get(object) ?? read(object)
    known.set(object, policy)
    return policy
  }
}

const settled = (blueprint: Blueprint): Blueprint => ({ ...blueprint, apps: blueprint.apps.map(({ titleField, summaryField, icon, ...app }) => ({
  ...app, ...(titleField ? { titleField } : {}), ...(summaryField ? { summaryField } : {}), ...(icon && icon !== appIcon({ kind: blueprint.objects.find(object => object.source === app.source)?.kind ?? "records" }) ? { icon } : {}),
})) })

export function releaseChanges(given: Sides, people: readonly Person[], actor: string, policies: Policies, listed: (sides: Sides) => unknown): ReleaseChanges {
  const sides = { live: settled(given.live), project: settled(given.project) }
  const read = { before: once(policies.before), after: once(policies.after) }, same = isDeepStrictEqual(sides.live.sourceRules ?? [], sides.project.sourceRules ?? [])
  const plain = ({ sourceRules, ...rest }: Blueprint): Blueprint => same || !sourceRules ? rest : { ...rest, sourceRules }
  const told = ({ live, project }: Sides) => {
    const each = { live: plain(live), project: plain(project) }, { changes, removals } = domainImpact(each.live, each.project)
    return [accessLines(each, people, "", read), changes, removals, listed(each)]
  }
  return { access: accessLines(sides, people, actor, read), unknown: [...new Set(otherChanges(sides, told).map(unit => unit.name))] }
}
