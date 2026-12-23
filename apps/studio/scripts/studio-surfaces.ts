import { decodeStrict, SharedPageSchema } from "../exact/studio-schema.ts"
import { resolveApps } from "./studio-ontology.ts"
import { appIcon, type AppDesign, type Blueprint, type SharedPage } from "../exact/blueprint.ts"
import { checkViews } from "../exact/record-views.ts"
import { checkBlocks } from "../exact/record-blocks.ts"
import { appIcons, checkPlace, rolesOf, safeName } from "./studio-project.ts"
import { objectGrants } from "./studio-permissions.ts"
import { placeFields, placeName, savePlace } from "./studio-places.ts"
import { workModule } from "./work-sources.ts"
import { choice, entry, fieldValue, stableKey, type Active, type Form, type Values } from "./studio-form.ts"

const accentNames: Readonly<Record<string,string>> = {indigo:"Blue",amber:"Orange"}

const routePattern = /^[a-z][a-z0-9-]{0,23}$/
const accents = ["indigo","amber","emerald","violet"] as const
const controls = /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/

function appSource(dir: string, app: AppDesign) {
  if (app.kind === "records") return app.source+".Record"
  const module=workModule(dir,app.kind)
  return app.source+"."+module.source
}

function surfaceId(values: Values, before?: SharedPage) {
  return before?.id ?? (fieldValue(values,"id") || stableKey(fieldValue(values,"title")).replaceAll("_","-"))
}

function assignedPeople(project: Blueprint, app: AppDesign, role: string) {
  return [...new Set(objectGrants(project).filter(grant => grant.source === app.source && (!role || grant.role === role))
    .map(grant => grant.user))].sort()
}

function validateSurface(value: unknown, path: string, app: AppDesign) {
  let surface:SharedPage
  try { surface=decodeStrict(SharedPageSchema,value) }
  catch { throw Error(path + " contains an unsupported or missing property.") }
  if (!routePattern.test(surface.id) || surface.id.endsWith("-") || surface.id.includes("--"))
    throw Error(path + ".id must be a lowercase page address of at most 24 characters.")
  safeName(surface.title,"shared page title")
  checkPlace(surface,path)
  if (!appIcons.includes(surface.icon)) throw Error(path + ".icon must use an icon from the app palette.")
  if (!Number.isInteger(surface.size) || surface.size<1 || surface.size>24)
    throw Error(path + ".size must be between 1 and 24.")
  if (surface.role !== "" && !rolesOf(app).some(role => role.key === surface.role))
    throw Error(path + ".role must be an existing object permission or blank for all assigned people.")
  if (surface.blocks.length>16 || new Set(surface.blocks).size!==surface.blocks.length)
    throw Error(path + ".blocks must be an ordered list of distinct existing page blocks.")
  if (app.kind === "records") {
    checkViews(app); checkBlocks(app)
    const fields=new Set(app.model.fields.map(field => field.key))
    for (const key of ["titleField","summaryField"] as const) if (surface[key] && !fields.has(surface[key]))
      throw Error(path + "." + key + " must refer to a field on the shared record.")
    const views=new Set((app.views ?? []).map(view => view.key))
    if (surface.view!=="" && !views.has(surface.view))
      throw Error(path + ".view must refer to a saved view on the shared record.")
    const blocks=new Set((app.blocks ?? []).map(block => block.key))
    if (surface.blocks.some(key => !blocks.has(key))) throw Error(path + ".blocks must refer to saved blocks on the shared record.")
  } else {
    if (surface.view!=="" || surface.titleField!=="" || surface.summaryField!=="" || surface.blocks.length)
      throw Error(path + " cannot add record-only views, fields or blocks to a domain template.")
  }
  return surface
}

export function checkSurfaces(project: Blueprint): void {
  if (!project || !Array.isArray(project.apps)) throw Error("Set up a page list before checking shared pages.")
  const total=project.apps.reduce((count,app)=>count+(app.surfaces?.length ?? 0),project.apps.length)
  if (total>24) throw Error("Keep the workspace to 24 pages, shared pages included.")
  const ids=new Map<string,string>(),titles=new Map<string,string>()
  for (const app of resolveApps(project)) {
    if (ids.has(app.id)) throw Error("Give every page and shared page a distinct route. " + app.id + " is already used by " + ids.get(app.id) + ".")
    const appTitle=app.title.trim().toLowerCase()
    if (titles.has(appTitle)) throw Error("Give every page and shared page a distinct title. " + app.title + " is already used by " + titles.get(appTitle) + ".")
    ids.set(app.id,"another page")
    titles.set(appTitle,"another page")
    if (!Array.isArray(app.surfaces ?? [])) throw Error("Set up each page's shared pages as a list.")
    const pages=app.surfaces ?? []
    for (const [index,raw] of pages.entries()) {
      const page=validateSurface(raw,`apps.${app.id}.surfaces[${index}]`,app)
      if (ids.has(page.id)) throw Error("Give every page and shared page a distinct route. " + page.id + " is already used by " + ids.get(page.id) + ".")
      if (titles.has(page.title.trim().toLowerCase())) throw Error("Give every page and shared page a distinct title. " + page.title + " is already used by " + titles.get(page.title.trim().toLowerCase()) + ".")
      ids.set(page.id,app.id); titles.set(page.title.trim().toLowerCase(),app.id)
    }
  }
}

export function surfaces(f: Form, {app,project,editor,dir,company}: Active) {
  const pages=app.surfaces ?? []
  const selected=f.list("Pages for other roles","Create another page over this page’s same records and business rules, for one role or for everyone. Company roles control access to the shared record.","Pages",[
    ...pages.map(page=>entry(page.id,page.title,placeName({company},page),page.role || "All assigned people")),...(editor.assign?[entry("+","+ Add shared page")]:[]),
  ],editor.assign?"+":"")
  const target=pages.find(page=>page.id===selected)
  if (!editor.assign) {
    f.note("Changing the audience or adding and removing pages requires permission to assign roles.")
    if (!target) return f.heading("No shared pages")
  }
  const existingRoles=rolesOf(app)
  const duties=[choice("","Everyone with access to this object"),...existingRoles.map(role=>choice(role.key,role.label))]
  const title=target?.title ?? ""
  const views=app.kind === "records" ? app.views ?? [] : []
  const fields=app.kind === "records" ? app.model.fields : []
  const blocks=app.kind === "records" ? app.blocks ?? [] : []
  f.heading(target ? "Edit shared page" : "New shared page",target ? "Page address · /apps/"+target.id : "A second queue over the same " + appSource(dir,app) + " records. Changes, history and rules stay with the company object.")
  f.note("Source records · "+app.title+" · "+appSource(dir,app))
  placeFields(f,{project,company},target ?? app,app,!!target)
  f.field("title","Page name",title,[],"For example, My approvals")
  if (!target) f.field("id","Page address","",[],"Optional. Generated from the name, up to 24 lowercase letters, digits and hyphens.")
  f.select("accent","Accent",accents.map(value=>choice(value,accentNames[value] ?? value[0]!.toUpperCase()+value.slice(1))),target?.accent ?? app.accent)
  f.select("icon","Page icon",appIcons.map(value=>choice(value,value[0]!.toUpperCase()+value.slice(1))),target?.icon ?? appIcon(app))
  f.field("size","Rows per page",String(target?.size ?? app.size),[],"Choose between 1 and 24.")
  f.select("role","Visible to",editor.assign?duties:duties.filter(duty=>duty.id===target?.role),target?.role ?? "")
  if (app.kind === "records") {
    f.select("view","Start with this saved view",[choice("","All visible records"),...views.map(view=>choice(view.key,view.label))],target?.view ?? "")
    const fieldOptions=[choice("","Automatic field"),...fields.map(field=>choice(field.key,field.label))]
    f.select("titleField","Record title",fieldOptions,target?.titleField ?? "")
    f.select("summaryField","Record summary",[choice("","Automatic"),...fields.map(field=>choice(field.key,field.label))],target?.summaryField ?? "")
    const selectedBlocks:string[]=[]
    for (let index=0;index<blocks.length;index++) {
      const current=target?.blocks[index] ?? ""
      const blockOptions=[choice("","No block"),...blocks.filter(block=>block.key===current||!selectedBlocks.includes(block.key))
        .map(block=>choice(block.key,block.label+" · "+block.kind))]
      f.select("block"+(index+1),"Page block "+(index+1),blockOptions,current)
      if (current) selectedBlocks.push(current)
    }
  } else f.note("Domain templates use their declared record title and components.")
  f.action("save",target ? "Save shared page" : "Add shared page",values=>{
    const route=surfaceId(values,target)
    const next:SharedPage={id:route,title:safeName(fieldValue(values,"title"),"shared page title"),space:target?.space ?? app.space,...(target?.place===undefined ? {} : {place:target.place}),...(target?.app===undefined ? {} : {app:target.app}),...(target?.mark===undefined ? {} : {mark:target.mark}),
      accent:fieldValue(values,"accent") as SharedPage["accent"],icon:fieldValue(values,"icon"),size:Number(fieldValue(values,"size")),role:fieldValue(values,"role"),view:values.view ?? "",
      titleField:values.titleField ?? "",summaryField:values.summaryField ?? "",blocks:Array.from({length:blocks.length},(_,index)=>values["block"+(index+1)] ?? "").filter(Boolean)}
    if (!routePattern.test(next.id) || next.id.endsWith("-") || next.id.includes("--"))
      throw Error("Use a unique route with up to 24 lowercase letters, digits and hyphens.")
    if (!/^[1-9][0-9]?$/.test(fieldValue(values,"size"))) throw Error("Choose a whole number between 1 and 24.")
    if (controls.test(next.title) || new Set(next.blocks).size!==next.blocks.length)
      throw Error("Use readable names and select each page block at most once.")
    savePlace({project,company},next,values,app)
    const candidate=pages.slice(),index=target ? candidate.indexOf(target) : -1
    if (index>=0) candidate[index]=next
    else candidate.push(next)
    const projectCandidate={...project,apps:project.apps.map(item=>item.id===app.id?{...item,surfaces:candidate}:item)}
    checkSurfaces(projectCandidate)
    app.surfaces=candidate
    return {item:next.id,message:target ? "Shared page saved to this draft." : "Shared page added to this draft."}
  })
  if (target) {
    f.reorder(pages,target,"Shared page")
    if (editor.assign) f.action("remove","Remove shared page",()=>{
      pages.splice(pages.indexOf(target),1)
      return {item:"",message:"Shared page removed from this draft. The source page and its records are unchanged."}
    },"danger")
  }
  const audience=assignedPeople(project,app,f.panel.fields.find(field=>field.key==="role")?.value ?? "")
  f.note("Current audience · "+audience.length+" assigned people")
  f.note("This page creates no grants. Someone needs an existing role on the source page before this page can show their records.")
}
