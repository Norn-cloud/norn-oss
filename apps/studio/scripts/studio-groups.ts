import type { Group } from "../exact/blueprint.ts"
import { safeName, checkBlueprint } from "./studio-project.ts"
import { choice, entry, fieldValue, stableKey, type Active, type Form } from "./studio-form.ts"
import { ours, told } from "./studio-told.ts"

const assertCanAssign = ({editor}: Active) => {
  if (!editor.assign) throw Error("Access management permission required.")
}
const groupList = (ctx: Active) => ctx.project.groups ?? []
const groupKey = (label: string, key: string) => key || stableKey(label)

function identity(ctx: Active, id: string) {
  return ctx.people.find(person => person.id === id)?.name ?? "Former member"
}

function dutyLabel(ctx: Active, id: string) {
  const label=ctx.project.duties.find(duty=>duty.id===id)?.label??id
  const objects=ctx.project.objects.filter(object=>Object.values(object.bindings).includes(id)).map(object=>object.name)
  return `${label} · ${id}${objects.length?` · ${objects.join(", ")}`:" · not bound to an object"}`
}

function effective(project: Active["project"]) {
  const found = new Set<string>()
  const rows: {user:string;duty:string}[] = []
  const add = (user:string,duty:string) => {
    const key=JSON.stringify([user,duty])
    if (!found.has(key)) { found.add(key); rows.push({user,duty}) }
  }
  for (const grant of project.assignments) add(grant.user,grant.duty)
  for (const group of project.groups ?? []) for (const user of group.members) for (const duty of group.duties) add(user,duty)
  return rows
}

function effect(before: Active["project"], after: Active["project"], ctx: Active) {
  const id = (item:{user:string;duty:string}) => JSON.stringify([item.user,item.duty])
  const old = new Set(effective(before).map(id)), current = new Set(effective(after).map(id))
  const added=effective(after).filter(item=>!old.has(id(item))), removed=effective(before).filter(item=>!current.has(id(item)))
  const names=(items:typeof added)=>items.slice(0,8).map(item=>`${identity(ctx,item.user)} · ${dutyLabel(ctx,item.duty)}`)
  return [
    added.length ? (added.length===1?told("Company access gained · {count} assignment.",{count:"1"}):told("Company access gained · {count} assignments.",{count:String(added.length)})) : "Company access gained · none.",
    removed.length ? (removed.length===1?told("Company access revoked · {count} assignment.",{count:"1"}):told("Company access revoked · {count} assignments.",{count:String(removed.length)})) : "Company access revoked · none. Other grant sources may still apply.",
    ...(added.length?[told("Gains · {details}",{details:ours(names(added).join(", "))})]:[]),
    ...(removed.length?[told("Loses · {details}",{details:ours(names(removed).join(", "))})]:[]),
  ]
}

function candidate(ctx: Active, groups: Group[]) { return {...ctx.project,groups} }

function cloneGroups(ctx: Active) {
  return groupList(ctx).map(group=>({...group,members:group.members.slice(),duties:group.duties.slice()}))
}

function saveLabel(groups: Group[], key: string, value: string) {
  const target=groups.find(item=>item.key===key)
  if (!target) throw Error("Reload this group before changing it.")
  target.label=safeName(value,"group name")
}

export function groups(f: Form, ctx: Active) {
  const {project,people,editor}=ctx
  const existing=groupList(ctx)
  const key=f.list("Groups","Give a reusable people set company-wide roles.","Groups",[
    ...existing.map(group=>entry(group.key,group.label,`${group.members.length} ${group.members.length===1?"person":"people"} · ${group.duties.length} ${group.duties.length===1?"role":"roles"}`)),
    ...(editor.assign && existing.length<128?[entry("+","+ Create group")]:[]),
  ],editor.assign && existing.length<128?"+":existing.at(-1)?.key??"")
  const group=existing.find(item=>item.key===key)
  f.heading(group?.label??"New group",group?"This group grants company roles to every member. Changes stay in this draft until publication.":"Create a workspace group, then choose its people and company roles.")
  if (!editor.assign) return f.note("Access management permission required.")
  if (!group) {
    f.field("label","Group name")
    f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
    f.action("save","Create group",values=>{
      assertCanAssign(ctx)
      const label=safeName(fieldValue(values,"label"),"group name")
      const created:Group={key:groupKey(label,fieldValue(values,"key")),label,members:[],duties:[]}
      const next=[...cloneGroups(ctx),created]
      checkBlueprint(candidate(ctx,next),people)
      project.groups=next
      return {item:created.key,message:"Group created. Add people and company roles below."}
    })
    return
  }
  f.field("label","Group name",group.label)
  f.action("save","Save group name",values=>{
    assertCanAssign(ctx)
    const next=cloneGroups(ctx); saveLabel(next,group.key,fieldValue(values,"label"))
    checkBlueprint(candidate(ctx,next),people); project.groups=next
    return {item:group.key,message:"Group name saved."}
  })

  const addMembers=people.filter(person=>!group.members.includes(person.id))
  if (addMembers.length && group.members.length<512) {
    f.select("member","Add a person",[choice("","Choose a person"),...addMembers.map(person=>choice(person.id,`${person.name} · ${person.id}`))],"","Every listed member receives each group role.")
    f.action("add-member","Add person",values=>{
      assertCanAssign(ctx)
      const selected=people.find(person=>person.id===fieldValue(values,"member"))
      if (!selected || group.members.includes(selected.id)) throw Error("Choose a person not already in this group.")
      const next=cloneGroups(ctx); saveLabel(next,group.key,fieldValue(values,"label")); next.find(item=>item.key===group.key)!.members.push(selected.id)
      const nextProject=candidate(ctx,next); checkBlueprint(nextProject,people); const lines=effect(project,nextProject,ctx); project.groups=next
      return {item:group.key,message:told("Added {name} to {group}.",{name:selected.name,group:group.label}),lines}
    },"primary")
  } else f.note(group.members.length>=512?"This group has reached its 512 person limit.":"Every workspace person is already in this group.")

  const all=project.duties.map(duty=>choice(duty.id,dutyLabel(ctx,duty.id)))
  const add=all.filter(item=>!group.duties.includes(item.id)), remove=all.filter(item=>group.duties.includes(item.id))
  if (add.length && group.duties.length<128) {
    f.select("duty","Add a company role",[choice("","Choose a role"),...add],"","The role applies to every group member across all objects that bind to it.")
    f.action("add-duty","Add role to group",values=>{
      assertCanAssign(ctx)
      if (!project.duties.some(duty=>duty.id===fieldValue(values,"duty"))) throw Error("Choose a company role.")
      const next=cloneGroups(ctx); saveLabel(next,group.key,fieldValue(values,"label")); next.find(item=>item.key===group.key)!.duties.push(fieldValue(values,"duty"))
      const nextProject=candidate(ctx,next); checkBlueprint(nextProject,people); const lines=effect(project,nextProject,ctx); project.groups=next
      return {item:group.key,message:told("Added {name} to {group}.",{name:dutyLabel(ctx,fieldValue(values,"duty")),group:group.label}),lines}
    },"primary")
  } else if (!add.length) f.note("This group already has every company role.")
  else f.note("This group has reached its 128 role limit.")

  f.note("People · "+(group.members.map(id=>`${identity(ctx,id)} · ${id}`).join(" · ")||"None"))
  f.note("Roles · "+(group.duties.map(id=>dutyLabel(ctx,id)).join(" · ")||"None"))
  f.note("Each role applies to every member and every app bound to that company role. Removing one source preserves direct or group access from elsewhere.")
  const removals=[...group.members.map(id=>choice(JSON.stringify(["member",id]),`Person · ${identity(ctx,id)}`)),
    ...remove.map(item=>choice(JSON.stringify(["duty",item.id]),`Role · ${item.label}`)),
    choice(JSON.stringify(["group"]),`Group · Delete ${group.label} and its grants`)]
  f.select("removeTarget","Remove one group source",[choice("","Choose a source to remove"),...removals],"","A role removal affects every object that uses the company role.")
  f.action("remove","Remove selected source",values=>{
    assertCanAssign(ctx)
    let selected:unknown
    try {selected=JSON.parse(fieldValue(values,"removeTarget"))} catch {throw Error("Choose a group source to remove.")}
    if (!Array.isArray(selected)||selected.some(item=>typeof item!=="string")) throw Error("Choose a group source to remove.")
    const next=cloneGroups(ctx); let message:string
    if (selected[0]==="member"&&selected.length===2) {
      const person=people.find(item=>item.id===selected[1])
      if (!person||!group.members.includes(person.id)) throw Error("Choose a person in this group.")
      saveLabel(next,group.key,fieldValue(values,"label")); next.find(item=>item.key===group.key)!.members=group.members.filter(id=>id!==person.id)
      message=told("Removed {name} from {group}.",{name:person.name,group:group.label})
    } else if(selected[0]==="duty"&&selected.length===2) {
      if(!group.duties.includes(selected[1]!)) throw Error("Choose a role in this group.")
      saveLabel(next,group.key,fieldValue(values,"label")); next.find(item=>item.key===group.key)!.duties=group.duties.filter(id=>id!==selected[1])
      const role=dutyLabel(ctx,selected[1]!), count=String(group.members.length)
      message=group.members.length===1?told("Removed {role} from {name} for all {count} member.",{role,name:group.label,count}):told("Removed {role} from {name} for all {count} members.",{role,name:group.label,count})
    } else if(selected[0]==="group"&&selected.length===1) {
      next.splice(next.findIndex(item=>item.key===group.key),1); message=`Deleted ${group.label} and its group grants.`
    } else throw Error("Choose a person, role or group to remove.")
    const nextProject=candidate(ctx,next); checkBlueprint(nextProject,people); const lines=effect(project,nextProject,ctx); project.groups=next
    return {item:selected[0]==="group"?"":group.key,message,lines}
  },"danger")
}
