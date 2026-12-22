import type { AppRole, Blueprint } from "../exact/blueprint.ts"
import { modelRole } from "../exact/blueprint.ts"
import type { AccessAction, AccessCell, AccessMatrix, AccessRow } from "../exact/access-matrix.ts"
import { declaredClaims, type AccessRelation, type Capability, type Condition } from "../exact/access-relation.ts"
import { createFinancePolicyReader, financeRoleActions } from "./studio-finance.ts"
import { draftRelation } from "./studio-compile.ts"
import { principalsOf } from "./access-principals.ts"
import { checkBlueprint, pack, rolesOf } from "./studio-project.ts"
import { companyGrants, defaultDuty, dutyOf } from "./studio-ontology.ts"
import { bool, choice, entry, fieldValue, keyFor, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

type Section = "people" | "roles"
type Column = AccessAction & { capability: Capability; target: string }

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase()+part.slice(1)).join(" ")
const sentence = (value: string) => {
  const words = value.replace(/_id$/,"").split(/[_-]/).filter(Boolean).join(" ")
  return words ? words[0]!.toUpperCase()+words.slice(1) : value
}
const local = (id: string) => id.slice(id.lastIndexOf(".")+1)
const titled = (id: string) => humanize(local(id).replace(/([a-z])([A-Z])/g,"$1 $2"))
const operators: Record<string,string> = {eq:"=",ne:"≠",gt:">",ge:"≥",lt:"<",le:"≤"}

function conditionText(condition: Condition, app: Active["app"]) {
  if ("raw" in condition) return "a native condition"
  const field = app.model.fields.find(item => item.key === condition.field)?.label ?? sentence(condition.field)
  if (condition.principal && condition.value === "subject_id")
    return condition.op === "ne" ? "a different person from "+field : condition.op === "eq" ? "the same person as "+field : field+" "+(operators[condition.op] ?? condition.op)+" the actor"
  if (condition.principal) return field+" "+(operators[condition.op] ?? condition.op)+" the actor’s "+sentence(condition.value)
  return field+" "+(operators[condition.op] ?? condition.op)+" "+condition.value
}

function columns(relation: AccessRelation, namespace: string): Column[] {
  const checks = (target: string) => [...new Set(relation.constraints.filter(item => item.target === target && item.kind !== "marking")
    .map(item => sentence(local(item.label))))]
  const detail = (id: string, extra: string[]) => [id,...(extra.length ? ["checks "+extra.join(", ")] : [])].join(" · ")
  const markings = relation.markings.filter(marking => marking.id.startsWith(namespace+"."))
  return [
    ...relation.objects.filter(object => object.namespace === namespace).map(object => ({id:"read:"+object.id,label:"Read "+titled(object.id),
      detail:object.id,capability:"read" as const,target:object.id})),
    ...relation.actions.filter(action => action.namespace === namespace).map(action => ({id:action.id,label:titled(action.id),
      detail:detail(action.id,checks(action.id)),capability:"run" as const,target:action.id})),
    ...markings.map(marking => ({id:"reveal:"+marking.id,label:"Reveal "+titled(marking.label),detail:marking.id+" · reveal on request",capability:"reveal" as const,target:marking.id})),
    ...markings.map(marking => ({id:"declassify:"+marking.id,label:"Share "+titled(marking.label),detail:marking.id+" · declassify",capability:"declassify" as const,target:marking.id})),
  ]
}

function cellsFor(relation: AccessRelation, app: Active["app"], list: Column[], roles: ReadonlySet<string>): AccessCell[] {
  return list.map(column => {
    const held = relation.grants.filter(grant => roles.has(grant.role) && grant.capability === column.capability && grant.target === column.target)
    const open = held.find(grant => !grant.conditions.length)
    if (open) return {id:column.id,state:"granted",label:"Granted",detail:column.detail+" · granted by "+open.policy}
    if (!held.length) return {id:column.id,state:"none",label:"—",detail:column.detail}
    const when = [...new Set(held.map(grant => grant.conditions.map(item => conditionText(item,app)).join(" and ")))]
    return {id:column.id,state:"constrained",label:"Granted · checked",detail:"Only for "+when.join(", or ")}
  })
}

export function accessMatrix(ctx: Active, section: Section = "people", selected = ""): AccessMatrix {
  const {app,project,people} = ctx
  const namespace = app.kind === "records" ? app.source : pack(app.kind).namespace
  let relation: AccessRelation
  try { relation = draftRelation(ctx.dir,project) }
  catch (error) {
    return { title:section === "roles" ? "Duty action coverage" : "Effective access by person",
      caption:"Access is unknown until the draft compiles. "+(error instanceof Error ? error.message : String(error)),
      scope:`${app.title} · ${app.space} · ${namespace}`,count:"Unavailable",selected,empty:true,actions:[],rows:[],claims:[] }
  }
  const list = columns(relation,namespace)
  const actions = list.map(({capability: _,target: _target,...action}): AccessAction => action)
  const bound = rolesOf(app).map(role => ({key:role.key,label:role.label,duty:dutyOf(app,role.key)}))
  const granting = [...new Set(relation.grants.filter(grant => grant.namespace === namespace).map(grant => grant.role))]
  const relevant = [...new Set([...bound.map(role => role.duty),...granting])]
  const dutyTitle = (duty: string) => project.duties.find(item => item.id === duty) ? companyDutyLabel(ctx,duty) : bound.find(role => role.duty === duty)?.label ?? duty
  const direct = new Set(project.assignments.map(grant => JSON.stringify([grant.user,grant.duty])))
  const groupSources = new Map<string,string[]>()
  for (const group of project.groups ?? []) for (const user of group.members) for (const duty of group.duties) {
    const key = JSON.stringify([user,duty])
    groupSources.set(key,[...groupSources.get(key) ?? [],group.label])
  }
  const held = new Map(principalsOf(project).map(person => [person.id,person.roles]))
  const rows: AccessRow[] = section === "roles"
    ? relevant.map(duty => {
        const role = bound.find(item => item.duty === duty)
        const assigned = project.assignments.filter(grant => grant.duty === duty).length
        const inherited = (project.groups ?? []).filter(group => group.duties.includes(duty)).length
        return { id:role ? `role:${role.key}` : `role:company:${duty}`,label:role?.label ?? project.duties.find(item => item.id === duty)?.label ?? duty,
          detail:`Company duty · ${companyDutyLabel(ctx,duty)} · ${assigned} direct ${assigned === 1 ? "person" : "people"} · ${inherited} groups`,tag:"Duty",
          cells:cellsFor(relation,app,list,new Set([duty])) }
      })
    : people.map(person => {
        const duties = (held.get(person.id) ?? []).filter(duty => relevant.includes(duty))
        const labels = duties.map(duty => {
          const sources = groupSources.get(JSON.stringify([person.id,duty])) ?? []
          return sources.length ? `${dutyTitle(duty)} · ${sources.join("/")}` : `${dutyTitle(duty)} · direct`
        })
        const hasDirect = duties.some(duty => direct.has(JSON.stringify([person.id,duty])))
        const hasInherited = duties.some(duty => groupSources.has(JSON.stringify([person.id,duty])))
        return { id:`user:${person.id}`,label:person.name,detail:labels.length ? labels.join(" · ") : "No duty on this object",tag:hasInherited ? (hasDirect ? "Direct + group" : "Group") : hasDirect ? "Direct" : "Unassigned",
          cells:cellsFor(relation,app,list,new Set(duties)) }
      })
  return { title:section === "roles" ? "Duty action coverage" : "Effective access by person",
    caption:section === "roles" ? "Every column comes from this draft’s compiled policy." : "Direct assignments and workspace group duties combine for this app. Removing one source keeps access granted by another.",
    scope:`${app.title} · ${app.space} · ${namespace} · reads, actions, reveals and shares from the compiled policy of this draft.`,
    count:`${rows.length} ${section === "roles" ? "duties" : "people"}`,
    selected,empty:rows.length === 0,actions,rows,
    claims:declaredClaims(relation,claim => claim.action.slice(0,claim.action.lastIndexOf(".")) === namespace,titled) }
}

function assertCanAssign({editor}: Active) {
  if (!editor.assign) throw Error("Access management permission required.")
}

function identify(f: Form, label: string, existing?: {key:string;label:string}) {
  f.field("label",label,existing?.label)
  if (!existing) f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters and digits.")
}

function roleKey(values: Values, existing?: AppRole) {
  return existing?.key ?? (fieldValue(values,"key") || keyFor(fieldValue(values,"label")))
}

function companyDutyLabel(ctx:Active,duty:string) {
  const label=ctx.project.duties.find(item=>item.id===duty)?.label??duty
  const objects=ctx.project.objects.filter(object=>Object.values(object.bindings).includes(duty)).map(object=>object.name)
  return `${label} · ${duty}${objects.length?` · ${objects.join(", ")}`:" · not bound to an object"}`
}

function assignmentLabels(ctx: Active, role: string) {
  const duty=dutyOf(ctx.app,role)
  return companyGrants(ctx.project).filter(grant => grant.duty === duty)
    .map(grant => {
      const person = ctx.people.find(item => item.id === grant.user)?.name ?? "Former member"
      const groups = (ctx.project.groups ?? []).filter(group => group.members.includes(grant.user) && group.duties.includes(duty))
      return groups.length ? `${person} · ${groups.map(group => group.label).join("/")}` : person
    })
}

export function modelRoles(f: Form, ctx: Active) {
  const {app,editor,project,people} = ctx
  if (f.panel.item.startsWith("company:")) {
    const id=f.panel.item.slice("company:".length),duty=project.duties.find(item=>item.id===id)
    if (!duty) return
    const bound=project.objects.flatMap(object=>rolesOf(object).filter(role=>object.bindings[role.key]===duty.id)
      .map(role=>object.name+" · "+role.label))
    const grants=companyGrants(project).filter(grant=>grant.duty===duty.id)
    f.heading(duty.label,"Company-wide duty · "+duty.id)
    f.field("label","Duty name",duty.label)
    f.note("Used by · "+(bound.join(" · ")||"No object actions"))
    f.note("Assigned to · "+(grants.map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one"))
    if (!editor.assign) return f.note("Access management permission required.")
    f.action("save","Save company duty",values=>{
      assertCanAssign(ctx)
      const updated={...duty,label:fieldValue(values,"label").trim()}
      if (!updated.label||updated.label.length>120) throw Error("Enter a duty name of up to 120 characters.")
      const duties=project.duties.map(item=>item.id===duty.id?updated:item)
      checkBlueprint({...project,duties},people);project.duties=duties
      return {item:"company:"+duty.id,message:"Company duty updated across every object that uses it."}
    })
    if (!bound.length&&!grants.length&&!(project.groups??[]).some(group=>group.duties.includes(duty.id))) f.action("remove","Remove unused company duty",()=>{
      assertCanAssign(ctx);project.duties=project.duties.filter(item=>item.id!==duty.id);checkBlueprint(project,people)
      return {item:"",message:"Unused company duty removed."}
    },"danger")
    else f.note("This duty is in use. Remove its assignments and object bindings before deleting it.")
    return
  }
  if (app.kind !== "records") {
    const roles=rolesOf(app),object=project.objects.find(item=>item.source===app.source)!
    const readPolicy=ctx.financePolicy ?? createFinancePolicyReader(ctx.dir)
    const key=f.list("Duties","Bind each native permission to a company duty. The native action checks remain in force.","Company authority",[
      ...roles.map(role=>entry("role:"+role.key,role.label,financeRoleActions(app,role.key,readPolicy).map(humanize).join(" · "),companyDutyLabel(ctx,dutyOf(app,role.key)))),
      ...project.duties.map(duty=>entry("company:"+duty.id,companyDutyLabel(ctx,duty.id),"Company duty · "+duty.id)),
      ...(editor.assign?[entry("+company","+ Add company duty")]:[]),
    ])
    if (key==="+company") {
      f.heading("New company duty","This duty can bind to finance actions and be assigned across the company.")
      f.field("label","Duty name");f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
      f.action("create-duty","Create company duty",values=>{
        assertCanAssign(ctx);const id="duty_"+(fieldValue(values,"key")||keyFor(fieldValue(values,"label")))
        if(project.duties.some(item=>item.id===id))throw Error("Choose a unique company duty key.")
        const duty={id,label:fieldValue(values,"label").trim()};if(!duty.label||duty.label.length>120)throw Error("Enter a duty name of up to 120 characters.")
        project.duties.push(duty);checkBlueprint(project,people)
        return {item:"company:"+id,message:"Company duty created. Bind it to finance actions and assign it to people or groups."}
      })
      return
    }
    const selected=roles.find(role=>"role:"+role.key===key)
    if (!selected) return
    const bound=dutyOf(app,selected.key)
    f.heading(selected.label,"Company capability · "+financeRoleActions(app,selected.key,readPolicy).map(humanize).join(" · "))
    f.note("Assigned to · "+(assignmentLabels(ctx,selected.key).join(", ")||"No one"))
    if(!editor.assign)return f.note("Access management permission required.")
    const available=project.duties.filter(duty=>duty.id===bound||!Object.entries(object.bindings).some(([role,id])=>role!==selected.key&&id===duty.id))
    f.select("binding","Company duty",available.map(duty=>choice(duty.id,companyDutyLabel(ctx,duty.id))),bound,"A company duty can bind to one finance capability on this object.")
    f.note("Duty assignments · "+(companyGrants(project).filter(grant=>grant.duty===bound).map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one assigned")+
      " · bound objects "+project.objects.filter(item=>Object.values(item.bindings).includes(bound)).map(item=>item.name).join(", "))
    f.action("save","Bind company duty",values=>{
      assertCanAssign(ctx);const duty=project.duties.find(item=>item.id===fieldValue(values,"binding"))
      if(!duty||!available.some(item=>item.id===duty.id))throw Error("Choose an unbound company duty.")
      object.bindings[selected.key]=duty.id;checkBlueprint(project,people)
      return {item:"role:"+selected.key,message:"Finance permission now uses "+duty.label+". People with the duty receive the change on publish."}
    })
    return
  }
  const {roles,steps} = app.model
  const actions = (role: AppRole) => ["Read records",...(role.create ? ["Create records"] : []),...(role.edit ? ["Edit initial records"] : []),
    ...steps.filter(step => step.role === role.key).map(step => `${step.label}${step.independent ? " · requires a different actor" : ""}`)]
  const key = f.list("Duties","Company duties are assigned once. Bind a duty to this object’s actions to grant the same authority here.","Company authority",[
    ...roles.map(role => entry("role:"+role.key,role.label,actions(role).join(" · "),project.duties.find(item=>item.id===modelRole(app,role.key))?companyDutyLabel(ctx,modelRole(app,role.key)):"Unbound")),
    ...project.duties.map(duty=>entry("company:"+duty.id,companyDutyLabel(ctx,duty.id),"Company duty · "+duty.id)),
    ...(editor.assign ? [entry("+","+ Add object capability"),entry("+company","+ Add company duty")] : []),
  ])
  if (key === "+company") {
    f.heading("New company duty","This duty can be bound to object actions and assigned across the company.")
    f.field("label","Duty name");f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
    f.action("create-duty","Create company duty",values=>{
      assertCanAssign(ctx)
      const id="duty_"+(fieldValue(values,"key")||keyFor(fieldValue(values,"label")))
      if (project.duties.some(item=>item.id===id)) throw Error("Choose a unique company duty key.")
      const duty={id,label:fieldValue(values,"label").trim()};if (!duty.label||duty.label.length>120) throw Error("Enter a duty name of up to 120 characters.")
      project.duties.push(duty);checkBlueprint(project,people)
      return {item:"company:"+id,message:"Company duty created. Bind it to object actions and assign it to people or groups."}
    })
    return
  }
  if (key === "+") {
    f.heading("New object capability","Choose which actions this capability permits, then bind it to a company duty.")
    identify(f,"Capability name");f.select("create","Create records and import",yesNo,bool(false));f.select("edit","Edit initial records",yesNo,bool(false))
    f.action("save","Add object capability",values=>{
      assertCanAssign(ctx);const id=roleKey(values),updated:AppRole={key:id,label:fieldValue(values,"label"),create:values.create==="yes",edit:values.edit==="yes"}
      if(roles.some(item=>item.key===id))throw Error("Choose a unique capability key.")
      const dutyId=defaultDuty(app.source,id)
      if(project.duties.some(item=>item.id===dutyId))throw Error("Choose a different capability key. The matching company duty already exists.")
      const duties=[...project.duties,{id:dutyId,label:updated.label}],object=project.objects.find(item=>item.source===app.source)!
      const candidate={...project,duties,objects:project.objects.map(item=>item.source===app.source?{...item,model:{...item.model,roles:[...item.model.roles,updated]},bindings:{...item.bindings,[id]:dutyId}}:item)}
      checkBlueprint(candidate,people)
      object.model.roles.push(updated);object.bindings[id]=dutyId;project.duties=duties
      return {item:"role:"+id,message:"Capability and its new company duty were added. Assign the duty to give it effect."}
    })
    return
  }
  const role = roles.find(item => item.key === key.slice("role:".length))
  if (!role) { f.heading("Object duties","Choose a capability to bind it to company authority, or select a company duty to edit its name.");return }
  const bound=modelRole(app,role.key)
  f.heading(role.label,"Object capability · "+actions(role).join(" · "))
  if (!editor.assign) return f.note("Access management permission required.")
  identify(f,"Capability name",role)
  f.select("create","Create records and import",yesNo,bool(role?.create))
  f.select("edit","Edit initial records",yesNo,bool(role?.edit))
  const available=project.duties.filter(duty=>duty.id===bound||!Object.entries(app.bindings).some(([key,id])=>key!==role.key&&id===duty.id))
  f.select("binding","Company duty",available.map(duty=>choice(duty.id,companyDutyLabel(ctx,duty.id))),bound,"A company duty can bind to one capability on this object. Assigning it grants this capability.")
  f.note("Company duty impact · "+(companyGrants(project).filter(grant=>grant.duty===bound).map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one assigned")+
    " · bound objects "+project.objects.filter(object=>Object.values(object.bindings).includes(bound)).map(object=>object.name).join(", "))
  f.action("save","Save capability",v => {
    assertCanAssign(ctx)
    const updated:AppRole={key:role.key,label:fieldValue(v,"label"),create:v.create==="yes",edit:v.edit==="yes"}
    const duty=project.duties.find(item=>item.id===fieldValue(v,"binding"));if(!duty||available.every(item=>item.id!==duty.id))throw Error("Choose an unbound company duty.")
    const object=project.objects.find(item=>item.source===app.source)!,oldRoles=object.model.roles.slice(),oldBindings={...object.bindings}
    object.model.roles[object.model.roles.indexOf(role)]=updated;object.bindings[role.key]=duty.id
    try {checkBlueprint(project,people)} catch(error) {object.model.roles.splice(0,object.model.roles.length,...oldRoles);for(const key of Object.keys(object.bindings))delete object.bindings[key];Object.assign(object.bindings,oldBindings);throw error}
    return {item:"role:"+role.key,message:"Capability saved and bound to "+duty.label+". People with the duty receive the change on publish."}
  })
  f.note("Binding this capability to a company duty applies that company-wide authority to this object. People and groups keep their assignments when the binding changes.")
  {
    const assigned = assignmentLabels(ctx,role.key)
    f.note("Assigned to · " + (assigned.join(", ") || "No one"))
    const gated = steps.filter(step => step.role === role.key && step.independent)
    for (const step of gated) f.note(`${step.label} · native action refuses the record creator and last editor.`)
    f.action("remove","Remove object capability",() => {
      assertCanAssign(ctx)
      const remaining = roles.filter(item => item !== role)
      if (role.create && !remaining.some(item => item.create)) throw Error("Keep a duty that can create records.")
      if (role.edit && !remaining.some(item => item.edit)) throw Error("Keep a duty that can edit initial records.")
      if (steps.some(step => step.role === role.key)) throw Error("Move this duty’s workflow steps to another duty before removing it.")
      const object=project.objects.find(item=>item.source===app.source)!
      object.model.roles.splice(object.model.roles.indexOf(role),1)
      delete object.bindings[role.key]
      checkBlueprint(project,people)
      return { item:"",message:"Object capability removed. Its company duty and assignments are retained for other objects." }
    },"danger")
  }
}

function membersFrom(value: string, people: Active["people"]) {
  const requested = value.split(/\r?\n/).map(line => line.trim()).filter(Boolean)
  const unique = [...new Set(requested)]
  if (unique.length !== requested.length) throw Error("List each person once.")
  const resolved = unique.map(token => {
    const exactId = people.find(person => person.id === token)
    if (exactId) return exactId
    const matches = people.filter(person => person.name.toLocaleLowerCase() === token.toLocaleLowerCase())
    if (matches.length !== 1) throw Error(matches.length ? `“${token}” matches more than one person. Use their identity ID.` : `“${token}” is not a workspace member.`)
    return matches[0]!
  })
  if (new Set(resolved.map(person => person.id)).size !== resolved.length) throw Error("List each person once.")
  return resolved
}

export function people(f: Form, ctx: Active) {
  const {project,people:members,editor}=ctx
  const requested=f.panel.item
  const pair=(user:string,duty:string)=>JSON.stringify([user,duty])
  const currentKey=requested.startsWith("grant:")?requested.slice(6):""
  const current=project.assignments.find(grant=>pair(grant.user,grant.duty)===currentKey)
  const requestedUser=requested.startsWith("user:")?requested.slice(5):""
  const grants=project.assignments
  f.list("People","Assign a company duty once. It applies to every object bound to that duty.","Company assignments",[
    ...grants.map(grant=>entry("grant:"+pair(grant.user,grant.duty),members.find(person=>person.id===grant.user)?.name??"Former member",
      project.duties.find(duty=>duty.id===grant.duty)?.label??grant.duty,grant.user)),
    ...(editor.assign?[entry("+","+ Assign company duty")]:[]),
  ],editor.assign?"+":"")
  f.heading(current?"Change company assignment":"Assign a company duty",current?
    (members.find(person=>person.id===current.user)?.name??"Former member")+" · "+(project.duties.find(duty=>duty.id===current.duty)?.label??current.duty):
    "A person receives this authority anywhere the duty is bound.")
  if(!editor.assign)return f.note("Access management permission required.")
  const sources=(user:string,duty:string)=>(project.groups??[]).filter(group=>group.members.includes(user)&&group.duties.includes(duty))
  if(current&&sources(current.user,current.duty).length)f.note("Also provided by · "+sources(current.user,current.duty).map(group=>group.label).join(" · ")+
    ". Remove the group grant before moving this assignment.")
  const peopleOptions=members.map(person=>choice(person.id,person.name+" · "+person.id))
  const dutyOptions=project.duties.map(duty=>choice(duty.id,companyDutyLabel(ctx,duty.id)))
  if(!peopleOptions.length||!dutyOptions.length)return f.note("Add workspace members and define company duties before assigning access.")
  f.select("user","Person",[choice("","Choose a person"),...peopleOptions],current?.user??requestedUser)
  f.select("duty","Company duty",[choice("","Choose a duty"),...dutyOptions],current?.duty??"")
  if(!current)f.field("members","Assign a list instead","",[],"Optional. Enter one exact member name or identity ID per line.",true)
  f.action("save",current?"Save assignment":"Assign duty",values=>{
    assertCanAssign(ctx)
    const duty=project.duties.find(item=>item.id===fieldValue(values,"duty"));if(!duty)throw Error("Choose a company duty.")
    const memberList=values.members
    const chosen=memberList?.trim()?membersFrom(memberList,members):[members.find(person=>person.id===fieldValue(values,"user"))!]
    if(chosen.some(person=>!person))throw Error("Choose a workspace person.")
    if(current&&sources(current.user,current.duty).length&&(chosen[0]!.id!==current.user||duty.id!==current.duty))
      throw Error("This duty is also supplied by a group. Change the group before moving the direct assignment.")
    const assignments=project.assignments.filter(item=>item!==current)
    for(const person of chosen){
      if(sources(person.id,duty.id).length)throw Error(person.name+" already receives this company duty through a group.")
      if(assignments.some(item=>item.user===person.id&&item.duty===duty.id))throw Error(person.name+" already has this company duty.")
      assignments.push({user:person.id,duty:duty.id})
    }
    checkBlueprint({...project,assignments},members);project.assignments=assignments
    return {item:"+",message:"Assigned "+duty.label+" to "+chosen.length+" "+(chosen.length===1?"person":"people")+" across its bound objects."}
  })
  if(current)f.action("remove","Remove company assignment",()=>{
    assertCanAssign(ctx);const groupSources=sources(current.user,current.duty)
    if(groupSources.length)throw Error("This person still receives the duty through "+groupSources.map(group=>group.label).join(", ")+").")
    project.assignments=project.assignments.filter(item=>item!==current);checkBlueprint(project,members)
    return {item:"",message:"Company duty assignment removed from this person."}
  },"danger")
  f.note("Direct and group assignments combine. A company duty applies to every object bound to it.")
  const usage=project.duties.map(duty=>duty.label+" · "+(project.objects.filter(object=>Object.values(object.bindings).includes(duty.id)).map(object=>object.name).join(", ")||"not bound to an object"))
  if(usage.length)f.note("Company authority · "+usage.join(" · "))
}

export function inspectPerson(project: Blueprint,item:string):string|undefined {
  if(item.startsWith("user:")) return item.slice(5)
  if(!item.startsWith("grant:")) return undefined
  try {
    const value:unknown=JSON.parse(item.slice(6))
    if(!Array.isArray(value)||typeof value[0]!=="string"||typeof value[1]!=="string") return undefined
    return companyGrants(project).some(grant=>grant.user===value[0]&&grant.duty===value[1])?value[0]:undefined
  } catch {return undefined}
}
