import { modelRole, type AppDesign, type AppProjection, type Assignment, type Blueprint, type CompanyObject, type LegacyBlueprint, type LegacyAppDesign } from "../exact/blueprint.ts"
import { adapters } from "../exact/operations.ts"
import { decodeBlueprint, decodeLegacyBlueprint } from "../exact/studio-schema.ts"

export const dutyOf = modelRole
export const defaultDuty = (source:string,key:string) => source + "_" + key

export function rolesOf(object:CompanyObject) {
  if (object.kind === "records") return object.model.roles.map(({key,label})=>({key,label}))
  const adapter = adapters.find(a=>a.id===object.kind)
  if (!adapter) throw Error("Choose an installed definition.")
  return adapter.roles.map(key=>({key,label:key[0]!.toUpperCase()+key.slice(1)}))
}

export function bindNewObject(object:CompanyObject) {
  object.bindings = Object.fromEntries(rolesOf(object).map(({key})=>[key,
    object.kind==="records" ? defaultDuty(object.source,key) : key]))
}

export function companyObject(project:Blueprint,source:string) {
  const found = project.objects.find(item=>item.source===source)
  if (!found) throw Error("Choose an existing company object for this app.")
  return found
}

export function resolveApp(project:Blueprint,projection:AppProjection):AppDesign {
  return {...projection,...companyObject(project,projection.source)}
}

export function resolveApps(project:Blueprint) {
  return project.apps.map(app=>resolveApp(project,app))
}

export function projectionOf(app:AppDesign):AppProjection {
  const {name,kind,model,nativeLabel,bindings,history,independentOf,...page}=app
  return page
}

export function objectOf(app:AppDesign):CompanyObject {
  const {source,name,kind,model,nativeLabel,bindings,history,independentOf}=app
  return {source,name,kind,model,bindings,...(independentOf?{independentOf}:{}),...(history===undefined?{}:{history}),...(nativeLabel?{nativeLabel}:{})}
}

export function addObject(project:Blueprint,app:CompanyObject,reuse:ReadonlyMap<string,string>=new Map()) {
  if (project.objects.some(object=>object.source===app.source))
    throw Error("This object already exists. Select it to share its records or choose a new object key.")
  const roles=rolesOf(app)
  for (const [key,id] of reuse) {
    if (!roles.some(role=>role.key===key) || !project.duties.some(duty=>duty.id===id))
      throw Error("Choose an existing company duty for this permission.")
  }
  const duties=roles.filter(role=>!reuse.has(role.key)).map(role=>({id:dutyOf(app,role.key),label:role.label}))
  if (duties.some(duty=>project.duties.some(existing=>existing.id===duty.id)))
    throw Error("This object would reuse an existing duty. Choose a different object key and link duties explicitly.")
  for (const [key,id] of reuse) app.bindings[key]=id
  project.duties.push(...duties)
  project.objects.push(app)
}

export function addDesign(project:Blueprint,app:AppDesign) {
  addObject(project,objectOf(app))
  project.apps.push(projectionOf(app))
}

export function projectOf(apps:AppDesign[],assignments:Assignment[]=[]):Blueprint {
  const project:Blueprint={domains:[],objects:[],duties:[],apps:[],assignments,groups:[]}
  for (const app of apps) addDesign(project,app)
  return project
}

export function companyGrants(project:Blueprint) {
  const unique = new Map<string,Assignment>()
  function add(grant:Assignment) {
    unique.set(JSON.stringify([grant.user,grant.duty]),grant)
    if (unique.size>4096) throw Error("Reduce the number of effective company duties across direct assignments and groups.")
  }
  for (const grant of project.assignments) add(grant)
  for (const group of project.groups ?? []) for (const user of group.members) for (const duty of group.duties) add({user,duty})
  return [...unique.values()]
}

export function separateDestinations(source:string,model:LegacyAppDesign["model"],existing:AppProjection["destinations"]) {
  const destinations={...existing}
  const steps=model.steps.map(({after,...step})=>{
    const action=source+"."+step.key
    if (!Object.hasOwn(destinations,action)) destinations[action]=after
    return step
  })
  return {model:{...model,steps},destinations}
}

export function upgradeLegacy(old:LegacyBlueprint) {
  const apps = old.apps.map((app):AppDesign=>{
    const source = app.kind==="records" ? "app_"+app.id.replaceAll("-","_") :
      app.kind==="cash-count" ? "treasury" : "receivables"
    const nativeLabel=app.model.fields.find(field=>field.key===app.titleField && field.kind==="text")?.key
    const resolved:AppDesign={...app,...separateDestinations(source,app.model,app.destinations),source,name:app.title,bindings:{},...(nativeLabel?{nativeLabel}:{})}
    bindNewObject(resolved)
    return resolved
  })
  const lookup=(grant:{app:string;role:string})=>{
    const app=apps.find(item=>item.id===grant.app)
    if (!app) throw Error("A saved assignment references an unknown object.")
    return dutyOf(app,grant.role)
  }
  const project = projectOf(apps,old.assignments.map(grant=>({user:grant.user,duty:lookup(grant)})))
  project.groups = (old.groups ?? []).map(group=>({...group,duties:group.duties.map(lookup)}))
  return decodeBlueprint(project)
}

function withoutRetiredOptions(input:object) {
  const project=structuredClone(input) as {domains?:{objects?:{fields?:object[]}[];interfaces?:{fields?:object[]}[]}[]}
  for (const domain of project.domains ?? [])
    for (const owner of [...domain.objects ?? [],...domain.interfaces ?? []])
      for (const field of owner.fields ?? []) Reflect.deleteProperty(field,"collaborative")
  return project
}

export function readBlueprint(input:unknown,base?:()=>Blueprint) {
  if (input && typeof input==="object" && (Object.hasOwn(input,"objects") || Object.hasOwn(input,"duties")))
    return {domains:[],...decodeBlueprint(withoutRetiredOptions(input))}
  const project=upgradeLegacy(decodeLegacyBlueprint(input))
  if (base) {
    const original=base()
    const objects=new Map(original.objects.map(object=>[object.source,structuredClone(object)]))
    const duties=new Map(original.duties.map(duty=>[duty.id,{...duty}]))
    for (const object of project.objects) objects.set(object.source,object)
    for (const duty of project.duties) duties.set(duty.id,duty)
    project.objects=[...objects.values()]
    project.duties=[...duties.values()]
  }
  return project
}
