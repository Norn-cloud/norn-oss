import type { AppRole } from "../exact/blueprint.ts"
import { modelRole } from "../exact/blueprint.ts"
import { createFinancePolicyReader, financeRoleActions } from "./studio-finance.ts"
import { checkBlueprint, rolesOf } from "./studio-project.ts"
import { companyGrants, defaultDuty, dutyOf } from "./studio-ontology.ts"
import { roleChoice, roleLabels } from "./studio-access-map.ts"
import { bool, choice, entry, fieldValue, quantity, stableKey, yesNo, type Active, type Form, type Values } from "./studio-form.ts"
import { told } from "./studio-told.ts"

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase()+part.slice(1)).join(" ")
function assertCanAssign({editor}: Active) {
  if (!editor.assign) throw Error("Access management permission required.")
}

function identify(f: Form, label: string, existing?: {key:string;label:string}) {
  f.field("label",label,existing?.label)
  if (!existing) f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters and digits.")
}

function roleKey(values: Values, existing?: AppRole) {
  return existing?.key ?? (fieldValue(values,"key") || stableKey(fieldValue(values,"label")))
}

function companyRoles({project}: Active) {
  const labels=roleLabels(project), grants=companyGrants(project)
  return project.duties.map(duty=>entry("company:"+duty.id,labels.get(duty.id)!,quantity(grants.filter(grant=>grant.duty===duty.id).length,"person","people")))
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

function companyRole(f: Form, ctx: Active, id: string) {
  const {editor,project,people}=ctx
  const duty=project.duties.find(item=>item.id===id)
  if (!duty) return
  const bound=project.objects.flatMap(object=>rolesOf(object).filter(role=>object.bindings[role.key]===duty.id)
    .map(role=>object.name+" · "+role.label))
  const grants=companyGrants(project).filter(grant=>grant.duty===duty.id)
  f.heading(roleLabels(project).get(duty.id)!,"Company-wide role")
  f.field("label","Role name",duty.label)
  f.note("Used by · "+(bound.join(" · ")||"No object actions"))
  f.note("Assigned to · "+(grants.map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one"))
  if (!editor.assign) return f.note("Access management permission required.")
  f.action("save","Save company role",values=>{
    assertCanAssign(ctx)
    const updated={...duty,label:fieldValue(values,"label").trim()}
    if (!updated.label||updated.label.length>120) throw Error("Enter a role name of up to 120 characters.")
    const duties=project.duties.map(item=>item.id===duty.id?updated:item)
    checkBlueprint({...project,duties},people);project.duties=duties
    return {item:"company:"+duty.id,message:"Company role updated across every object that uses it."}
  })
  f.field("members","Give this role to people","",[],"One name or identity ID per line.",true)
  f.action("give","Give role",values=>{
    assertCanAssign(ctx)
    const assignments=project.assignments.slice()
    const chosen=membersFrom(fieldValue(values,"members"),people)
    if (!chosen.length) throw Error("Enter at least one person.")
    for (const person of chosen) {
      if (companyGrants({...project,assignments}).some(grant=>grant.user===person.id&&grant.duty===duty.id)) throw Error(person.name+" already has "+duty.label+".")
      assignments.push({user:person.id,duty:duty.id})
    }
    checkBlueprint({...project,assignments},people);project.assignments=assignments
    return {item:"company:"+duty.id,message:chosen.length===1?told("Gave {name} to {count} person.",{name:duty.label,count:"1"}):told("Gave {name} to {count} people.",{name:duty.label,count:String(chosen.length)})}
  },"quiet")
  if (!bound.length&&!grants.length&&!(project.groups??[]).some(group=>group.duties.includes(duty.id))) f.action("remove","Remove unused company role",()=>{
    assertCanAssign(ctx);project.duties=project.duties.filter(item=>item.id!==duty.id);checkBlueprint(project,people)
    return {item:"",message:"Unused company role removed."}
  },"danger")
  else f.note("This role is in use. Remove its assignments and object bindings before deleting it.")
}

const boundTo = (project: Active["project"], id: string) => "Company role · "+(project.duties.find(duty=>duty.id===id)?.label ?? "None chosen")

export function modelRoles(f: Form, ctx: Active) {
  const {app,editor,project,people} = ctx
  if (app.kind !== "records") {
    const roles=rolesOf(app),object=project.objects.find(item=>item.source===app.source)!
    const readPolicy=ctx.financePolicy ?? createFinancePolicyReader(ctx.dir)
    const key=f.list("Roles","Bind each native permission to a company role. The native action checks remain in force.","Company authority",[
      ...companyRoles(ctx),
      ...roles.map(role=>entry("role:"+role.key,role.label,boundTo(project,dutyOf(app,role.key))+" · "+financeRoleActions(app,role.key,readPolicy).map(humanize).join(" · "),"Company capability")),
      ...(editor.assign?[entry("+company","+ Add company role")]:[]),
    ])
    if (key.startsWith("company:")) return companyRole(f,ctx,key.slice("company:".length))
    if (key==="+company") {
      f.heading("New company role","This role can bind to finance actions and be assigned across the company.")
      f.field("label","Role name");f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
      f.action("create-duty","Create company role",values=>{
        assertCanAssign(ctx);const id="duty_"+(fieldValue(values,"key")||stableKey(fieldValue(values,"label")))
        if(project.duties.some(item=>item.id===id))throw Error("Choose a unique company role key.")
        const duty={id,label:fieldValue(values,"label").trim()};if(!duty.label||duty.label.length>120)throw Error("Enter a role name of up to 120 characters.")
        project.duties.push(duty);checkBlueprint(project,people)
        return {item:"company:"+id,message:"Company role created. Bind it to finance actions and assign it to people or groups."}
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
    f.select("binding","Company role",available.map(duty=>choice(duty.id,roleChoice(project,duty.id))),bound,"A company role can bind to one finance capability on this object.")
    f.note("Role assignments · "+(companyGrants(project).filter(grant=>grant.duty===bound).map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one assigned")+
      " · bound objects "+project.objects.filter(item=>Object.values(item.bindings).includes(bound)).map(item=>item.name).join(", "))
    f.action("save","Bind company role",values=>{
      assertCanAssign(ctx);const duty=project.duties.find(item=>item.id===fieldValue(values,"binding"))
      if(!duty||!available.some(item=>item.id===duty.id))throw Error("Choose an unbound company role.")
      object.bindings[selected.key]=duty.id;checkBlueprint(project,people)
      return {item:"role:"+selected.key,message:"Finance permission now uses "+duty.label+". People with the role receive the change on publish."}
    })
    return
  }
  const {roles,steps} = app.model
  const actions = (role: AppRole) => ["Read records",...(role.create ? ["Create records"] : []),...(role.edit ? ["Edit initial records"] : []),
    ...steps.filter(step => step.role === role.key).map(step => `${step.label}${step.independent ? " · requires a different actor" : ""}`)]
  const key = f.list("Roles","Company roles are assigned once. Bind a role to this object’s actions to grant the same authority here.","Company authority",[
    ...companyRoles(ctx),
    ...roles.map(role => entry("role:"+role.key,role.label,[boundTo(project,modelRole(app,role.key)),...actions(role)].join(" · "),"Object capability")),
    ...(editor.assign ? [entry("+","+ Add object capability"),entry("+company","+ Add company role")] : []),
  ])
  if (key.startsWith("company:")) return companyRole(f,ctx,key.slice("company:".length))
  if (key === "+company") {
    f.heading("New company role","This role can be bound to object actions and assigned across the company.")
    f.field("label","Role name");f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
    f.action("create-duty","Create company role",values=>{
      assertCanAssign(ctx)
      const id="duty_"+(fieldValue(values,"key")||stableKey(fieldValue(values,"label")))
      if (project.duties.some(item=>item.id===id)) throw Error("Choose a unique company role key.")
      const duty={id,label:fieldValue(values,"label").trim()};if (!duty.label||duty.label.length>120) throw Error("Enter a role name of up to 120 characters.")
      project.duties.push(duty);checkBlueprint(project,people)
      return {item:"company:"+id,message:"Company role created. Bind it to object actions and assign it to people or groups."}
    })
    return
  }
  if (key === "+") {
    f.heading("New object capability","Choose which actions this capability permits, then bind it to a company role.")
    identify(f,"Capability name");f.select("create","Create records and import",yesNo,bool(false));f.select("edit","Edit initial records",yesNo,bool(false))
    f.action("save","Add object capability",values=>{
      assertCanAssign(ctx);const id=roleKey(values),updated:AppRole={key:id,label:fieldValue(values,"label"),create:values.create==="yes",edit:values.edit==="yes"}
      if(roles.some(item=>item.key===id))throw Error("Choose a unique capability key.")
      const dutyId=defaultDuty(app.source,id)
      if(project.duties.some(item=>item.id===dutyId))throw Error("Choose a different capability key. The matching company role already exists.")
      const duties=[...project.duties,{id:dutyId,label:updated.label}],object=project.objects.find(item=>item.source===app.source)!
      const candidate={...project,duties,objects:project.objects.map(item=>item.source===app.source?{...item,model:{...item.model,roles:[...item.model.roles,updated]},bindings:{...item.bindings,[id]:dutyId}}:item)}
      checkBlueprint(candidate,people)
      object.model.roles.push(updated);object.bindings[id]=dutyId;project.duties=duties
      return {item:"role:"+id,message:"Capability and its new company role were added. Assign the role to give it effect."}
    })
    return
  }
  const role = roles.find(item => item.key === key.slice("role:".length))
  if (!role) { f.heading("Object roles","Choose a capability to bind it to company authority, or select a company role to edit its name.");return }
  const bound=modelRole(app,role.key)
  f.heading(role.label,"Object capability · "+actions(role).join(" · "))
  if (!editor.assign) return f.note("Access management permission required.")
  identify(f,"Capability name",role)
  f.select("create","Create records and import",yesNo,bool(role?.create))
  f.select("edit","Edit initial records",yesNo,bool(role?.edit))
  const available=project.duties.filter(duty=>duty.id===bound||!Object.entries(app.bindings).some(([key,id])=>key!==role.key&&id===duty.id))
  f.select("binding","Company role",available.map(duty=>choice(duty.id,roleChoice(project,duty.id))),bound,"A company role can bind to one capability on this object. Assigning it grants this capability.")
  f.note("Company role impact · "+(companyGrants(project).filter(grant=>grant.duty===bound).map(grant=>people.find(person=>person.id===grant.user)?.name??"Former member").join(" · ")||"No one assigned")+
    " · bound objects "+project.objects.filter(object=>Object.values(object.bindings).includes(bound)).map(object=>object.name).join(", "))
  f.action("save","Save capability",v => {
    assertCanAssign(ctx)
    const updated:AppRole={key:role.key,label:fieldValue(v,"label"),create:v.create==="yes",edit:v.edit==="yes"}
    const duty=project.duties.find(item=>item.id===fieldValue(v,"binding"));if(!duty||available.every(item=>item.id!==duty.id))throw Error("Choose an unbound company role.")
    const object=project.objects.find(item=>item.source===app.source)!,oldRoles=object.model.roles.slice(),oldBindings={...object.bindings}
    object.model.roles[object.model.roles.indexOf(role)]=updated;object.bindings[role.key]=duty.id
    try {checkBlueprint(project,people)} catch(error) {object.model.roles.splice(0,object.model.roles.length,...oldRoles);for(const key of Object.keys(object.bindings))delete object.bindings[key];Object.assign(object.bindings,oldBindings);throw error}
    return {item:"role:"+role.key,message:"Capability saved and bound to "+duty.label+". People with the role receive the change on publish."}
  })
  f.note("Binding this capability to a company role applies that company-wide authority to this object. People and groups keep their assignments when the binding changes.")
  {
    const assigned = assignmentLabels(ctx,role.key)
    f.note("Assigned to · " + (assigned.join(", ") || "No one"))
    const gated = steps.filter(step => step.role === role.key && step.independent)
    for (const step of gated) f.note(`${step.label} · native action refuses the record creator and last editor.`)
    f.action("remove","Remove object capability",() => {
      assertCanAssign(ctx)
      const remaining = roles.filter(item => item !== role)
      if (role.create && !remaining.some(item => item.create)) throw Error("Keep a role that can create records.")
      if (role.edit && !remaining.some(item => item.edit)) throw Error("Keep a role that can edit initial records.")
      if (steps.some(step => step.role === role.key)) throw Error("Move this role’s workflow steps to another role before removing it.")
      const object=project.objects.find(item=>item.source===app.source)!
      object.model.roles.splice(object.model.roles.indexOf(role),1)
      delete object.bindings[role.key]
      checkBlueprint(project,people)
      return { item:"",message:"Object capability removed. Its company role and assignments are retained for other objects." }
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
