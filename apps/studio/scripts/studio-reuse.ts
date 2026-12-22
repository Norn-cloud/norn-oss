import { addDesign, projectionOf, resolveApp } from "./studio-ontology.ts"
import type { AppDesign, Blueprint } from "../exact/blueprint.ts"
import { entry, fieldValue, quantity, type Context, type Form, type Values } from "./studio-form.ts"
import { checkBlueprint, rolesOf } from "./studio-project.ts"
import { exportStudioApp, importStudioApp } from "./studio-transfer.ts"

export function duplicateProjection(app:AppDesign,id:string,title:string,space:string) {
  const {examples,scenario,sampleCsv,surfaces,feed,...page}=projectionOf(app)
  return structuredClone({...page,id,title,space})
}

export function reuse(f: Form,{project,editor,people,dir}: Context,app:AppDesign|undefined,
  checkAddresses:(before:Blueprint,next:Blueprint)=>void) {
  const personal = "Records, people, grants, shared pages and test inputs stay in the original workspace."
  const mode = f.list("Reuse app","Duplicate a page over the same company object or import a design as a separate object.","Designs",[
    ...(app ? [entry("copy","Duplicate app",app.title,"Shared object")] : []),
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
  const copying = mode === "copy" && app
  f.heading(copying ? "Duplicate " + app.title : "Import a design",copying ?
    "Both apps will use "+app.name+" and its existing records, workflow and duties." :
    "This creates a new company object and unassigned duties.")
  if (copying) f.note("Page settings and mappings can change independently. Saved tests, sample inputs, shared pages and source connections stay in the original app.")
  else f.note(personal,"Review conditions, destination settings and mapping constants before publishing.")
  if (!editor.assign) {
    f.note("Creating a new app requires permission to assign duties.")
    return
  }
  if (!copying) f.field("importText","App design JSON","",[],"Choose a Studio app file or paste its contents. Up to 128 KB.",true)
  f.field("title","New app name",copying ? app.title + " copy" : "")
  f.field("id","New app address","",[],copying ? "Optional. Generated from the name." :
    "Defaults to the app name. Use receivables or cash-count for the corresponding finance template.")
  f.field("space","Space",copying ? app.space : project.apps[0]?.space ?? "Work")
  if (!copying) f.field("objectKey","Permanent ID","",[],"Optional for records. Defaults to the new app name. Installed templates keep their existing object keys.")
  f.rest("space")
  f.permanent("id","address","title")
  if (!copying) f.permanent("objectKey","key","title")
  const read = (v:Values) => {
    const title=fieldValue(v,"title"),space=fieldValue(v,"space")
    const id = fieldValue(v,"id")
    const next = structuredClone(project)
    const design = copying ? resolveApp(next,duplicateProjection(app,id,title,space)) :
      importStudioApp(fieldValue(v,"importText"),{id,title,space,...(v.objectKey ? {objectKey:v.objectKey} : {}),
        existingSources:project.objects.map(item=>item.source),existingIds:project.apps.flatMap(a=>[a.id,...(a.surfaces ?? []).map(p=>p.id)])},people,dir)
    if (copying) next.apps.push(projectionOf(design))
    else addDesign(next,design)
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
      copying ? "Shared company object · "+draft.name+" · "+draft.source : "Unassigned duties · " + rolesOf(draft).map(role=>role.label).join(", "),
    ]
    return {readOnly:true,lines,message:"Design accepted. Test the draft with assigned people before publishing."}
  },"quiet")
  f.action("import",copying ? "Duplicate app" : "Import app",v=>{
    const draft = read(v)
    if (copying) {
      project.apps.push(projectionOf(draft))
      return {app:draft.id,section:"page",item:"@",message:draft.title+" now uses "+draft.name+" and its existing duties."}
    }
    addDesign(project,draft)
    return {app:draft.id,section:"page",item:"@",message:draft.title + " added to your private draft. Assign duties before testing it."}
  })
}
