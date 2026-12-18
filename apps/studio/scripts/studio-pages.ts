import ts from "typescript"
import { appIcon, type AppDesign } from "../exact/blueprint.ts"
import type { WorkDestination } from "../exact/work-pages.ts"
import { choice, directions, entry, names, option, options, quantity, type Active, type Context, type Form } from "./studio-form.ts"
import { appIcons, effectiveAssignments, makeDesign, namespaceOf, rolesOf, safeName } from "./studio-project.ts"
import { starterModel } from "./model-source.ts"
import { pageActions, typedSource } from "./studio-compile.ts"

export function apps(f: Form, {project,editor}: Context) {
  const has = (id: string) => project.apps.some(a => a.id === id)
  const templates = [
    entry("+records","Record app","Choose fields and a starting workflow","Custom"),
    ...(!has("receivables") ? [entry("+receivables","Receivables","Reports, bank credits and allocation","Finance")] : []),
    ...(!has("cash-count") ? [entry("+cash-count","Cash count","Count, reconcile and close a till","Finance")] : []),
  ]
  const key = f.list("Apps","Build an app, choose where it belongs, and decide how people will use it.","Start with",[
    ...templates,...project.apps.map(app => entry(app.id,app.title,app.space,app.kind === "records" ? "Custom" : "Template")),
  ])
  const existing = project.apps.find(a => a.id === key)
  if (existing) {
    const {id,title,space} = existing
    const count = effectiveAssignments(project).filter(g => g.app === id).length
    f.heading(title,space + " · /apps/" + id)
    f.note(quantity(count,"assignment") + " · " + quantity(rolesOf(existing).length,"duty","duties"),
      existing.kind === "records" ? quantity(existing.model.fields.length,"field") + " · " + quantity(existing.model.steps.length,"workflow step") : "Managed domain template")
    f.action("open","Edit page",() => ({readOnly:true,app:id,section:"page",item:"@",message:""}))
    f.reorder(project.apps,existing,"App")
    if (editor.assign) f.action("remove","Remove from draft",() => {
      project.assignments = project.assignments.filter(g => g.app !== id)
      for (const group of project.groups ?? []) group.duties = group.duties.filter(g => g.app !== id)
      project.apps.splice(project.apps.indexOf(existing),1)
      return {app:"",section:"apps",item:"",message:"App and assignments removed from the draft. Stored records are retained."}
    },"danger")
    return
  }
  const template = templates.find(t => t.id === key)!
  const kind = template.id.slice(1)
  const custom = kind === "records"
  f.heading(custom ? "Create an app" : "Set up " + template.label,custom ?
    "Choose how records start. You can change the fields, workflow and duties in your draft." :
    "The template supplies the business definitions. Set amount rules and configure the page, workflow and people before release.")
  f.field("title","App name",custom ? "" : template.label,[],custom ? "For example, Expenses" : "")
  f.field("space","Space","Finance",[],"Apps in the same space appear together in Work.")
  if (custom) {
    f.field("firstField","First field","Name",[],"The required text shown as each record’s title.")
    f.select("workflow","Workflow",[choice("approval","Independent approval"),choice("simple","Records only")])
    f.field("id","App address","",[],"Optional. Generated from the name, up to 24 lowercase letters, digits and hyphens.")
    f.panel.starters=["approval","simple"].flatMap(kind=>{
      const model=starterModel("Name",kind==="approval")
      return [
        entry(kind+"/create","Create and edit",names(model.initial),model.roles.find(role=>role.create)!.label),
        ...model.steps.map(step=>entry(kind+"/"+step.key,step.label,names(step.to),model.roles.find(role=>role.key===step.role)!.label)),
      ]
    })
  }
  f.action("create","Create app",v => {
    const start=custom ? {label:safeName(v.firstField,"first field label"),review:v.workflow==="approval"} : undefined
    const app = makeDesign(kind,v.title,v.space,v.id ?? "",start)
    project.apps.push(app)
    return {app:app.id,section:"page",item:"@",message:app.title + " created in your draft."}
  })
}

export function page(f: Form, {app,dir}: Active) {
  const actions = pageActions(dir,app)
  const id = f.list("Page","Configure the record queue and where people land after each action.","Layout and actions",[
    entry("@","Record queue",app.size + (app.size === 1 ? " row · " : " rows · ") + app.space),
    ...actions.map(a => entry(a.action,app.model.steps.find(step => namespaceOf(app) + "." + step.key === a.action)?.label ??
      names(a.action.split(".")[1]!),a.scope + " → " + a.after)),
  ])
  if (id === "@") {
    f.heading("Record queue","/apps/" + app.id)
    f.field("title","App name",app.title)
    f.field("space","Space",app.space)
    f.select("icon","App icon",options(...appIcons),appIcon(app))
    f.select("accent","Accent",options("indigo","emerald","amber","violet"),app.accent)
    f.field("size","Rows per page",String(app.size),[],"Choose between 1 and 24.")
    if (app.kind === "records") {
      const fields = app.model.fields.map(option)
      f.select("titleField","Record title",[choice("","Automatic"),...fields],app.titleField ?? "")
      f.select("summaryField","Summary",[choice("","Automatic"),...fields],app.summaryField ?? "")
    }
    f.action("save","Save page",v => {
      app.title = safeName(v.title,"title")
      app.space = safeName(v.space,"space name",32)
      app.icon = v.icon
      app.accent = v.accent as AppDesign["accent"]
      if (!/^[1-9][0-9]?$/.test(v.size)) throw Error("Choose a whole number between 1 and 24.")
      app.size = Number(v.size)
      if (app.kind === "records") {
        app.titleField = v.titleField
        app.summaryField = v.summaryField
      }
      return {}
    })
    return
  }
  const action = actions.find(a => a.action === id)!
  const step = app.model.steps.find(s => namespaceOf(app) + "." + s.key === id)
  f.heading(step?.label ?? names(id.split(".")[1]!),step ?
    names(step.from) + " → " + names(step.to) + " · " + (app.model.roles.find(role=>role.key===step.role)?.label ?? names(step.role)) :
    "Choose what opens after a successful action.")
  if (action.scope !== "record")
    return f.note("This action starts from " + action.scope + " and returns to the queue after completion.")
  f.select("after","After completion",directions,action.after,"Choose whether to keep this record open or return to the queue.")
  f.action("save","Save destination",v => {
    const after = v.after as WorkDestination
    if (step) step.after = after
    else app.destinations[action.action] = after
    return {}
  })
}

export function definitions(f: Form, {app,dir}: Active) {
  const code = typedSource(dir,app)
  const source = ts.createSourceFile("model.norn.ts",code,ts.ScriptTarget.Latest)
  const items = source.statements.flatMap(node => {
    if (!ts.isVariableStatement(node)) return []
    return node.declarationList.declarations.flatMap(variable => {
      if (!variable.initializer || !ts.isCallExpression(variable.initializer)) return []
      const type = variable.initializer.expression.getText(source)
      if (!type.startsWith("Norn.")) return []
      const name = variable.name.getText(source)
      const symbol = app.kind === "records" ? name.slice(namespaceOf(app).length + 2) : name
      return [{symbol,kind:type.slice(5),text:node.getText(source)}]
    })
  })
  const id = f.list("Definitions","Inspect the typed definitions that Studio sends to the native checker.","Declarations",
    items.map(d => entry(d.symbol,d.symbol,d.kind)))
  const selected = items.find(d => d.symbol === id)
  if (!selected) return
  f.heading(selected.symbol,namespaceOf(app) + " · " + selected.kind)
  f.note(...selected.text.split("\n"))
}
