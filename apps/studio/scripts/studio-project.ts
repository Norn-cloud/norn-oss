import type { AppDesign, Assignment, Blueprint, Group } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { adapters } from "../exact/operations.ts"
import { checkFeeds } from "./studio-feeds.ts"
import { checkSurfaces } from "./studio-surfaces.ts"
import { checkTemplateRules } from "./studio-template-limits.ts"
import { checkModel, starterModel } from "./model-source.ts"
import { checkViews } from "../exact/record-views.ts"
import { checkVocabulary } from "./studio-vocabulary.ts"
import { checkBlocks } from "../exact/record-blocks.ts"
import { checkPipeline, defaultPipeline } from "../exact/pipeline.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { workQueue } from "../exact/work-pages.ts"
import type { StudioSession } from "./studio-session.ts"

export type StudioAccess = {
  members: string[]
  authors: string[]
  publishers: string[]
  managers: string[]
}
export type Person = { id: string; name: string }
export type Editor = { id: string; publish: boolean; assign: boolean }
export type Installation = { blueprint: Blueprint; pages: WorkPage[] }
export type LiveVersion = Installation & {
  revision: number
  digest: string
  nativeVersion: number
  receipt: string
  author: string
  at: string
}

export const appIcons = ["list","chart","layers","timer","bookmark","activity","checkmark","adjust","link"]
export const blank = (): Blueprint => ({ apps:[], assignments:[], groups:[] })
export const initial = (): LiveVersion => ({
  revision:0, digest:"", nativeVersion:1, receipt:"", author:"", at:"", blueprint:blank(), pages:[],
})

export function studioMembers(access: StudioAccess, people: Person[]) {
  const members = people.filter(p => access.members?.includes(p.id))
  for (const [ids, allowed] of [[access.members,people.map(p => p.id)], [access.authors,access.members],
    [access.publishers,access.authors], [access.managers,access.authors]] as const) {
    if (!Array.isArray(ids) || !ids.length || ids.length !== new Set(ids).size || ids.some(id => !allowed.includes(id)))
      throw Error("Set up Studio with distinct enrolled people and scoped editing, publishing and access permissions.")
  }
  if (!access.publishers.some(id => access.managers.includes(id)))
    throw Error("A publisher must be able to review access when installing the first app.")
  return members.map(({id,name}) => ({id,name}))
}

export function asEditor(access: StudioAccess, session: StudioSession): Editor | null {
  const id = session.user.id
  if (!access.authors.includes(id)) return null
  return { id, publish:access.publishers.includes(id), assign:access.managers.includes(id) }
}

export function pack(id: string) {
  const adapter = adapters.find(a => a.id === id)
  if (!adapter) throw Error("Choose an installed definition.")
  return adapter
}

export function rolesOf(app: AppDesign) {
  if (app.kind === "records") return app.model.roles.map(r => ({key:r.key,label:r.label}))
  return pack(app.kind).roles.map(key => ({ key, label:key[0]!.toUpperCase() + key.slice(1) }))
}

export function namespaceOf(app: AppDesign) {
  return app.kind === "records" ? modelNamespace(app.id) : pack(app.kind).namespace
}

export function effectiveAssignments(blueprint: Blueprint): Assignment[] {
  const found = new Set<string>()
  const result: Assignment[] = []
  const add = (assignment: Assignment) => {
    const key = JSON.stringify([assignment.app,assignment.user,assignment.role])
    if (!found.has(key)) {
      found.add(key)
      result.push(assignment)
    }
  }
  for (const assignment of blueprint.assignments) add(assignment)
  for (const group of blueprint.groups ?? []) for (const user of group.members) for (const duty of group.duties)
    add({app:duty.app,user,role:duty.role})
  return result
}

export function assignedRoles(blueprint: Blueprint, user: string) {
  const apps = new Map(blueprint.apps.map(a => [a.id,a]))
  return [...new Set(effectiveAssignments(blueprint).filter(grant => grant.user === user)
    .map(g => apps.get(g.app)?.kind === "records" ? modelRole(g.app,g.role) : g.role))].sort()
}

export function assignedApps(install: Installation, user: string) {
  const grants = effectiveAssignments(install.blueprint).filter(g => g.user === user)
  const granted = new Set(grants.map(g => g.app))
  const designs: Omit<AppDesign,"scenario" | "sampleCsv" | "vocabulary" | "examples">[] = install.blueprint.apps.filter(app => granted.has(app.id)).map(({scenario: _, sampleCsv: __, vocabulary: ___, examples: _tests, surfaces, feed, ...app}) => {
    const canCreate = app.model.roles.some(r=>r.create && grants.some(g=>g.app===app.id && g.role===r.key))
    const shared = feed && canCreate && granted.has(feed.app) ? {...app,feed} : app
    if (!surfaces?.length) return shared
    const visible = surfaces.filter(page => !page.role || grants.some(g => g.app === app.id && g.role === page.role))
    for (const page of visible) granted.add(page.id)
    return {...shared,surfaces:visible}
  })
  return {designs,pages:install.pages.filter(page => granted.has(page.id))}
}

export function safeName(value: string, label: string, max = 64) {
  if (typeof value !== "string" || !value.trim() || value.length > max ||
      /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value)) throw Error("Enter a " + label + " of up to " + max + " characters.")
  return value.trim()
}

export function makeDesign(kind: string, title: string, space: string, key: string, start?:{label:string;review:boolean}): AppDesign {
  if (kind !== "records" && kind !== "receivables" && kind !== "cash-count") throw Error("Select an app type.")
  const id = kind === "records" ? (key || title.toLowerCase().replace(/[^a-z0-9]+/g,"-").replace(/^-|-$/g,"")) : kind
  const app: AppDesign = {
    id, title:safeName(title,"title"), space:safeName(space,"space name",32), kind,
    size:12, accent:kind === "cash-count" ? "emerald" : "indigo",
    model:kind === "records" ? starterModel(start?.label,start?.review) : { fields:[], roles:[], rules:[], steps:[], initial:"" },
    destinations:{}, pipeline:null, ...(kind === "records" ? {history:true} : {}),
  }
  if (kind !== "cash-count") app.pipeline = defaultPipeline(app)
  return app
}

function accessSignature(blueprint: Blueprint) {
  return JSON.stringify([blueprint.assignments,blueprint.groups ?? [],blueprint.apps.map(a => [a.id,a.kind,a.history,a.model.roles,a.feed,
    (a.surfaces ?? []).map(page=>[page.id,page.role]).sort(([a],[b])=>a.localeCompare(b)),
    a.feed ? a.pipeline : null,blueprint.apps.some(other=>other.feed?.app===a.id) ? a.views : null,
    a.model.initial,a.model.fields.map(field => [field.key,field.kind,field.required]),
    a.model.rules.map(rule => [rule.key,rule.on,rule.kind,rule.combine,rule.conditions,rule.when,rule.field,rule.operator,rule.value]),
    a.model.steps.map(step => [step.key,step.from,step.to,step.role,step.independent,step.when,step.task !== false])])])
}

export function checkAccessChange(from: Blueprint, to: Blueprint, editor: Editor) {
  if (!editor.assign && accessSignature(from) !== accessSignature(to))
    throw Error("Access changes require permission to assign duties.")
}

export function checkBlueprint(blueprint: Blueprint, people: Person[], publishing = false) {
  if (!blueprint || !Array.isArray(blueprint.apps) || !Array.isArray(blueprint.assignments))
    throw Error("Set up apps and direct assignments as lists.")
  const { apps, assignments } = blueprint
  const groups: Group[] = blueprint.groups ?? []
  if (!Array.isArray(groups)) throw Error("Set up groups as a list of workspace people and app duties.")
  if (apps.length > 12 || assignments.length > 512 || groups.length > 128 || (publishing && !apps.length))
    throw Error("Publish between one and twelve apps, up to 512 direct assignments and 128 groups.")
  const byApp = new Map(apps.map(app => [app.id,app]))
  if (byApp.size !== apps.length || new Set(apps.map(app => app.title.toLowerCase())).size !== apps.length)
    throw Error("Give each app its own address and title.")
  const grants = new Set<string>()
  const memberIds = new Set(people.map(person => person.id))
  const groupKeys = new Set<string>(), groupLabels = new Set<string>()
  for (const group of groups) {
    if (!group || typeof group !== "object" || Array.isArray(group) ||
        !Array.isArray(group.members) || !Array.isArray(group.duties))
      throw Error("Set up each group with member and app duty lists.")
    if (group.duties.some(duty => !duty || typeof duty !== "object" || Array.isArray(duty) ||
        typeof duty.app !== "string" || typeof duty.role !== "string"))
      throw Error("Choose a valid app duty for each group.")
    const label = safeName(group.label,"group name").toLowerCase()
    if (!/^[a-z][a-z0-9_]{0,23}$/.test(group.key) || groupKeys.has(group.key)) throw Error("Give each group a unique stable key.")
    if (groupLabels.has(label)) throw Error("Give each group its own name.")
    groupKeys.add(group.key)
    groupLabels.add(label)
    if (group.members.length > 512 || group.duties.length > 128 || group.members.length !== new Set(group.members).size ||
        group.duties.length !== new Set(group.duties.map(duty => JSON.stringify([duty.app,duty.role]))).size)
      throw Error("Keep each group to 512 distinct members and 128 distinct app duties.")
    if (group.members.some(user => typeof user !== "string" || !memberIds.has(user))) throw Error("Remove group members who are not in the workspace directory.")
    for (const duty of group.duties) {
      const app = byApp.get(duty.app)
      if (!app || !rolesOf(app).some(role => role.key === duty.role)) throw Error("Remove group duties for missing apps or roles.")
    }
  }
  for (const grant of assignments) {
    if (!grant || typeof grant !== "object" || Array.isArray(grant) ||
        typeof grant.app !== "string" || typeof grant.role !== "string" || typeof grant.user !== "string")
      throw Error("Set up direct assignments with a person, app and duty.")
    const app = byApp.get(grant.app)
    const key = JSON.stringify([grant.app,grant.role,grant.user])
    if (!app || !people.some(p => p.id === grant.user) || !rolesOf(app).some(r => r.key === grant.role))
      throw Error("Remove assignments for missing people, roles or apps.")
    if (grants.has(key)) throw Error("This person already has that duty.")
    grants.add(key)
  }
  const effective = effectiveAssignments(blueprint)
  if (effective.length > 4096) throw Error("Reduce the number of effective app duties across direct assignments and groups.")
  const rolesByUser = new Map<string,Set<string>>()
  const appById = new Map(apps.map(app => [app.id,app]))
  const nativeRoleOwners = new Map<string,string>()
  for (const app of apps) for (const role of rolesOf(app)) {
    const nativeRole = app.kind === "records" ? modelRole(app.id,role.key) : role.key
    const owner = `${app.id}/${role.key}`
    const previous = nativeRoleOwners.get(nativeRole)
    if (previous && previous !== owner)
      throw Error("Choose different app addresses or duty keys so generated access identifiers are unique.")
    nativeRoleOwners.set(nativeRole,owner)
  }
  for (const grant of effective) {
    const app = appById.get(grant.app)!
    const roles = rolesByUser.get(grant.user) ?? new Set<string>()
    roles.add(app.kind === "records" ? modelRole(grant.app,grant.role) : grant.role)
    rolesByUser.set(grant.user,roles)
  }
  for (const app of apps) if (app.kind === "cash-count") for (const person of people) {
    const roles = new Set(effective.filter(grant => grant.app === app.id && grant.user === person.id).map(grant => grant.role))
    if (roles.has("cashier") && roles.has("supervisor")) throw Error("Assign counting and reviewing the same till to different people.")
  }
  for (const roles of rolesByUser.values()) if (roles.size > 64) throw Error("Too many duties for one person.")
  for (const app of apps) {
    if (!/^[a-z][a-z0-9-]{0,23}$/.test(app.id) || app.id.endsWith("-") || app.id.includes("--") ||
        (app.kind === "records" ? adapters.some(a => a.id === app.id) : app.id !== app.kind))
      throw Error("Use a unique app address starting with a letter and up to 24 lowercase letters, digits and hyphens.")
    safeName(app.title,"title")
    safeName(app.space,"space name",32)
    if (["studio","my work"].includes(app.space.trim().toLowerCase())) throw Error("Use a distinct name for this space.")
    if (app.icon !== undefined && !appIcons.includes(app.icon)) throw Error("Choose an icon from the app palette.")
    workQueue(app.size)
    if (!["indigo","emerald","amber","violet"].includes(app.accent)) throw Error("Choose a supported color.")
    if (app.kind === "records") {
      checkModel(app)
      checkBlocks(app)
      checkViews(app)
      checkVocabulary(app)
      if ((app.examples?.length ?? 0)>12) throw Error("Keep up to 12 saved decision tests per app.")
      for (const field of [app.titleField,app.summaryField])
        if (field && !app.model.fields.some(f => f.key === field)) throw Error("The page uses a field that no longer exists.")
    } else checkTemplateRules(app)
    if (app.pipeline && publishing) checkPipeline(app)
  }
  checkSurfaces(blueprint)
  checkFeeds(blueprint)
}

export function describeGrants(blueprint: Blueprint, people: Person[], grants: Assignment[]) {
  return grants.map(grant => {
    const app = blueprint.apps.find(a => a.id === grant.app)
    const role = app && rolesOf(app).find(r => r.key === grant.role)
    return (people.find(p => p.id === grant.user)?.name ?? "Former member") + " · " +
      (app?.title ?? grant.app) + " · " + (role?.label ?? grant.role)
  })
}
