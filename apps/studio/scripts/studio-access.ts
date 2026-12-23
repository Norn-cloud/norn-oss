import type { AppRole } from "../exact/blueprint.ts"
import { modelRole } from "../exact/blueprint.ts"
import { createFinancePolicyReader, financeRoleActions } from "./studio-finance.ts"
import { checkBlueprint, rolesOf } from "./studio-project.ts"
import { companyGrants, defaultDuty, dutyOf } from "./studio-ontology.ts"
import { roleChoice, roleLabels, togglePerson } from "./studio-access-map.ts"
import { bool, choice, entry, fieldValue, quantity, stableKey, yesNo, type Active, type Context, type Form, type Values } from "./studio-form.ts"
import { told } from "./studio-told.ts"

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase()+part.slice(1)).join(" ")
function assertCanAssign({editor}: Context) {
  if (!editor.assign) throw Error("Access management permission required.")
}

function identify(f: Form, label: string, existing?: {key:string;label:string}) {
  f.field("label",label,existing?.label)
  if (!existing) f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters and digits.")
}

function roleKey(values: Values, existing?: AppRole) {
  return existing?.key ?? (fieldValue(values,"key") || stableKey(fieldValue(values,"label")))
}

function companyRoles({project}: Context) {
  const labels=roleLabels(project), grants=companyGrants(project)
  return project.duties.map(duty=>entry("company:"+duty.id,labels.get(duty.id)!,quantity(grants.filter(grant=>grant.duty===duty.id).length,"person","people")))
}

type Entry = ReturnType<typeof entry>

function assignmentLabels(ctx: Active, role: string) {
  const duty=dutyOf(ctx.app,role)
  return companyGrants(ctx.project).filter(grant=>grant.duty===duty).map(grant=>holder(ctx,duty,grant.user))
}

function holder({project,people}: Context, duty: string, user: string) {
  const groups=(project.groups ?? []).filter(group=>group.members.includes(user)&&group.duties.includes(duty)).map(group=>group.label).join(", ")
  const direct=project.assignments.some(grant=>grant.user===user&&grant.duty===duty)
  return {direct,row:entry(user,people.find(person=>person.id===user)?.name ?? "Former member",groups ? told("Through the group {group}",{group:groups}) : "")}
}

function newCompanyRole(f: Form, ctx: Context) {
  const {project,people}=ctx
  f.heading("New company role","You can give this role to people, then choose what they can do with it in each app.")
  f.field("label","Role name");f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
  f.action("create-duty","Create company role",values=>{
    assertCanAssign(ctx)
    const id="duty_"+(fieldValue(values,"key")||stableKey(fieldValue(values,"label")))
    if (project.duties.some(item=>item.id===id)) throw Error("Choose a unique company role key.")
    const duty={id,label:fieldValue(values,"label").trim()};if (!duty.label||duty.label.length>120) throw Error("Enter a role name of up to 120 characters.")
    project.duties.push(duty);checkBlueprint(project,people)
    return {item:"company:"+id,message:"Company role created. Now give it to people and choose what they can do in each app."}
  })
}

function usedIn({project,source}: Context, duty: string) {
  const named=(value: unknown)=>Array.isArray(value) ? value.includes(duty) : !!value&&typeof value==="object"&&Object.hasOwn(value,duty)
  return [
    ...project.objects.flatMap(object=>rolesOf(object).filter(role=>object.bindings[role.key]===duty).map(role=>object.name+" · "+role.label)),
    ...(project.domains ?? []).filter(domain=>domain.declarations.some(rule=>rule.kind==="policy"&&(named(rule.spec.roles)||named(rule.spec.grants)))).map(domain=>domain.name||humanize(domain.namespace)),
    ...(source ?? []).filter(object=>object.actions.some(action=>action.holders.has(duty))).map(object=>object.label),
  ]
}

function companyRole(f: Form, ctx: Context, id: string) {
  const {editor,project,people}=ctx
  const duty=project.duties.find(item=>item.id===id)
  if (!duty) return
  const used=usedIn(ctx,duty.id), set=(project.modules ?? []).some(module=>module.roles.includes(duty.id)), grants=companyGrants(project).filter(grant=>grant.duty===duty.id)
  f.heading(roleLabels(project).get(duty.id)!,"A role in the whole company")
  f.field("label","Role name",duty.label)
  if (used.length || !set) f.note(used.length ? "Used in · "+used.join(" · ") : "No app uses this role yet.")
  if (set) f.note("This role is set in the source. You can’t change what it allows or delete it here.")
  const holders=grants.map(grant=>holder(ctx,duty.id,grant.user))
  f.panel.members=holders.map(({direct,row})=>({...row,tag:direct&&editor.assign ? "take:"+row.id : ""}))
  if (!editor.assign) return f.note("Access management permission required.")
  f.action("save","Save role",values=>{
    assertCanAssign(ctx)
    const updated={...duty,label:fieldValue(values,"label").trim()}
    if (!updated.label||updated.label.length>120) throw Error("Enter a role name of up to 120 characters.")
    const duties=project.duties.map(item=>item.id===duty.id?updated:item)
    checkBlueprint({...project,duties},people);project.duties=duties
    return {item:"company:"+duty.id,message:"The role has its new name in every app that uses it."}
  })
  f.chips("members","Give this role to people",people.filter(person=>!grants.some(grant=>grant.user===person.id)).map(person=>choice(person.id,person.name)),[],"")
  f.action("give","Give role",values=>{
    assertCanAssign(ctx)
    const assignments=project.assignments.slice(), ids=fieldValue(values,"members").split(",")
    const chosen=people.filter(person=>ids.includes(person.id))
    if (!chosen.length) throw Error("Choose at least one person.")
    for (const person of chosen) {
      if (companyGrants({...project,assignments}).some(grant=>grant.user===person.id&&grant.duty===duty.id)) throw Error(person.name+" already has "+duty.label+".")
      assignments.push({user:person.id,duty:duty.id})
    }
    checkBlueprint({...project,assignments},people);project.assignments=assignments
    return {item:"company:"+duty.id,message:chosen.length===1?told("Gave {name} to {count} person.",{name:duty.label,count:"1"}):told("Gave {name} to {count} people.",{name:duty.label,count:String(chosen.length)})}
  },"quiet")
  for (const {direct,row} of holders) if (direct) f.action("take:"+row.id,told("Take this role from {name}",{name:row.label}),()=>{
    assertCanAssign(ctx)
    if (!project.assignments.some(grant=>grant.user===row.id&&grant.duty===duty.id)) throw Error("This person or role changed. Reload the page.")
    togglePerson(project,project,people,row.id,duty.id)
    const groups=(project.groups ?? []).filter(group=>group.members.includes(row.id)&&group.duties.includes(duty.id)).map(group=>group.label).join(", ")
    return {item:"company:"+duty.id,message:groups ? told("{name} still has {role} through the group {group}.",{name:row.label,role:duty.label,group:groups}) : told("{name} no longer has {role}.",{name:row.label,role:duty.label})}
  },"quiet")
  if (!set) f.action("remove","Delete role",()=>{
    assertCanAssign(ctx)
    const held=companyGrants(project).some(grant=>grant.duty===duty.id), grouped=(project.groups ?? []).some(group=>group.duties.includes(duty.id))
    if (held||grouped) throw Error("People or groups still have this role. Take it from them before you delete it.")
    if (used.length) throw Error("An app still uses this role. Choose another role there before you delete it.")
    project.duties=project.duties.filter(item=>item.id!==duty.id);checkBlueprint(project,people)
    return {item:"",message:"Role deleted."}
  },"danger")
}

const boundTo = (project: Active["project"], id: string) => "Company role · "+(project.duties.find(duty=>duty.id===id)?.label ?? "None chosen")
const rolesHelp = "Give people a role in the whole company. Then choose for each app what people with that role can do."

function roleList(f: Form, ctx: Active, own: Entry[], add: boolean) {
  const whole="Roles in the whole company", here=told("What people can do in {app}",{app:ctx.app.title})
  return f.list("Roles",rolesHelp,"Roles",[
    ...companyRoles(ctx).map(row=>({...row,tag:whole})),
    ...(ctx.editor.assign ? [entry("+company","+ Add company role","",whole)] : []),
    ...own.map(row=>({...row,tag:here})),
    ...(ctx.editor.assign&&add ? [entry("+","+ Add role in this app","",here)] : []),
  ])
}

export function companyRoleList(f: Form, ctx: Context) {
  const key=f.list("Roles",rolesHelp,"Roles",[...companyRoles(ctx),...(ctx.editor.assign ? [entry("+company","+ Add company role")] : [])])
  if (key==="+company") newCompanyRole(f,ctx)
  else companyRole(f,ctx,key.slice("company:".length))
}

function whoHasIt(f: Form, ctx: Active, role: string) {
  f.panel.members=assignmentLabels(ctx,role).map(({row})=>row)
}

export function modelRoles(f: Form, ctx: Active) {
  const {app,editor,project,people} = ctx
  if (app.kind !== "records") {
    const roles=rolesOf(app),object=project.objects.find(item=>item.source===app.source)!
    const readPolicy=ctx.financePolicy ?? createFinancePolicyReader(ctx.dir)
    const can=(role: string)=>financeRoleActions(app,role,readPolicy).map(humanize).join(" · ")
    const key=roleList(f,ctx,roles.map(role=>entry("role:"+role.key,role.label,boundTo(project,dutyOf(app,role.key))+" · "+can(role.key))),false)
    if (key.startsWith("company:")) return companyRole(f,ctx,key.slice("company:".length))
    if (key==="+company") return newCompanyRole(f,ctx)
    const selected=roles.find(role=>"role:"+role.key===key)
    if (!selected) return
    const bound=dutyOf(app,selected.key)
    f.heading(selected.label,can(selected.key))
    whoHasIt(f,ctx,selected.key)
    if(!editor.assign)return f.note("Access management permission required.")
    const available=project.duties.filter(duty=>duty.id===bound||!Object.entries(object.bindings).some(([role,id])=>role!==selected.key&&id===duty.id))
    f.select("binding","Company role",available.map(duty=>choice(duty.id,roleChoice(project,duty.id))),bound,"Everyone with this company role can do this here. A company role can be chosen once in an app.")
    f.action("save","Save role",values=>{
      assertCanAssign(ctx);const duty=project.duties.find(item=>item.id===fieldValue(values,"binding"))
      if(!duty||!available.some(item=>item.id===duty.id))throw Error("This company role is already used in this app. Choose another one.")
      object.bindings[selected.key]=duty.id;checkBlueprint(project,people)
      return {item:"role:"+selected.key,message:told("Everyone with the company role {role} can do this after you publish.",{role:duty.label})}
    })
    return
  }
  const {roles,steps} = app.model
  const actions = (role: AppRole) => ["Read records",...(role.create ? ["Create records"] : []),...(role.edit ? ["Edit initial records"] : []),
    ...steps.filter(step => step.role === role.key).map(step => step.independent ? told("{action} (someone else must do this)",{action:step.label}) : step.label)]
  const key=roleList(f,ctx,roles.map(role=>entry("role:"+role.key,role.label,[boundTo(project,modelRole(app,role.key)),...actions(role)].join(" · "))),true)
  if (key.startsWith("company:")) return companyRole(f,ctx,key.slice("company:".length))
  if (key === "+company") return newCompanyRole(f,ctx)
  if (key === "+") {
    f.heading(told("New role in {app}",{app:app.title}),"Choose what people with this role can do here. Studio also creates a company role with the same name.")
    identify(f,"Role name");f.select("create","Create records and import",yesNo,bool(false));f.select("edit","Edit initial records",yesNo,bool(false))
    f.action("save","Add role",values=>{
      assertCanAssign(ctx);const id=roleKey(values),updated:AppRole={key:id,label:fieldValue(values,"label"),create:values.create==="yes",edit:values.edit==="yes"}
      if(roles.some(item=>item.key===id))throw Error("Choose a unique role key.")
      const dutyId=defaultDuty(app.source,id)
      if(project.duties.some(item=>item.id===dutyId))throw Error("Choose a different role key. The matching company role already exists.")
      const duties=[...project.duties,{id:dutyId,label:updated.label}],object=project.objects.find(item=>item.source===app.source)!
      const candidate={...project,duties,objects:project.objects.map(item=>item.source===app.source?{...item,model:{...item.model,roles:[...item.model.roles,updated]},bindings:{...item.bindings,[id]:dutyId}}:item)}
      checkBlueprint(candidate,people)
      object.model.roles.push(updated);object.bindings[id]=dutyId;project.duties=duties
      return {item:"role:"+id,message:"Role added, with a company role of the same name. Give that company role to people."}
    })
    return
  }
  const role = roles.find(item => item.key === key.slice("role:".length))
  if (!role) { f.heading("Roles","Choose a role to see who has it and what it can do.");return }
  const bound=modelRole(app,role.key)
  f.heading(role.label,actions(role).join(" · "))
  whoHasIt(f,ctx,role.key)
  if (!editor.assign) return f.note("Access management permission required.")
  identify(f,"Role name",role)
  f.select("create","Create records and import",yesNo,bool(role?.create))
  f.select("edit","Edit initial records",yesNo,bool(role?.edit))
  const available=project.duties.filter(duty=>duty.id===bound||!Object.entries(app.bindings).some(([key,id])=>key!==role.key&&id===duty.id))
  f.select("binding","Company role",available.map(duty=>choice(duty.id,roleChoice(project,duty.id))),bound,"Everyone with this company role can do this here. A company role can be chosen once in an app.")
  f.action("save","Save role",v => {
    assertCanAssign(ctx)
    const updated:AppRole={key:role.key,label:fieldValue(v,"label"),create:v.create==="yes",edit:v.edit==="yes"}
    const duty=project.duties.find(item=>item.id===fieldValue(v,"binding"));if(!duty||available.every(item=>item.id!==duty.id))throw Error("This company role is already used in this app. Choose another one.")
    const object=project.objects.find(item=>item.source===app.source)!,oldRoles=object.model.roles.slice(),oldBindings={...object.bindings}
    object.model.roles[object.model.roles.indexOf(role)]=updated;object.bindings[role.key]=duty.id
    try {checkBlueprint(project,people)} catch(error) {object.model.roles.splice(0,object.model.roles.length,...oldRoles);for(const key of Object.keys(object.bindings))delete object.bindings[key];Object.assign(object.bindings,oldBindings);throw error}
    return {item:"role:"+role.key,message:told("Everyone with the company role {role} can do this after you publish.",{role:duty.label})}
  })
  {
    const gated = steps.filter(step => step.role === role.key && step.independent)
    for (const step of gated) f.note(told("{action}: not by the person who created or last changed the record.",{action:step.label}))
    f.action("remove","Delete role in this app",() => {
      assertCanAssign(ctx)
      const remaining = roles.filter(item => item !== role)
      if (role.create && !remaining.some(item => item.create)) throw Error("Keep a role that can create records.")
      if (role.edit && !remaining.some(item => item.edit)) throw Error("Keep a role that can edit initial records.")
      if (steps.some(step => step.role === role.key)) throw Error("Move this role’s workflow steps to another role before removing it.")
      const object=project.objects.find(item=>item.source===app.source)!
      object.model.roles.splice(object.model.roles.indexOf(role),1)
      delete object.bindings[role.key]
      checkBlueprint(project,people)
      return { item:"",message:"Role deleted in this app. People keep their company role." }
    },"danger")
  }
}
