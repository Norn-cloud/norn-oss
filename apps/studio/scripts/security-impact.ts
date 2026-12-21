import type { Blueprint } from "../exact/studio-schema.ts"
import { abilities, abilitySummary, conditionSummary, isOverlay, readSecurity, rolesFor, securityCatalogs, separationSummary,
  type Ability, type Condition, type Separation } from "../exact/security-model.ts"

export type SecurityImpact = { lines: string[]; widening: string[]; narrowing: string[] }
type Person = { id: string; name: string }
type Held = { ability: Ability; sets: Condition[][] }

const text = (value: string, limit = 64) => value.replace(/[\x00-\x1f\x7f\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]/g, "").slice(0, limit) || "Unnamed"
const conjunct = (condition: Condition) => condition.field + "=" + condition.equals
const covers = (live: Condition[][], set: Condition[]) => {
  const keys = new Set(set.map(conjunct))
  return live.some(base => base.every(condition => keys.has(conjunct(condition))))
}
const signature = (sets: Condition[][]) => sets.map(set => set.map(conjunct).sort().join("&")).sort().join("|")
const byText = (a: string, b: string) => a < b ? -1 : a > b ? 1 : 0

function heldBy(project: Blueprint) {
  const roles = new Map<string, Map<string, Held>>()
  for (const ability of abilities(project)) {
    const key = ability.kind + "|" + ability.target
    const held = roles.get(ability.role) ?? new Map<string, Held>()
    roles.set(ability.role, held)
    const entry = held.get(key)
    if (!entry) held.set(key, { ability, sets: [ability.when] })
    else {
      if (!entry.sets.some(set => signature([set]) === signature([ability.when]))) entry.sets.push(ability.when)
      if (ability.when.length < entry.ability.when.length) entry.ability = ability
    }
  }
  return roles
}

function roleLabel(project: Blueprint, role: string) {
  return text(project.duties.find(duty => duty.id === role)?.label ?? role)
}

function conditions(project: Blueprint, ability: Ability, sets: Condition[][]) {
  if (sets.some(set => !set.length)) return ""
  const catalog = securityCatalogs(project).find(item => item.namespace === ability.namespace)
  const object = catalog?.actions.find(item => item.id === ability.target)?.object ?? ""
  return "only when " + sets.map(set => conditionSummary(set, catalog, object)).sort(byText).join(" or ")
}

function phrase(project: Blueprint, held: Held, withChecks = true) {
  const { ability } = held
  const role = project.duties.find(duty => duty.id === ability.role)?.label ?? ability.role
  const plain = abilitySummary({ ...ability, when: [], checks: [], member: false }, project)
  let verb = plain.slice(role.length + 1, -1)
  const catalog = securityCatalogs(project).find(item => item.namespace === ability.namespace)
  if (ability.kind === "act" && catalog) verb += " " + catalog.label
  if (ability.kind === "act" && ability.member) verb += " as a member of " + ability.source
  const when = conditions(project, ability, held.sets)
  return text(verb + (when ? " " + when : ""), 240) + " (" + roleLabel(project, ability.role) + ")" +
    (withChecks && ability.checks.length ? ". " + text(ability.checks.join(" "), 240) : "")
}

function people(live: Blueprint, draft: Blueprint, known: Person[]) {
  const names = new Map(known.map(person => [person.id, person.name]))
  const ids = new Set(known.map(person => person.id))
  for (const project of [live, draft]) {
    for (const item of project.assignments) ids.add(item.user)
    for (const group of project.groups ?? []) for (const user of group.members) ids.add(user)
  }
  return [...ids].sort(byText).map(id => ({ id, name: text(names.get(id) || id) }))
}

function compare(live: Blueprint, draft: Blueprint, subject: string, old: Map<string, Held>, next: Map<string, Held>, widen: string[], narrow: string[]) {
  const wide: string[] = [], tight: string[] = []
  for (const [key, entry] of next) {
    const prior = old.get(key)
    if (!prior) { wide.push("Gain · " + subject + " · " + phrase(draft, entry)); continue }
    if (signature(prior.sets) === signature(entry.sets)) continue
    const was = conditions(live, prior.ability, prior.sets) || "always"
    const now = conditions(draft, entry.ability, entry.sets) || "always"
    const change = " · " + phrase(draft, { ability: entry.ability, sets: [[]] }, false) + " · was " + text(was, 160) + ", now " + text(now, 160)
    if (entry.sets.every(set => covers(prior.sets, set))) tight.push("Tighten · " + subject + change)
    else wide.push("Loosen · " + subject + change)
  }
  for (const [key, entry] of old) if (!next.has(key)) tight.push("Lose · " + subject + " · " + phrase(live, entry))
  widen.push(...wide.sort(byText))
  narrow.push(...tight.sort(byText))
}

const gather = (held: Map<string, Map<string, Held>>, roles: readonly string[]) => {
  const out = new Map<string, Held>()
  for (const role of roles) for (const [key, entry] of held.get(role) ?? []) out.set(role + "|" + key, entry)
  return out
}

function roleLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const before = heldBy(live), after = heldBy(draft)
  const roles = [...new Set([...live.duties, ...draft.duties].map(duty => duty.id).concat([...before.keys(), ...after.keys()]))].sort(byText)
  for (const role of roles) {
    const label = draft.duties.some(duty => duty.id === role) ? roleLabel(draft, role) : roleLabel(live, role)
    compare(live, draft, "Role " + label, gather(before, [role]), gather(after, [role]), widen, narrow)
  }
}

function personLines(live: Blueprint, draft: Blueprint, known: Person[], widen: string[], narrow: string[]) {
  const before = heldBy(live), after = heldBy(draft)
  for (const person of people(live, draft, known))
    compare(live, draft, person.name, gather(before, rolesFor(live, person.id)), gather(after, rolesFor(draft, person.id)), widen, narrow)
}

type FieldState = { marking: string; label: string; field: string; namespace: string; object: string }

function marked(project: Blueprint) {
  const out = new Map<string, FieldState>()
  const catalogs = securityCatalogs(project)
  for (const domain of project.domains ?? []) if (!isOverlay(project, domain)) for (const object of domain.objects) {
    const owner = text(catalogs.find(item => item.namespace === domain.namespace)?.label ?? domain.namespace)
    for (const field of object.fields) if (field.marking) out.set(domain.namespace + "/" + object.name + "/" + field.name,
      { marking: field.marking, label: text(object.presentation?.[field.name]?.label ?? field.name), field: field.name, namespace: domain.namespace, object: owner })
    for (const marking of object.markings ?? []) out.set(domain.namespace + "/" + object.name + "/*" + marking,
      { marking, label: "Every " + text(object.title ?? object.name) + " record", field: "*", namespace: domain.namespace, object: owner })
  }
  for (const marking of readSecurity(project).markings) for (const field of marking.spec.fields) {
    const catalog = catalogs.find(item => item.namespace === marking.namespace)
    const object = catalog?.objects.find(item => item.name === field.object)
    const label = object?.fields.find(item => item.name === field.field)?.label ?? field.field
    out.set(marking.namespace + "/" + field.object + "/" + field.field,
      { marking: marking.marking, label: text(label), field: field.field, namespace: marking.namespace, object: text(catalog?.label ?? marking.namespace) })
  }
  return out
}

function grantsOf(project: Blueprint) {
  const out = new Set<string>()
  for (const ability of abilities(project)) out.add(ability.role + "|" + ability.kind + "|" + ability.target)
  return out
}

function visibilityLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const old = marked(live), next = marked(draft)
  const oldGrants = grantsOf(live), nextGrants = grantsOf(draft)
  const roles = [...new Set([...live.duties, ...draft.duties].map(duty => duty.id))].sort(byText)
  const wide: string[] = [], tight: string[] = []
  for (const key of [...new Set([...old.keys(), ...next.keys()])].sort(byText)) {
    const before = old.get(key), after = next.get(key)
    const field = (after ?? before)!
    for (const role of roles) {
      const reads = (grants: Set<string>) => grants.has(role + "|read|" + field.namespace)
      const label = draft.duties.some(duty => duty.id === role) ? roleLabel(draft, role) : roleLabel(live, role)
      const masked = (state: FieldState | undefined, grants: Set<string>) => !!state && !grants.has(role + "|reveal|" + state.marking)
      const shares = (state: FieldState | undefined, grants: Set<string>) => !!state && grants.has(role + "|declassify|" + state.marking)
      const name = field.label + " on " + field.object
      const wasMasked = masked(before, oldGrants), isMasked = masked(after, nextGrants)
      if (reads(oldGrants) || reads(nextGrants)) {
        if (!wasMasked && isMasked) tight.push(name + " becomes masked for " + label)
        if (wasMasked && !isMasked) wide.push(name + " becomes visible to " + label)
      }
      const wasShared = shares(before, oldGrants), isShared = shares(after, nextGrants)
      if (!wasShared && isShared) wide.push(name + " becomes shareable by " + label)
      if (wasShared && !isShared && after) tight.push(name + " is no longer shareable by " + label)
    }
  }
  widen.push(...wide)
  narrow.push(...tight)
}

function separationLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const rules = (project: Blueprint) => {
    const catalogs = securityCatalogs(project)
    return new Map(readSecurity(project).separations.map(rule => [rule.namespace + "/" + rule.id,
      { rule, text: text(separationSummary(rule, catalogs.find(item => item.namespace === rule.namespace)), 240) }]))
  }
  const stricter = (before: Separation, after: Separation) => {
    const a = before.spec, b = after.spec
    if (before.action !== after.action || a.rule !== b.rule) return false
    if (a.rule === "independentActor" && b.rule === "independentActor") return a.binding === b.binding && a.actorFields.every(name => b.actorFields.includes(name))
    if (a.rule === "priorApproval" && b.rule === "priorApproval") return b.approvalActions.every(id => a.approvalActions.includes(id))
    return false
  }
  const old = rules(live), next = rules(draft)
  const wide: string[] = [], tight: string[] = []
  for (const key of [...new Set([...old.keys(), ...next.keys()])].sort(byText)) {
    const before = old.get(key), after = next.get(key)
    if (!after) wide.push("Remove separation · " + before!.text)
    else if (!before) tight.push("Add separation · " + after.text)
    else if (JSON.stringify([before.rule.action, before.rule.spec]) !== JSON.stringify([after.rule.action, after.rule.spec])) {
      const line = " separation · was " + before.text + " Now " + after.text
      if (stricter(before.rule, after.rule)) tight.push("Tighten" + line)
      else wide.push("Relax" + line)
    }
  }
  widen.push(...wide)
  narrow.push(...tight)
}

function outcomeLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const outcomes = (project: Blueprint) => {
    const catalogs = securityCatalogs(project)
    return new Map(readSecurity(project).markings.flatMap(marking => marking.spec.confidentialOutcomes.map(action => [marking.marking + "|" + action,
      text(catalogs.find(item => item.namespace === marking.namespace)?.actions.find(item => item.id === action)?.label ?? action) + " outcomes stay confidential under " + text(marking.spec.label)] as const)))
  }
  const old = outcomes(live), next = outcomes(draft)
  for (const [key, line] of old) if (!next.has(key)) widen.push("No longer · " + line)
  for (const [key, line] of next) if (!old.has(key)) narrow.push("Now · " + line)
}

function recordSeparationLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const duties = (project: Blueprint) => new Map(project.objects.filter(object => object.kind === "records").flatMap(object => [
    ...object.model.steps.filter(step => step.independent).map(step => [object.source + "/step/" + step.key,
      text(object.name) + " · " + text(step.label) + " needs someone other than the person who last acted"] as const),
    ...object.model.rules.filter(rule => rule.kind && rule.kind !== "condition").map(rule => [object.source + "/rule/" + rule.key,
      text(object.name) + " · " + text(rule.label) + " separates " + rule.kind!.replace("different_", "") + " from the person acting"] as const),
  ]))
  const old = duties(live), next = duties(draft)
  for (const [key, line] of old) if (!next.has(key)) widen.push("Remove separation · " + line)
  for (const [key, line] of next) if (!old.has(key)) narrow.push("Add separation · " + line)
}

function bindingLines(live: Blueprint, draft: Blueprint, widen: string[], narrow: string[]) {
  const held = (project: Blueprint) => new Map(project.objects.filter(object => object.kind !== "records").flatMap(object =>
    Object.entries(object.bindings).map(([permission, duty]) => [object.source + "|" + permission + "|" + duty,
      roleLabel(project, duty) + " holds " + text(object.name) + " " + text(permission)] as const)))
  const old = held(live), next = held(draft)
  for (const [key, line] of next) if (!old.has(key)) widen.push("Gain · Role " + line)
  for (const [key, line] of old) if (!next.has(key)) narrow.push("Lose · Role " + line)
}

export function securityImpact(live: Blueprint, draft: Blueprint, known: Person[]): SecurityImpact {
  const widening: string[] = [], narrowing: string[] = []
  roleLines(live, draft, widening, narrowing)
  bindingLines(live, draft, widening, narrowing)
  personLines(live, draft, known, widening, narrowing)
  visibilityLines(live, draft, widening, narrowing)
  separationLines(live, draft, widening, narrowing)
  recordSeparationLines(live, draft, widening, narrowing)
  outcomeLines(live, draft, widening, narrowing)
  const all = [...widening, ...narrowing]
  const lines = all.length > 100 ? [...all.slice(0, 99), all.length - 99 + " more changes"] : all
  return { lines, widening, narrowing }
}
