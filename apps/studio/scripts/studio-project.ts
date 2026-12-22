import type { AppDesign, Blueprint, CompanyObject } from "../exact/blueprint.ts"
import { stableKey } from "./studio-form.ts"
import { objectGrants, objectPolicy } from "./studio-permissions.ts"
import { WorkCatalogSchema } from "../exact/studio-boundary.ts"
import { decodeBlueprint, decodeStrict } from "../exact/studio-schema.ts"
import { bindNewObject, companyGrants, dutyOf, resolveApps, rolesOf } from "./studio-ontology.ts"
export { rolesOf } from "./studio-ontology.ts"
import { adapters } from "../exact/operations.ts"
import { checkFeeds } from "./studio-feeds.ts"
import { checkSurfaces } from "./studio-surfaces.ts"
import { checkTemplateRules } from "./studio-template-limits.ts"
import { checkDomains } from "./domain-source.ts"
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
import type { LiveVersion } from "../exact/studio-boundary.ts"
export type { LiveVersion } from "../exact/studio-boundary.ts"

export const appIcons = ["list","chart","layers","timer","bookmark","activity","checkmark","adjust","link"]
export const blank = (): Blueprint => ({ domains:[], objects:[], duties:[], apps:[], assignments:[], groups:[] })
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

export function assignedRoles(blueprint: Blueprint, user: string) {
  return companyGrants(blueprint).filter(grant => grant.user===user).map(grant => grant.duty).sort()
}

export function assignedApps(install: Installation, user: string) {
  return appsForGrants(install,objectGrants(install.blueprint).filter(grant=>grant.user===user))
}

export function appsForGrants({blueprint,pages}:Installation, granted:readonly {source:string;role:string}[]) {
  const sources=new Set(granted.map(grant=>grant.source))
  const visible=blueprint.apps.filter(app=>sources.has(app.source))
  const used=new Set(visible.map(app=>app.source))
  const objects=blueprint.objects.filter(object=>used.has(object.source)).map(({independentOf,...object})=>object)
  const ids=new Set(visible.map(app=>app.id))
  const apps=visible.map(({outbound:_outbound,scenario:_,sampleCsv:__,vocabulary:___,examples:_tests,surfaces,feed,...app})=>{
    const roles=new Set(granted.filter(grant=>grant.source===app.source).map(grant=>grant.role))
    const object=objects.find(item=>item.source===app.source)!
    const canCreate=object.model.roles.some(role=>role.create && roles.has(role.key))
    const shared=feed && canCreate && ids.has(feed.app) ? {...app,feed} : app
    if (!surfaces?.length) return shared
    const routes=surfaces.filter(page=>!page.role || roles.has(page.role))
    for (const page of routes) ids.add(page.id)
    return {...shared,surfaces:routes}
  })
  const catalog=decodeStrict(WorkCatalogSchema,{objects,apps})
  return {catalog,pages:pages.filter(page=>ids.has(page.id))}
}

export function safeName(value: string, label: string, max = 64) {
  if (typeof value !== "string" || !value.trim() || value.length > max ||
      /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value)) throw Error("Enter a " + label + " of up to " + max + " characters.")
  return value.trim()
}

export function makeObject(kind:string,name:string,key:string,firstField="Name",review=true):CompanyObject {
  if (kind!=="records" && kind!=="receivables" && kind!=="cash-count") throw Error("Select an object type.")
  const label=safeName(name,"object name")
  const stable=key || stableKey(label)
  const object:CompanyObject={
    source:kind==="records" ? "company_"+stable : pack(kind).namespace,
    name:label,kind,bindings:{},
    model:kind==="records" ? starterModel(firstField,review) : {fields:[],roles:[],rules:[],steps:[],initial:""},
    ...(kind==="records" ? {history:true} : {}),
  }
  bindNewObject(object)
  return object
}

export function designFor(object:CompanyObject,title:string,space:string,address:string):AppDesign {
  const id=address || stableKey(title).replaceAll("_","-")
  const app:AppDesign={
    ...object,id,title:safeName(title,"title"),space:safeName(space,"space name",32),
    size:12,accent:object.kind==="cash-count" ? "emerald" : "indigo",destinations:{},pipeline:null,
  }
  for (const step of object.model.steps) if (step.independent) app.destinations[object.source+"."+step.key]="queue"
  if (object.kind!=="cash-count") app.pipeline=defaultPipeline(app)
  return app
}

export function makeDesign(kind:string,title:string,space:string,address:string,start?:{label:string;review:boolean;name?:string;objectKey?:string}):AppDesign {
  const object=makeObject(kind,start?.name || title,start?.objectKey || "",start?.label,start?.review)
  return designFor(object,title,space,kind==="records" ? address : kind)
}

function accessSignature(blueprint: Blueprint) {
  return JSON.stringify([(blueprint.domains ?? []).map(d=>[d.namespace,d.access,d.readerRoles,d.scope,d.objects.map(o=>[o.name,o.markings,o.fields.filter(p=>p.marking).map(p=>[p.name,p.marking])])]),blueprint.assignments,blueprint.groups ?? [],blueprint.duties,blueprint.objects.map(object=>[objectPolicy(object),object.independentOf]),blueprint.apps.map(a => [a.id,a.source,a.feed,
    (a.surfaces ?? []).map(page=>[page.id,page.role] as const).sort(([a],[b])=>a.localeCompare(b)),
    a.feed ? a.pipeline : null,blueprint.apps.some(other=>other.feed?.app===a.id) ? a.views : null])])
}

export function checkAccessChange(from: Blueprint, to: Blueprint, editor: Editor) {
  if (!editor.assign && accessSignature(from) !== accessSignature(to))
    throw Error("Access changes require permission to assign roles.")
}

export function checkBlueprint(blueprint: Blueprint, people: Person[], publishing = false) {
  decodeBlueprint(blueprint)
  checkDomains(blueprint,publishing)
  const { assignments, objects, duties, groups=[] } = blueprint
  if (blueprint.apps.length>12 || assignments.length>512 || groups.length>128 || (publishing && !objects.length && !blueprint.domains?.length && !blueprint.modules?.length))
    throw Error("Each workspace supports up to 12 apps, 512 direct assignments and 128 groups. Add a company object before publishing.")
  const sources=new Set<string>()
  const dutyIds=new Set<string>()
  const sourceRoles = (blueprint.modules ?? []).flatMap(module=>module.roles)
  const builtIn = new Set([...adapters.flatMap(adapter=>adapter.roles),...sourceRoles])
  for (const duty of duties) {
    if ((!builtIn.has(duty.id) && !/^(?:company_|app_|duty_)[a-z0-9_]+$/.test(duty.id)) || duty.id.length>64 || dutyIds.has(duty.id))
      throw Error("Give each company role a unique stable key.")
    safeName(duty.label,"role name",120)
    dutyIds.add(duty.id)
  }
  if (sourceRoles.some(role=>!dutyIds.has(role))) throw Error("Keep the roles that installed modules use.")
  for (const object of objects) {
    if (sources.has(object.source)) throw Error("Give each company object a unique stable key.")
    sources.add(object.source)
    safeName(object.name,"object name")
    if (object.independentOf) {
      const {source,reason}=object.independentOf
      if (object.kind!=="records" || source===object.source || !objects.some(peer=>peer.kind==="records" && peer.source===source))
        throw Error("Choose a different company record type to keep separate.")
      safeName(reason,"reason for separate records",240)
    }
    if (object.kind==="records") {
      if (!/^(?:app_|company_)[a-z][a-z0-9_]{0,23}$/.test(object.source))
        throw Error("Use an object key starting with a letter, then lowercase letters, digits or underscores, up to 24 characters.")
      if (object.nativeLabel && !object.model.fields.some(f=>f.key===object.nativeLabel && f.kind==="text"))
        throw Error("Keep the original catalog label field while it identifies stored records.")
      checkModel(object)
      for (const field of object.model.fields) if (field.kind==="link" && !objects.some(peer=>peer.kind==="records" && peer.source===field.target))
        throw Error(object.name+" · "+field.label+" links to a record type that is not in this workspace. Choose another record type or remove the field.")
    } else {
      if (object.source!==pack(object.kind).namespace || object.nativeLabel || object.history || object.model.fields.length ||
          object.model.roles.length || object.model.steps.length || object.model.initial)
        throw Error("Keep the finance template’s native object and action definitions.")
      checkTemplateRules(object)
    }
    const roles=rolesOf(object)
    const bound=new Set<string>()
    for (const role of roles) {
      const duty=dutyOf(object,role.key)
      if (!dutyIds.has(duty) || bound.has(duty))
        throw Error("Link each permission to a distinct existing company role.")
      bound.add(duty)
    }
    if (Object.keys(object.bindings).length!==roles.length)
      throw Error("Remove bindings for missing permissions.")
  }
  const startable=new Set<string>()
  const waiting=(object:CompanyObject)=>object.model.fields.find(field=>field.kind==="link" && field.required && !startable.has(field.target!))
  for (let size=-1; size!==startable.size;) {
    size=startable.size
    for (const object of objects) if (!waiting(object)) startable.add(object.source)
  }
  const stuck=objects.find(object=>!startable.has(object.source))
  if (stuck) throw Error(stuck.name+" · "+waiting(stuck)!.label+" cannot be required, because the first record would need one that already exists. Make it optional.")
  const apps=resolveApps(blueprint)
  if (new Set(apps.map(app=>app.id)).size!==apps.length || new Set(apps.map(app=>app.title.toLowerCase())).size!==apps.length)
    throw Error("Give each app its own address and title.")
  const grants = new Set<string>()
  const memberIds = new Set(people.map(person => person.id))
  const groupKeys = new Set<string>(), groupLabels = new Set<string>()
  for (const group of groups) {
    const label = safeName(group.label,"group name").toLowerCase()
    if (groupKeys.has(group.key)) throw Error("Give each group a unique stable key.")
    if (groupLabels.has(label)) throw Error("Give each group its own name.")
    groupKeys.add(group.key)
    groupLabels.add(label)
    if (group.members.length > 512 || group.duties.length > 128 || group.members.length !== new Set(group.members).size ||
        group.duties.length !== new Set(group.duties).size)
      throw Error("Keep each group to 512 distinct members and 128 distinct company roles.")
    if (group.members.some(user=>!memberIds.has(user))) throw Error("Remove group members who are not in the workspace directory.")
    if (group.duties.some(duty=>!dutyIds.has(duty))) throw Error("Remove group roles missing from the company.")
  }
  for (const grant of assignments) {
    const key = JSON.stringify([grant.duty,grant.user])
    if (!memberIds.has(grant.user) || !dutyIds.has(grant.duty)) throw Error("Remove assignments for missing people or roles.")
    if (grants.has(key)) throw Error("This person already has that role.")
    grants.add(key)
  }
  const rolesByUser = new Map<string,Set<string>>()
  const effectiveGrants=companyGrants(blueprint)
  for (const {user,duty} of effectiveGrants) {
    if (!rolesByUser.has(user)) rolesByUser.set(user,new Set())
    const roles=rolesByUser.get(user)!
    roles.add(duty)
    if (roles.size>64) throw Error("Too many roles for one person.")
  }
  const effective = new Set(effectiveGrants.map(grant=>JSON.stringify([grant.user,grant.duty])))
  for (const object of objects.filter(item=>item.kind==="cash-count")) {
    const cashier=dutyOf(object,"cashier"), supervisor=dutyOf(object,"supervisor")
    for (const user of people.map(item=>item.id)) if (effective.has(JSON.stringify([user,cashier]))&&effective.has(JSON.stringify([user,supervisor])))
      throw Error("Assign counting and reviewing the same till to different people.")
  }
  objectGrants(blueprint)
  for (const app of apps) {
    if (!/^[a-z][a-z0-9-]{0,23}$/.test(app.id) || app.id.endsWith("-") || app.id.includes("--") ||
        adapters.some(a => a.id===app.id && a.id!==app.kind))
      throw Error("Use a unique app address starting with a letter and up to 24 lowercase letters, digits and hyphens.")
    safeName(app.title,"title")
    safeName(app.space,"space name",32)
    if (["studio","my work"].includes(app.space.trim().toLowerCase())) throw Error("Use a distinct name for this space.")
    if (app.icon !== undefined && !appIcons.includes(app.icon)) throw Error("Choose an icon from the app palette.")
    workQueue(app.size)
    if (!["indigo","emerald","amber","violet"].includes(app.accent)) throw Error("Choose a supported color.")
    if (app.kind === "records") {
      checkBlocks(app)
      checkViews(app)
      checkVocabulary(app)
      if ((app.examples?.length ?? 0)>12) throw Error("Keep up to 12 saved decision tests per app.")
      for (const field of [app.titleField,app.summaryField])
        if (field && !app.model.fields.some(f => f.key === field)) throw Error("The page uses a field that no longer exists.")
    }
    if (app.outbound || (app.pipeline && publishing)) checkPipeline(app)
  }
  checkSurfaces(blueprint)
  checkFeeds(blueprint)
}
