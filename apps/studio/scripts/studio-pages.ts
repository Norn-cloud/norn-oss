import ts from "typescript"
import { addDesign, addObject, companyObject, projectionOf, resolveApp } from "./studio-ontology.ts"
import { appIcon, type AppDesign } from "../exact/blueprint.ts"
import type { WorkDestination } from "../exact/work-pages.ts"
import { choice, directions, entry, fieldValue, names, option, options, quantity, type Active, type Context, type Form, type Values } from "./studio-form.ts"
import { appIcons, designFor, makeDesign, makeObject, rolesOf, safeName } from "./studio-project.ts"
import { placeFields, whereFields, placeName, savePlace } from "./studio-places.ts"
import { objectGrants } from "./studio-permissions.ts"
import { sourceApp } from "./studio-source-rules.ts"
import { installedObjects, objectTitle } from "./studio-declarations.ts"
import { moduleUses, rootOf } from "./source-modules.ts"
import { plainName } from "../exact/model-graph.ts"
import { recordSeparation } from "./studio-reuse.ts"
import { starterModel } from "./model-source.ts"
import { packSetup, studioPacks } from "./studio-packs.ts"
import { pageActions, typedSource, type RecordMatch } from "./studio-compile.ts"

export function apps(f: Form, ctx:Context, matches:RecordMatch[]) {
  const {project,editor,dir}=ctx
  const available=studioPacks(dir).filter(pack=>!project.objects.some(object=>object.source===pack.object.source))
  const templates = [
    entry("+records","Record page","Start with a new company object","Custom"),
    ...available.map(pack=>entry(pack.key,pack.first.title,pack.summary,"Ready-made")),
    entry("+domains","Domain model","Define types, keys and relationships","Model"),
    entry("+object","New company object","Define records before adding a page"),
  ]
  const installed=installedObjects(project), told=new Map(ctx.installed?.map(object=>[object.type,object]))
  const offered=installed.filter(object=>!ctx.installed || told.has(object.name) || sourceApp(object.name)===f.panel.item)
  const key = f.list("All pages","Use a company object on as many pages as you need. Fields, rules and roles apply everywhere.","Start with",[
    ...templates,...project.objects.map(object=>entry("object/"+object.source,object.name,"Edit object or add a page","Company object")),
    ...offered.map(object=>entry(sourceApp(object.name),told.get(object.name)?.label ?? objectTitle(object),told.get(object.name)?.place ?? plainName(rootOf(object.name)),"From source")),
    ...project.apps.map(app=>entry(app.id,app.title,placeName(ctx,app),"Page")),
  ])
  const projection = project.apps.find(a => a.id === key)
  if (projection) {
    const existing=resolveApp(project,projection)
    const {id,title} = existing
    const count = objectGrants(project).filter(g => g.source === existing.source).length
    f.heading(title,placeName(ctx,existing) + " · /apps/" + id)
    f.note("Company object · "+existing.name,
      quantity(count,"assignment") + " · " + quantity(rolesOf(existing).length,"role"),
      existing.kind === "records" ? quantity(existing.model.fields.length,"field") + " · " + quantity(existing.model.steps.length,"workflow step") : "Managed domain template")
    f.action("open","Edit page",() => ({readOnly:true,app:id,section:"page",item:"@",message:""}))
    f.action("source","Open company object",()=>({readOnly:true,item:"object/"+existing.source,message:""}),"quiet")
    f.reorder(project.apps,projection,"Page")
    if (editor.assign) f.action("remove","Remove from draft",() => {
      if (project.apps.some(app=>app.feed?.app===id)) throw Error("Disconnect the saved views used by other imports before removing this page.")
      project.apps.splice(project.apps.indexOf(projection),1)
      return {app:"",section:"apps",item:"object/"+existing.source,message:"Page removed. The company object, roles and stored records are unchanged."}
    },"danger")
    return
  }
  const shipped=installed.find(object=>sourceApp(object.name)===key)
  if (shipped) {
    const seen=told.get(shipped.name), owner=seen?.app ?? plainName(rootOf(shipped.name))
    const parts=[...new Set(moduleUses(project).filter(use=>use.id===shipped.name).map(use=>use.part))]
    f.heading(seen?.label ?? objectTitle(shipped),seen?.place)
    f.note("Installed from source · "+owner,
      quantity(shipped.fields.length,"field")+" · "+quantity(shipped.links.length,"link"),
      parts.length ? "Used in Studio by "+parts.join(", ") : "Studio parts can read and link to these records. Only "+owner+" changes them.")
    f.action("rules","Edit rules",()=>({readOnly:true,app:key,section:"rules",item:"",message:""}),"quiet")
    return
  }
  const object=project.objects.find(o=>"object/"+o.source===key)
  if (object) {
    const apps=project.apps.filter(p=>p.source===object.source)
    f.heading(object.name,"Shared company object · "+object.source)
    f.note(apps.length ? "Used by "+apps.map(p=>p.title).join(", ") : "No pages use this object yet.",
      "A new page uses the same records, history, rules and roles. Changing one page leaves the others as they are.",
      "Company roles · "+Object.values(object.bindings).map(id=>project.duties.find(d=>d.id===id)?.label ?? id).join(", "))
    f.action("edit","Edit company object",()=>({readOnly:true,app:key,section:object.kind==="records" ? "model" : "rules",item:"",message:""}),"quiet")
    if (!editor.assign) return
    placeFields(f,ctx,apps[0])
    f.field("title","Page name",apps.length?"":object.name)
    f.select("icon","Page icon",options(...appIcons),appIcon(object))
    f.field("id","Page address","",[],"Optional. The address identifies this page only.")
    f.action("create","Create page",v=>{
      const app=designFor(object,fieldValue(v,"title"),"App",fieldValue(v,"id"))
      saveIcon(app,v)
      savePlace(ctx,app,v)
      project.apps.push(projectionOf(app))
      return {app:app.id,section:"page",item:"@",message:app.title+" now uses "+object.name+"."}
    })
    recordSeparation(f,project,object,matches)
    return
  }
  if (key==="+domains") {
    f.heading("Domain model","Compose packs and define objects independently of their screens.")
    f.action("open","Open model",()=>({section:"ontology",item:"",readOnly:true,message:""}))
    return
  }
  if (key==="+object") {
    f.heading("New company object","Keep the object even when no page uses it.")
    f.field("name","Object name","",[],"For example, Leave request")
    f.field("objectKey","Stable key","",[],"Optional. Generated from the object name.")
    f.field("firstField","First field","Name")
    f.select("workflow","How it works",[choice("approval","Approval by another person"),choice("simple","Records only")])
    if (editor.assign) f.action("create","Create object",v=>{
      const fresh=makeObject("records",fieldValue(v,"name"),fieldValue(v,"objectKey"),safeName(fieldValue(v,"firstField"),"first field label"),fieldValue(v,"workflow")==="approval")
      addObject(project,fresh)
      return {section:"apps",item:"object/"+fresh.source,message:fresh.name+" added to the company ontology."}
    })
    return
  }
  const selected=available.find(pack=>pack.key===key)
  if (selected) return packSetup(f,ctx,selected)
  if (key!=="+records") throw Error("Choose an available page or company object.")
  f.heading("Create a page","This page gets its own records. To show records you already have, choose them in the list.")
  const appFields=whereFields(f,ctx)
  f.field("title","Page name","",[],"For example, Expenses")
  f.select("icon","Page icon",options(...appIcons),appIcon({kind:"records"}))
  f.select("workflow","How it works",[choice("approval","Approval by another person"),choice("simple","Records only")])
  appFields()
  f.field("objectName","Company object","",[],"Optional. Defaults to the page name and keeps its identity when the page changes.")
  f.field("objectKey","Object key","",[],"Optional. A stable key for the business object, independent of the page address.")
  f.field("firstField","First field","Name",[],"The required text shown as each record’s title.")
  f.field("id","Page address","",[],"Optional. Generated from the name, up to 24 lowercase letters, digits and hyphens.")
  f.panel.starters=["approval","simple"].flatMap(kind=>{
    const model=starterModel("Name",kind==="approval")
    return [
      entry(kind+"/create","Create and edit",names(model.initial),model.roles.find(role=>role.create)!.label),
      ...model.steps.map(step=>entry(kind+"/"+step.key,step.label,names(step.to),model.roles.find(role=>role.key===step.role)!.label)),
    ]
  })
  if (!editor.assign) return
  f.action("create","Create page",v => {
    const start={name:fieldValue(v,"objectName"),objectKey:fieldValue(v,"objectKey"),label:safeName(fieldValue(v,"firstField"),"first field label"),review:fieldValue(v,"workflow")==="approval"}
    const app = makeDesign("records",fieldValue(v,"title"),"App",fieldValue(v,"id"),start)
    saveIcon(app,v)
    savePlace(ctx,app,v)
    addDesign(project,app)
    return {app:app.id,section:"page",item:"@",message:app.title + " created in your draft."}
  })
}

function saveIcon(app:AppDesign,v:Values) {
  const icon=fieldValue(v,"icon")
  if (icon!==appIcon(app)) app.icon=icon
}

export function page(f: Form, ctx: Active) {
  const {app,dir}=ctx
  const actions = pageActions(dir,app)
  const id = f.list("Page setup","Configure the record queue and where people land after each action.","Layout and actions",[
    entry("@","Record queue",app.size + (app.size === 1 ? " row · " : " rows · ") + placeName(ctx,app)),
    ...actions.map(a => entry(a.action,app.model.steps.find(step => app.source + "." + step.key === a.action)?.label ??
      names(a.action.split(".")[1]!),a.scope + " → " + a.after)),
  ])
  if (id === "@") {
    f.heading("Record queue","/apps/" + app.id)
    placeFields(f,ctx,app,app,true)
    f.field("title","Page name",app.title)
    f.select("icon","Page icon",options(...appIcons),appIcon(app))
    f.select("accent","Accent",options("indigo","emerald","amber","violet"),app.accent)
    f.field("size","Rows per page",String(app.size),[],"Choose between 1 and 24.")
    if (app.kind === "records") {
      const fields = app.model.fields.map(option)
      f.select("titleField","Record title",[choice("","Automatic"),...fields],app.titleField ?? "")
      f.select("summaryField","Summary",[choice("","Automatic"),...fields],app.summaryField ?? "")
    }
    f.action("save","Save page",v => {
      app.title = safeName(fieldValue(v,"title"),"title")
      const icon = fieldValue(v,"icon"), titleField = fieldValue(v,"titleField"), summaryField = fieldValue(v,"summaryField")
      if (icon !== appIcon(app)) app.icon = icon
      savePlace(ctx,app,v,app)
      app.accent = fieldValue(v,"accent") as AppDesign["accent"]
      if (!/^[1-9][0-9]?$/.test(fieldValue(v,"size"))) throw Error("Choose a whole number between 1 and 24.")
      app.size = Number(fieldValue(v,"size"))
      if (app.kind === "records") {
        if (titleField !== (app.titleField ?? "")) app.titleField = titleField
        if (summaryField !== (app.summaryField ?? "")) app.summaryField = summaryField
      }
      return {}
    })
    return
  }
  const action = actions.find(a => a.action === id)!
  const step = app.model.steps.find(s => app.source + "." + s.key === id)
  f.heading(step?.label ?? names(id.split(".")[1]!),step ?
    names(step.from) + " → " + names(step.to) + " · " + (app.model.roles.find(role=>role.key===step.role)?.label ?? names(step.role)) :
    "Choose what opens after a successful action.")
  if (action.scope !== "record")
    return f.note("This action starts from " + action.scope + " and returns to the queue after completion.")
  f.select("after","After completion",directions,action.after,"Choose whether to keep this record open or return to the queue.")
  f.action("save","Save destination",v => {
    const after = fieldValue(v,"after") as WorkDestination
    app.destinations[action.action] = after
    return {}
  })
}

export function definitions(f: Form, {app,dir,project}: Active) {
  const code = typedSource(dir,companyObject(project,app.source))
  const source = ts.createSourceFile("model.norn.ts",code,ts.ScriptTarget.Latest)
  const items = source.statements.flatMap(node => {
    if (!ts.isVariableStatement(node)) return []
    return node.declarationList.declarations.flatMap(variable => {
      if (!variable.initializer || !ts.isCallExpression(variable.initializer)) return []
      const type = variable.initializer.expression.getText(source)
      if (!type.startsWith("Norn.")) return []
      const name = variable.name.getText(source)
      const symbol = app.kind === "records" ? name.slice(app.source.length + 2) : name
      return [{symbol,kind:type.slice(5),text:node.getText(source)}]
    })
  })
  const id = f.list("Definitions","Inspect the typed definitions that Studio sends to the native checker.","Declarations",
    items.map(d => entry(d.symbol,d.symbol,d.kind)))
  const selected = items.find(d => d.symbol === id)
  if (!selected) return
  f.heading(selected.symbol,app.source + " · " + selected.kind)
  f.note(...selected.text.split("\n"))
}
