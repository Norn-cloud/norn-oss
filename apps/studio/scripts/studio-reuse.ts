import type { AppDesign, Blueprint } from "../exact/blueprint.ts"
import { entry, quantity, type Context, type Form, type Values } from "./studio-form.ts"
import { checkBlueprint, rolesOf } from "./studio-project.ts"
import { exportStudioApp, importStudioApp } from "./studio-transfer.ts"

export function reuse(f: Form,{project,editor,people}: Context,app:AppDesign|undefined,
  checkAddresses:(before:Blueprint,next:Blueprint)=>void) {
  const personal = "Records, people, grants, shared pages and test inputs stay in the original workspace."
  const mode = f.list("Reuse app","Start a new app from a design. To work on the same records, use Shared pages instead.","Designs",[
    ...(app?.kind === "records" ? [entry("copy","Duplicate app",app.title)] : []),
    entry("import","Import design","Open a Studio app file"),
    ...(app ? [entry("export","Export design",app.title)] : []),
  ])
  if (app && mode === "export") {
    f.heading("Export " + app.title,"Save the current draft as a portable Studio app file.")
    f.note(personal,"Check field names, messages, conditions and mapping constants for private information before sharing.")
    try {
      const body = exportStudioApp(app)
      f.field("exportText","Design file",body,[],"",true)
    } catch (error) {
      f.note(error instanceof Error ? error.message : "The app cannot be exported yet.")
    }
    return
  }
  const copying = app && mode === "copy"
  f.heading(copying ? "Duplicate " + app.title : "Import a design","The new app will have its own records, duties and release review.")
  f.note(personal,"Review conditions, destination settings and mapping constants before publishing.")
  if (!editor.assign) {
    f.note("Creating a new app requires permission to assign duties.")
    return
  }
  if (!copying) f.field("importText","App design JSON","",[],"Choose a Studio app file or paste its contents. Up to 128 KB.",true)
  f.field("title","New app name",copying ? app.title + " copy" : "")
  f.field("id","New app address","",[],copying ? "Optional. Generated from the name." :
    "Defaults to the app name. Use receivables or cash-count for the corresponding finance template.")
  f.field("space","Space",copying ? app.space : "")
  const read = (v:Values) => {
    const id = v.id || v.title.toLowerCase().replace(/[^a-z0-9]+/g,"-").replace(/^-|-$/g,"")
    const design = importStudioApp(copying ? exportStudioApp(app) : v.importText,
      {id,title:v.title,space:v.space,existingIds:project.apps.flatMap(a=>[a.id,...(a.surfaces ?? []).map(p=>p.id)])},people)
    const next = {...project,apps:[...project.apps,design]}
    checkBlueprint(next,people)
    checkAddresses(project,next)
    return design
  }
  f.action("run","Check design",v=>{
    const draft = read(v)
    const {rules,fields,steps} = draft.model
    const lines = [
      draft.title + " · " + draft.space + " · /apps/" + draft.id,
      draft.kind === "records" ? quantity(fields.length,"field") + " · " + quantity(steps.length,"workflow step") : "Managed template · " + draft.kind,
      rules.length + " rules · " + (draft.pipeline?.fields.length ?? 0) + " mappings",
      "Unassigned duties · " + rolesOf(draft).map(role=>role.label).join(", "),
    ]
    return {readOnly:true,lines,message:"Design accepted. Test the draft with assigned people before publishing."}
  },"quiet")
  f.action("import",copying ? "Duplicate app" : "Import app",v=>{
    const draft = read(v)
    project.apps.push(draft)
    return {app:draft.id,section:"page",item:"@",message:draft.title + " added to your private draft. Assign duties before testing it."}
  })
}
