import type { AppRole, Blueprint, Comparison } from "../exact/blueprint.ts"
import { modelRole } from "../exact/blueprint.ts"
import type { AccessAction, AccessCell, AccessMatrix, AccessRow } from "../exact/access-matrix.ts"
import { recordAccess } from "../exact/records.ts"
import { templateCondition } from "./studio-template-limits.ts"
import { createFinancePolicyReader, financeRoleActions, type FinancePolicyReader } from "./studio-finance.ts"
import { objectGrants } from "./studio-permissions.ts"
import { checkBlueprint, pack, rolesOf } from "./studio-project.ts"
import { companyGrants, defaultDuty, dutyOf } from "./studio-ontology.ts"
import { bool, choice, entry, fieldValue, keyFor, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

type Section = "people" | "roles"
type NativeAction = { id: string; label: string; detail: string; roles: Set<string>; constrainedRoles: Map<string,string> }

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase()+part.slice(1)).join(" ")
const comparisonText = (comparison: Comparison, app: Active["app"]) => {
  const field = app.model.fields.find(item => item.key === comparison.field)?.label ?? comparison.field
  const operator: Record<string,string> = {eq:"=",ne:"≠",gt:">",ge:"≥",lt:"<",le:"≤",present:"has a value"}
  return `${field} ${operator[comparison.operator] ?? comparison.operator}${comparison.operator === "present" ? "" : ` ${comparison.value}`}`
}
const actorText = (kind: string | undefined) => kind === "different_creator" ? "must differ from record creator"
  : kind === "different_updater" ? "must differ from last editor" : kind === "different_both" ? "must differ from creator and last editor" : ""

function nativeActions(app: Active["app"],readPolicy:FinancePolicyReader): NativeAction[] {
  if (app.kind === "records") {
    const access=recordAccess(app)
    const actions:NativeAction[]=[{id:access.read.id,label:"Read records",detail:`${access.read.objectType} · assigned company duties`,roles:new Set(access.read.roles),constrainedRoles:new Map()}]
    for (const action of access.actions) {
      const step=app.model.steps.find(item=>item.key===action.key)
      const localRoles=app.model.roles.filter(role=>action.key==="create"?role.create:action.key==="edit"?role.edit:role.key===step?.role)
      const applicable=app.model.rules.filter(rule=>(rule.on==="all"||rule.on===action.key)&&rule.kind&&rule.kind!=="condition")
      const constraints=[
        ...(step?.when?.length?[`Requires ${step.when.map(item=>comparisonText(item,app)).join(" and ")}.`]:[]),
        ...applicable.map(rule=>`${rule.label}: actor ${actorText(rule.kind)}${rule.when?.length?` when ${rule.when.map(item=>comparisonText(item,app)).join(" and ")}`:""}.`),
        ...(step?.independent?["Native step requires a different actor than the record creator and last editor."]:[]),
      ]
      const constrainedRoles=new Map<string,string>()
      if(constraints.length) for(const role of localRoles) constrainedRoles.set(dutyOf(app,role.key),constraints.join(" "))
      actions.push({id:action.id,label:humanize(action.key),detail:`${action.id} · ${step?`${step.from} → ${step.to}`:`Generated ${action.key} action`}${constraints.length?` · ${constraints.join(" · ")}`:""}`,
        roles:new Set(action.roles),constrainedRoles})
    }
    return actions
  }
  const policy=readPolicy(app)
  const actions: NativeAction[] = [{ id:"read",label:"Read records",detail:`${pack(app.kind).namespace} · assignment to a company duty`,
    roles:new Set(rolesOf(app).map(r => dutyOf(app,r.key))),constrainedRoles:new Map() }]
  for (const [role, grants] of Object.entries(policy.grants)) for (const id of grants) {
    const existing = actions.find(action => action.id === id)
    if (existing) existing.roles.add(role)
    else actions.push({ id,label:humanize(id.split(".").at(-1) ?? id),detail:id,roles:new Set([role]),constrainedRoles:new Map() })
  }
  for (const [role, fields] of Object.entries(policy.reveal)) for (const field of fields) {
    const id = `reveal:${field}`
    actions.push({ id,label:`Reveal ${humanize(field)}`,detail:`${pack(app.kind).namespace} · reveal ${field}`,
      roles:new Set([role]),constrainedRoles:new Map() })
  }
  for (const [role, fields] of Object.entries(policy.declassify)) for (const field of fields) {
    const id = `declassify:${field}`
    actions.push({ id,label:`Share ${humanize(field)}`,detail:`${pack(app.kind).namespace} · declassify ${field}`,
      roles:new Set([role]),constrainedRoles:new Map() })
  }
  for (const check of policy.abac?.makerChecker ?? []) {
    const action = actions.find(item => item.id === check.action)
    if (action) for (const role of action.roles) action.constrainedRoles.set(role,`Native maker-checker rule: actor must differ from ${check.requesterField}.`)
  }
  for (const rule of app.model.rules) {
    const action = actions.find(item => item.id === pack(app.kind).namespace + "." + rule.on)
    if (!action) throw Error("The amount rule does not have a matching native grant.")
    const condition = templateCondition(app,rule)
    for (const role of action.roles) {
      const current = action.constrainedRoles.get(role)
      action.constrainedRoles.set(role,[current,condition].filter(Boolean).join(" · "))
    }
  }
  return actions
}

function cellsFor(actions: NativeAction[], roles: string[]): AccessCell[] {
  return actions.map(action => {
    const granted = roles.some(role => action.roles.has(role))
    const constraint = roles.map(role => action.constrainedRoles.get(role)).find(Boolean) ?? ""
    return { id:action.id,state:granted ? (constraint ? "constrained" : "granted") : "none",
      label:granted ? (constraint ? "Granted · checked" : "Granted") : "—",
      detail:constraint || action.detail }
  })
}

export function accessMatrix(ctx: Active, section: Section = "people", selected = ""): AccessMatrix {
  const {app,project,people} = ctx
  const readPolicy=ctx.financePolicy ?? createFinancePolicyReader(ctx.dir)
  const native = nativeActions(app,readPolicy)
  const actions = native.map(({roles: _,constrainedRoles,...action}): AccessAction => action)
  const grants = objectGrants(project).filter(grant => grant.source === app.source)
  const direct = new Set(project.assignments.filter(grant =>
    rolesOf(app).some(role => dutyOf(app,role.key)===grant.duty)).map(grant => JSON.stringify([grant.user,grant.duty])))
  const groupSources = new Map<string,string[]>()
  for (const group of project.groups ?? []) for (const user of group.members) for (const duty of group.duties) {
      if (!rolesOf(app).some(role=>dutyOf(app,role.key)===duty)) continue
      const key = JSON.stringify([user,duty])
    const sources = groupSources.get(key) ?? []
    sources.push(group.label)
    groupSources.set(key,sources)
  }
  const rows: AccessRow[] = section === "roles"
    ? rolesOf(app).map(role => {
        const duty=dutyOf(app,role.key)
        const direct = project.assignments.filter(grant => grant.duty===duty).length
        const inherited = (project.groups ?? []).filter(group => group.duties.includes(duty)).length
        return { id:`role:${role.key}`,label:role.label,
          detail:`Company duty · ${companyDutyLabel(ctx,duty)} · ${direct} direct ${direct === 1 ? "person" : "people"} · ${inherited} groups`,tag:"Duty",
          cells:cellsFor(native,[duty]) }
      })
    : people.map(person => {
        const assigned = grants.filter(grant => grant.user === person.id)
        const roleKeys = assigned.map(grant => dutyOf(app,grant.role))
        const labels = assigned.map(grant => {
          const capability=rolesOf(app).find(item=>item.key===grant.role)
          const duty=dutyOf(app,grant.role)
          const sources=groupSources.get(JSON.stringify([person.id,duty]))??[]
          const title=project.duties.find(item=>item.id===duty)?companyDutyLabel(ctx,duty):capability?.label??duty
          return sources.length?`${title} · ${sources.join("/")}`:`${title} · direct`
        })
        const hasDirect = assigned.some(grant => direct.has(JSON.stringify([person.id,dutyOf(app,grant.role)])))
        const hasInherited = assigned.some(grant => groupSources.has(JSON.stringify([person.id,dutyOf(app,grant.role)])))
        return { id:`user:${person.id}`,label:person.name,detail:labels.length ? labels.join(" · ") : "No duty on this object",tag:hasInherited ? (hasDirect ? "Direct + group" : "Group") : hasDirect ? "Direct" : "Unassigned",
          cells:cellsFor(native,roleKeys) }
      })
  return { title:section === "roles" ? "Duty action coverage" : "Effective access by person",
    caption:section === "roles" ? "Every column comes from this object’s native policy." : "Direct assignments and workspace group duties combine for this app. Removing one source keeps access granted by another.",
    scope:`${app.title} · ${app.space} · company duties projected onto this object. ${app.kind === "records" ? "Generated record policy and workflow actions." : "Installed action grants, reveal rules, declassification rules and native checks."}`,
    count:`${rows.length} ${section === "roles" ? "duties" : "people"}`,
    selected,empty:rows.length === 0,actions,rows }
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
  const testing=requested.startsWith("test:")
  const requestedUser=testing||requested.startsWith("user:")?requested.slice(5):""
  const grants=project.assignments
  f.list("People","Assign a company duty once. It applies to every object bound to that duty.","Company assignments",[
    ...grants.map(grant=>entry("grant:"+pair(grant.user,grant.duty),members.find(person=>person.id===grant.user)?.name??"Former member",
      project.duties.find(duty=>duty.id===grant.duty)?.label??grant.duty,grant.user)),
    ...(editor.assign?[entry("+","+ Assign company duty")]:[]),
    ...(editor.assign&&testing?[entry(requested,"Assign a duty to "+(members.find(person=>person.id===requestedUser)?.name??"this person"),"For testing "+ctx.app.title)]:[]),
  ],editor.assign?"+":"")
  f.heading(current?"Change company assignment":"Assign a company duty",current?
    (members.find(person=>person.id===current.user)?.name??"Former member")+" · "+(project.duties.find(duty=>duty.id===current.duty)?.label??current.duty):
    "A person receives this authority anywhere the duty is bound.")
  if(!editor.assign)return f.note("Access management permission required.")
  const sources=(user:string,duty:string)=>(project.groups??[]).filter(group=>group.members.includes(user)&&group.duties.includes(duty))
  if(current&&sources(current.user,current.duty).length)f.note("Also provided by · "+sources(current.user,current.duty).map(group=>group.label).join(" · ")+
    ". Remove the group grant before moving this assignment.")
  const peopleOptions=members.map(person=>choice(person.id,person.name+" · "+person.id))
  const own=new Set(rolesOf(ctx.app).map(role=>dutyOf(ctx.app,role.key)))
  const dutyOptions=(testing?[...project.duties].sort((a,b)=>Number(own.has(b.id))-Number(own.has(a.id))):project.duties).map(duty=>choice(duty.id,companyDutyLabel(ctx,duty.id)))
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
    return {...(testing?{section:"test",item:chosen[0]!.id}:{item:"+"}),message:"Assigned "+duty.label+" to "+chosen.length+" "+(chosen.length===1?"person":"people")+" across its bound objects."}
  })
  if(testing)f.action("back","Back to test",()=>({readOnly:true,section:"test",item:requestedUser}),"quiet")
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
