import type { AccessPage } from "../exact/access-matrix.ts"
import { fixedOptions, uiLimits } from "../exact/cardinality.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { accessChanges, accessColumns, accessGroups, accessPeople, accessRisks, countChanges, personAccess, toggleAccess, togglePerson } from "./studio-access-map.ts"
import { createFinancePolicyReader } from "./studio-finance.ts"
import { fieldValue, type Context, type Form } from "./studio-form.ts"

const choice = (id: string,label: string) => ({id,label,short:"",icon:"",tone:"",owner:""})
const limits = uiLimits()
const views = fixedOptions(limits,choice("","By role"),choice("people","By person"))
const scopes = fixedOptions(limits,choice("here","This app’s roles"),choice("all","All roles"))

export function access(f: Form,ctx: Context & {app?: {source:string}},live: Blueprint,first = ctx.app?.source ?? "",undo?: Blueprint) {
  const {project,people,editor} = ctx
  const readPolicy = ctx.financePolicy ?? createFinancePolicyReader(ctx.dir)
  const source = ctx.source ?? []
  const requested = f.panel.item
  const person = editor.assign && requested.startsWith("person:") ? people.find(item=>item.id===requested.slice(7)) : undefined
  const view: AccessPage["view"] = person ? "person" : editor.assign && (requested==="people" || requested.startsWith("person:")) ? "people" : "roles"
  f.panel.item = person ? requested : view==="people" ? view : ""
  f.panel.title = "Access"
  f.panel.caption = "What each role can do, who has it, and why."
  const editable = editor.assign && !f.panel.stale
  f.panel.access = [{
    view,views,scopes,editable,unread:ctx.source===null,
    columns:view==="roles" ? accessColumns(project,first,source) : [],
    groups:view==="roles" ? accessGroups(project,live,readPolicy,first,editable,source) : [],
    risks:view==="roles" ? accessRisks(project,people,readPolicy) : [],
    people:view==="people" ? accessPeople(project,people) : [],
    person:person ? [personAccess(project,live,person,readPolicy,ctx.seen,source)] : [],
    changes:editor.assign && view!=="person" ? accessChanges(live,project,people,readPolicy,readPolicy,source) : [],
    count:countChanges(live,project,readPolicy),undo:editable && !!undo,
  }]
  if (!editor.assign) return
  const guard = () => { if (!editor.assign) throw Error("Access management permission required.") }
  if (undo) f.action("undo","Undo",()=>{
    guard()
    const {objects,duties,assignments,groups=[]} = structuredClone(undo)
    Object.assign(project,{objects,duties,assignments,groups})
    return {item:f.panel.item,message:"Last change undone."}
  },"quiet")
  if (view==="roles") {
    f.field("cell","Access")
    f.action("change","Change access",values=>{
      guard()
      return {item:"",message:toggleAccess(project,people,fieldValue(values,"cell"))}
    })
  } else if (person) {
    f.field("duty","Role")
    f.action("change","Change role",values=>{
      guard()
      return {item:requested,message:togglePerson(project,live,people,person.id,fieldValue(values,"duty"))}
    })
  }
}
