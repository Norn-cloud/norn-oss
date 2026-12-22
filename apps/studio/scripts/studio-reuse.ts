import type { StudioStore } from "./studio-store.ts"
import { addDesign, projectionOf, resolveApp } from "./studio-ontology.ts"
import type { AppDesign, Blueprint, CompanyObject } from "../exact/blueprint.ts"
import { choice, entry, fieldValue, quantity, type Context, type Form, type Values } from "./studio-form.ts"
import { checkBlueprint, rolesOf, safeName } from "./studio-project.ts"
import { exportStudioApp, importStudioApp } from "./studio-transfer.ts"
import { matchingPeers, type RecordMatch } from "./studio-compile.ts"

function separationFields(f:Form,records:CompanyObject[]) {
  f.select("separateFrom","Matching record type",[choice("","No match"),...records.map(object=>choice(object.source,object.name+" · "+object.source))],
    "","Choose a type the checker flagged as a match. If both apps should share records, use the existing object.")
  f.field("separationReason","Why keep these records separate?","",[],"Explain which business events the two types track.")
}

function separate(object:CompanyObject,matches:CompanyObject[],v:Values) {
  const original=matches.find(other=>other.source===v.separateFrom)
  if (!original) throw Error("Choose the company record type that matches this design.")
  if (!v.separationReason) throw Error("Explain why these records must be kept separate or use the existing object.")
  object.independentOf={source:original.source,reason:safeName(v.separationReason,"reason for separate records",240)}
}

export function recordSeparation(f:Form,project:Blueprint,object:CompanyObject,matches:RecordMatch[]) {
  if (object.kind!=="records") return
  if (object.independentOf) {
    f.note("Kept separate from "+object.independentOf.source+" · "+object.independentOf.reason)
    f.action("clear-separation","Remove separation reason",()=>{
      delete object.independentOf
      return {message:"Separation reason removed. Review the draft before publishing."}
    },"quiet")
    return
  }
  const peers=matchingPeers(matches,project.objects,object)
  if (!peers.length) return
  separationFields(f,peers)
  f.action("separate","Keep records separate",v=>{
    separate(object,peers,v)
    return {message:"Separation reason saved for release review."}
  },"quiet")
}

export function duplicateProjection(app:AppDesign,id:string,title:string,space:string) {
  const {examples,scenario,sampleCsv,surfaces,feed,...page}=projectionOf(app)
  return structuredClone({...page,id,title,space})
}

export function reuse(f: Form,{project,editor,people,dir}: Context,app:AppDesign|undefined,
  {checkAddresses,matchingRecords}:Pick<StudioStore,"checkAddresses"|"matchingRecords">) {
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
    "Both apps will use the same object and its existing records, workflow and roles." :
    "This creates a new company object and unassigned roles.")
  if (copying) f.note("Page settings and mappings can change independently. Saved tests, sample inputs, shared pages and source connections stay in the original app.")
  else f.note(personal,"Review conditions, destination settings and mapping constants before publishing.")
  if (!editor.assign) {
    f.note("Creating a new app requires permission to assign roles.")
    return
  }
  if (!copying) f.field("importText","File contents","",[],"Up to 128 KB.",true)
  f.field("title","New app name",copying ? app.title + " copy" : "")
  f.field("id","New app address","",[],copying ? "Optional. Generated from the name." :
    "Defaults to the app name. Use receivables or cash-count for the corresponding finance template.")
  f.field("space","Space",copying ? app.space : project.apps[0]?.space ?? "Work")
  if (!copying) f.field("objectKey","Permanent ID","",[],"Optional for records. Defaults to the new app name. Installed templates keep their existing object keys.")
  f.rest("space")
  f.permanent("id","address","title")
  if (!copying) f.permanent("objectKey","key","title")
  const records = project.objects.filter(object=>object.kind==="records")
  if (!copying && records.length) separationFields(f,records)
  f.rest("separateFrom", "separationReason")
  const read = (v:Values) => {
    const title=fieldValue(v,"title"),space=fieldValue(v,"space")
    const id = fieldValue(v,"id")
    const next = structuredClone(project)
    const design = copying ? resolveApp(next,duplicateProjection(app,id,title,space)) :
      importStudioApp(fieldValue(v,"importText"),{id,title,space,...(v.objectKey ? {objectKey:v.objectKey} : {}),
        existingSources:project.objects.map(item=>item.source),existingIds:project.apps.flatMap(a=>[a.id,...(a.surfaces ?? []).map(p=>p.id)])},people,dir)
    const matches = !copying && design.kind==="records" ? matchingRecords(records,design) : []
    if (copying) next.apps.push(projectionOf(design))
    else {
      if (v.separateFrom || v.separationReason) separate(design,matches,v)
      addDesign(next,design)
    }
    checkBlueprint(next,people)
    checkAddresses(project,next)
    const match=matches.find(object=>object.source!==design.independentOf?.source)
    if (match && design.independentOf) throw Error("This design also matches "+match.name+". Choose an existing object or change the model before importing.")
    if (match) throw Error("This design matches "+match.name+". Select it and explain why records must be separate, or use Duplicate app to share them.")
    return design
  }
  f.action("run","Check design",v=>{
    const draft = read(v)
    const {rules,fields,steps} = draft.model
    const lines = [
      draft.title + " · " + draft.space + " · /apps/" + draft.id,
      draft.kind === "records" ? quantity(fields.length,"field") + " · " + quantity(steps.length,"workflow step") : "Managed template · " + draft.kind,
      rules.length + " rules · " + (draft.pipeline?.fields.length ?? 0) + " mappings",
      copying ? "Shared company object · "+draft.name+" · "+draft.source : "Unassigned roles · " + rolesOf(draft).map(role=>role.label).join(", "),
    ]
    if (!copying && draft.independentOf)
      lines.push(draft.source+".Record stays separate from "+draft.independentOf.source+".Record · "+draft.independentOf.reason)
    return {readOnly:true,lines,message:"Design accepted. Test the draft with assigned people before publishing."}
  },"quiet")
  f.action("import",copying ? "Duplicate app" : "Import app",v=>{
    const draft = read(v)
    if (copying) {
      project.apps.push(projectionOf(draft))
      return {app:draft.id,section:"page",item:"@",message:draft.title+" now uses "+draft.name+" and its existing roles."}
    }
    addDesign(project,draft)
    return {app:draft.id,section:"page",item:"@",message:draft.title + " added to your private draft. Assign roles before testing it."}
  })
}
