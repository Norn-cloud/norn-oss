import { appIcon, type AppDesign, type Blueprint, type SharedPage } from "../exact/blueprint.ts"
import { checkViews } from "../exact/record-views.ts"
import { checkBlocks } from "../exact/record-blocks.ts"
import { appIcons, effectiveAssignments, namespaceOf, rolesOf, safeName } from "./studio-project.ts"
import { modules } from "./work-admission.ts"
import { choice, entry, keyFor, type Active, type Form, type Values } from "./studio-form.ts"

const routePattern = /^[a-z][a-z0-9-]{0,23}$/
const accents = ["indigo","amber","emerald","violet"] as const
const surfaceKeys = ["id","title","space","accent","icon","size","role","view","titleField","summaryField","blocks"] as const
const controls = /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/

function appSource(app: AppDesign) {
  if (app.kind === "records") return namespaceOf(app)+".Record"
  const module=modules[app.kind]
  if (!module) throw Error("No checked record type is available for this app.")
  return namespaceOf(app)+"."+module.source
}

function surfaceId(values: Values, before?: SharedPage) {
  return before?.id ?? (values.id || keyFor(values.title).replaceAll("_","-"))
}

function assignedPeople(project: Blueprint, app: AppDesign, role: string) {
  return [...new Set(effectiveAssignments(project).filter(grant => grant.app === app.id && (!role || grant.role === role))
    .map(grant => grant.user))].sort()
}

function validateSurface(value: unknown, path: string, app: AppDesign) {
  if (!value || typeof value !== "object" || Array.isArray(value) || Object.getPrototypeOf(value)!==Object.prototype) throw Error(path + " must be a shared page.")
  const surface=value as Record<string,unknown>
  if (Object.keys(surface).length !== surfaceKeys.length || surfaceKeys.some(key => !Object.hasOwn(surface,key)))
    throw Error(path + " contains an unsupported or missing property.")
  if (typeof surface.id !== "string" || !routePattern.test(surface.id) || surface.id.endsWith("-") || surface.id.includes("--"))
    throw Error(path + ".id must be a lowercase page address of at most 24 characters.")
  safeName(surface.title as string,"shared page title")
  safeName(surface.space as string,"space name",32)
  if (["studio","my work"].includes((surface.space as string).trim().toLowerCase()))
    throw Error(path+".space must use a distinct name.")
  if (typeof surface.accent !== "string" || !accents.includes(surface.accent as typeof accents[number]))
    throw Error(path + ".accent must use a supported color.")
  if (typeof surface.icon !== "string" || !appIcons.includes(surface.icon)) throw Error(path + ".icon must use an icon from the app palette.")
  if (!Number.isInteger(surface.size) || Number(surface.size)<1 || Number(surface.size)>24)
    throw Error(path + ".size must be between 1 and 24.")
  const roles=rolesOf(app)
  if (typeof surface.role !== "string" || (surface.role !== "" && !roles.some(role => role.key === surface.role)))
    throw Error(path + ".role must be an existing app duty or blank for all assigned people.")
  if (!Array.isArray(surface.blocks) || surface.blocks.length>16 || surface.blocks.some(item => typeof item !== "string") ||
      new Set(surface.blocks).size!==surface.blocks.length)
    throw Error(path + ".blocks must be an ordered list of distinct existing page blocks.")
  for (const [fieldKey,label] of [["titleField","title field"],["summaryField","summary field"]] as const) {
    if (typeof surface[fieldKey] !== "string") throw Error(path + "." + fieldKey + " must be a field key.")
  }
  if (app.kind === "records") {
    checkViews(app); checkBlocks(app)
    const fields=new Set(app.model.fields.map(field => field.key))
    for (const key of ["titleField","summaryField"] as const) if (surface[key] && !fields.has(surface[key] as string))
      throw Error(path + "." + key + " must refer to a field on the shared record.")
    const views=new Set((app.views ?? []).map(view => view.key))
    if (typeof surface.view !== "string" || (surface.view!=="" && !views.has(surface.view)))
      throw Error(path + ".view must refer to a saved view on the shared record.")
    const blocks=new Set((app.blocks ?? []).map(block => block.key))
    if ((surface.blocks as string[]).some(key => !blocks.has(key))) throw Error(path + ".blocks must refer to saved blocks on the shared record.")
  } else {
    if (surface.view!=="" || surface.titleField!=="" || surface.summaryField!=="" || (surface.blocks as string[]).length)
      throw Error(path + " cannot add record-only views, fields or blocks to a domain template.")
  }
  return surface as unknown as SharedPage
}

export function checkSurfaces(project: Blueprint): void {
  if (!project || !Array.isArray(project.apps)) throw Error("Set up an app list before checking shared pages.")
  const total=project.apps.reduce((count,app)=>count+(app.surfaces?.length ?? 0),project.apps.length)
  if (total>24) throw Error("Keep the workspace to 24 app and shared page routes.")
  const ids=new Map<string,string>(),titles=new Map<string,string>()
  for (const app of project.apps) {
    if (ids.has(app.id)) throw Error("Give every app and shared page a distinct route. " + app.id + " is already used by " + ids.get(app.id) + ".")
    const appTitle=app.title.trim().toLowerCase()
    if (titles.has(appTitle)) throw Error("Give every app and shared page a distinct title. " + app.title + " is already used by " + titles.get(appTitle) + ".")
    ids.set(app.id,"another app")
    titles.set(appTitle,"another app")
    if (!Array.isArray(app.surfaces ?? [])) throw Error("Set up each app's shared pages as a list.")
    const pages=app.surfaces ?? []
    for (const [index,raw] of pages.entries()) {
      const page=validateSurface(raw,`apps.${app.id}.surfaces[${index}]`,app)
      if (ids.has(page.id)) throw Error("Give every app and shared page a distinct route. " + page.id + " is already used by " + ids.get(page.id) + ".")
      if (titles.has(page.title.trim().toLowerCase())) throw Error("Give every app and shared page a distinct title. " + page.title + " is already used by " + titles.get(page.title.trim().toLowerCase()) + ".")
      ids.set(page.id,app.id); titles.set(page.title.trim().toLowerCase(),app.id)
    }
  }
}

export function surfaces(f: Form, {app,project,editor}: Active) {
  const pages=app.surfaces ?? []
  const selected=f.list("Shared pages","Create another page over this app’s same records and business rules. Existing app duties control access to the shared record.","Pages",[
    ...pages.map(page=>entry(page.id,page.title,page.space,page.role || "All assigned people")),...(editor.assign?[entry("+","+ Add shared page")]:[]),
  ],editor.assign?"+":"")
  const target=pages.find(page=>page.id===selected)
  if (!editor.assign) {
    f.note("Changing the audience or adding and removing pages requires permission to assign duties.")
    if (!target) return f.heading("No shared pages")
  }
  const existingRoles=rolesOf(app)
  const duties=[choice("","All people assigned to this app"),...existingRoles.map(role=>choice(role.key,role.label))]
  const title=target?.title ?? ""
  const views=app.kind === "records" ? app.views ?? [] : []
  const fields=app.kind === "records" ? app.model.fields : []
  const blocks=app.kind === "records" ? app.blocks ?? [] : []
  f.heading(target ? "Edit shared page" : "New shared page",target ? "Page address · /apps/"+target.id : "A second queue over the same " + appSource(app) + " records. Changes, history and native checks stay on the source app.")
  f.note("Source records · "+app.title+" · "+appSource(app))
  f.field("title","Page name",title,[],"For example, My approvals")
  if (!target) f.field("id","Page address","",[],"Optional. Generated from the name, up to 24 lowercase letters, digits and hyphens.")
  f.field("space","Space",target?.space ?? app.space,[],"Shared pages can live beside other work in a space.")
  f.select("accent","Accent",accents.map(value=>choice(value,value[0]!.toUpperCase()+value.slice(1))),target?.accent ?? app.accent)
  f.select("icon","App icon",appIcons.map(value=>choice(value,value[0]!.toUpperCase()+value.slice(1))),target?.icon ?? appIcon(app))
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
    const next:SharedPage={id:route,title:safeName(values.title,"shared page title"),space:safeName(values.space,"space name",32),
      accent:values.accent as SharedPage["accent"],icon:values.icon,size:Number(values.size),role:values.role,view:values.view ?? "",
      titleField:values.titleField ?? "",summaryField:values.summaryField ?? "",blocks:Array.from({length:blocks.length},(_,index)=>values["block"+(index+1)] ?? "").filter(Boolean)}
    if (!routePattern.test(next.id) || next.id.endsWith("-") || next.id.includes("--"))
      throw Error("Use a unique route with up to 24 lowercase letters, digits and hyphens.")
    if (!/^[1-9][0-9]?$/.test(values.size)) throw Error("Choose a whole number between 1 and 24.")
    if (controls.test(next.title) || controls.test(next.space) || new Set(next.blocks).size!==next.blocks.length)
      throw Error("Use readable names and select each page block at most once.")
    const candidate=pages.slice(),index=target ? candidate.indexOf(target) : -1
    if (index>=0) candidate[index]=next
    else candidate.push(next)
    const projectCandidate={...project,apps:project.apps.map(item=>item===app?{...app,surfaces:candidate}:item)}
    checkSurfaces(projectCandidate)
    app.surfaces=candidate
    return {item:next.id,message:target ? "Shared page saved to this app draft." : "Shared page added to this app draft."}
  })
  if (target) {
    f.reorder(pages,target,"Shared page")
    if (editor.assign) f.action("remove","Remove shared page",()=>{
      pages.splice(pages.indexOf(target),1)
      return {item:"",message:"Shared page removed from this draft. The source app and its records are unchanged."}
    },"danger")
  }
  const audience=assignedPeople(project,app,f.panel.fields.find(field=>field.key==="role")?.value ?? "")
  f.note("Current audience · "+audience.length+" assigned people")
  f.note("This page creates no grants. Someone needs an existing duty on the source app before the page can show their records.")
}
