import { resolve } from "node:path"
import { isDeepStrictEqual } from "node:util"
import { decodeStrict, type Blueprint } from "../exact/studio-schema.ts"
import { modelSource } from "./model-source.ts"
import { addObject, bindNewObject, companyGrants, rolesOf } from "./studio-ontology.ts"
import type { AppDesign } from "../exact/blueprint.ts"
import { placeFields, savePlace } from "./studio-places.ts"
import { blank, checkBlueprint, safeName } from "./studio-project.ts"
import { choice, fieldValue, type Context, type Form } from "./studio-form.ts"
import { ours, told } from "./studio-told.ts"
import { StudioPackManifestSchema, checkPackProject, packIds, projectFile, workModule } from "./work-sources.ts"

export function studioPacks(dir:string) {
  const sources=new Set<string>()
  return packIds(dir).map(id=>{
    const folder=checkPackProject(dir,id)
    const {summary,object,apps,module}=decodeStrict(StudioPackManifestSchema,JSON.parse(projectFile(resolve(folder,"studio.json"))))
    const key=id.slice(4)
    if (["object","records","company"].includes(key) || sources.has(object.source))
      throw Error("Give each app pack a distinct object and catalog key.")
    sources.add(object.source)
    const defaults=structuredClone(object)
    bindNewObject(defaults)
    if (!isDeepStrictEqual(defaults.bindings,object.bindings))
      throw Error("Only a company can bind its existing roles to a new pack.")
    if (object.kind==="records") {
      if (module!==undefined) throw Error("Record app pack "+id+" cannot declare a native module.")
      if (projectFile(resolve(folder,"src",key+".norn.ts"))!==modelSource(object))
        throw Error("The typed source differs from the Studio model for "+id+".")
    } else {
      if (object.kind!==key) throw Error("The app pack does not match its finance definition.")
      workModule(dir,key)
    }
    const project=blank()
    addObject(project,object)
    project.apps=apps
    checkBlueprint(project,[],true)
    return {id,key:"+"+key,summary:safeName(summary,"pack description",160),object,apps,first:apps[0]!}
  })
}

type StudioPack=ReturnType<typeof studioPacks>[number]

export function addPack(project:Blueprint,pack:StudioPack,reuse:ReadonlyMap<string,string>=new Map()) {
  const {object,apps}=structuredClone(pack)
  addObject(project,object,reuse)
  project.apps.push(...apps)
  return apps[0]!
}

export function packSetup(f:Form,ctx:Context,pack:StudioPack) {
  const {project,people,editor}=ctx
  const {first,object,apps}=pack
  f.heading("Set up "+first.title,pack.summary)
  f.note("Company object · "+object.name,
    ...apps.map(app=>"Page · "+app.title+" in "+app.space),
    "Norn pack · "+pack.id)
  if (!editor.assign) return
  placeFields(f,ctx,{...first,kind:object.kind} as AppDesign)
  f.field("title","Page name",first.title)
  const roles=rolesOf(object)
  const peopleOptions=[choice("","Leave unassigned"),...people.map(p=>choice(p.id,p.name))]
  const grants=companyGrants(project)
  const duties=project.duties.map(({id,label})=>{
    const assigned=grants.filter(grant=>grant.duty===id).length
    return choice(id,label+" · "+id+" · "+assigned+" assigned")
  })
  for (const role of roles) {
    if (duties.length)
      f.select("bind/"+role.key,told("{name} permission",{name:ours(role.label)}),[choice("","Create a role"),...duties])
    f.select("person/"+role.key,told("{name} · first person for a new role",{name:ours(role.label)}),peopleOptions)
  }
  f.note("An existing role gives this permission to everyone who holds it, including group members. Review access before publishing.")
  f.action("create","Add to draft",values=>{
    const reuse=new Map<string,string>()
    for (const role of roles) {
      const duty=duties.length ? fieldValue(values,"bind/"+role.key) : ""
      if (duty) {
        if (fieldValue(values,"person/"+role.key)) throw Error("Use Access to change who holds an existing role.")
        reuse.set(role.key,duty)
      }
    }
    const app=addPack(project,pack,reuse)
    app.title=safeName(fieldValue(values,"title"),"page name")
    savePlace(ctx,app,values)
    for (const role of roles) {
      const user=fieldValue(values,"person/"+role.key)
      if (user) project.assignments.push({user,duty:object.bindings[role.key]!})
    }
    checkBlueprint(project,people)
    return {app:app.id,section:"page",item:"@",message:app.title+" added. Review roles and publish to open it in Work."}
  })
}
