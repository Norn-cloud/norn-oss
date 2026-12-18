import type { Group } from "../exact/blueprint.ts"
import { safeName, checkBlueprint, effectiveAssignments, rolesOf } from "./studio-project.ts"
import { choice, entry, keyFor, type Active, type Form } from "./studio-form.ts"

const assertCanAssign = ({editor}: Active) => {
  if (!editor.assign) throw Error("Access management permission required.")
}
const groupList = (ctx: Active) => ctx.project.groups ?? []
const groupKey = (label: string, key: string) => key || keyFor(label)
const pairId = (app: string, role: string) => JSON.stringify([app,role])
const splitPair = (id: string) => {
  if (!id) throw Error("Choose an app duty.")
  const parsed: unknown = JSON.parse(id)
  if (!Array.isArray(parsed) || parsed.length !== 2 || parsed.some(part => typeof part !== "string")) throw Error("Choose an app duty.")
  return { app:parsed[0] as string,role:parsed[1] as string }
}

function identity(ctx: Active, id: string) {
  return ctx.people.find(person => person.id === id)?.name ?? "Former member"
}

function dutyLabel(ctx: Active, appId: string, roleKey: string) {
  const app = ctx.project.apps.find(item => item.id === appId)
  const role = app && rolesOf(app).find(item => item.key === roleKey)
  return `${app?.title ?? appId} · ${role?.label ?? roleKey}`
}

function effect(before: Active["project"], after: Active["project"], ctx: Active) {
  const key = (item: {app:string;user:string;role:string}) => JSON.stringify([item.app,item.user,item.role])
  const beforeItems = effectiveAssignments(before)
  const afterItems = effectiveAssignments(after)
  const beforeSet = new Set(beforeItems.map(key)), afterSet = new Set(afterItems.map(key))
  const added = afterItems.filter(item => !beforeSet.has(key(item)))
  const removed = beforeItems.filter(item => !afterSet.has(key(item)))
  const noun = (count: number) => count === 1 ? "duty" : "duties"
  const lines = [
    added.length ? `Effective access gained · ${added.length} ${noun(added.length)} for ${new Set(added.map(item => item.user)).size} ${new Set(added.map(item => item.user)).size === 1 ? "person" : "people"}.`
      : "Effective access gained · none. A direct assignment or another group may still provide the same duties.",
    removed.length ? `Effective access revoked · ${removed.length} ${noun(removed.length)} for ${new Set(removed.map(item => item.user)).size} ${new Set(removed.map(item => item.user)).size === 1 ? "person" : "people"}.`
      : "Effective access revoked · none. Any duties still have another grant source.",
  ]
  if (added.length) lines.push("Gains · " + added.slice(0,8).map(item => `${identity(ctx,item.user)} · ${dutyLabel(ctx,item.app,item.role)}`).join(", "))
  if (removed.length) lines.push("Loses · " + removed.slice(0,8).map(item => `${identity(ctx,item.user)} · ${dutyLabel(ctx,item.app,item.role)}`).join(", "))
  return lines
}

function candidate(ctx: Active, groups: Group[]) {
  return {...ctx.project,groups}
}

function cloneGroups(ctx: Active) {
  return groupList(ctx).map(group => ({...group,members:group.members.slice(),duties:group.duties.map(duty => ({...duty}))}))
}

function saveLabel(groups: Group[], key: string, value: string) {
  const target = groups.find(item => item.key === key)
  if (!target) throw Error("Reload this group before changing it.")
  target.label = safeName(value,"group name")
}

export function groups(f: Form, ctx: Active) {
  const {project,people,editor} = ctx
  const existing = groupList(ctx)
  const key = f.list("Groups","Give a reusable people set duties across apps. Everyone still uses the same workspace identity.","Groups",[
    ...existing.map(group => entry(group.key,group.label,`${group.members.length} ${group.members.length === 1 ? "person" : "people"} · ${group.duties.length} ${group.duties.length === 1 ? "app duty" : "app duties"}`)),
    ...(editor.assign && existing.length < 128 ? [entry("+","+ Create group")] : []),
  ],editor.assign && existing.length < 128 ? "+" : existing.at(-1)?.key ?? "")
  const group = existing.find(item => item.key === key)
  f.heading(group?.label ?? "New group",group ? "This workspace-wide group grants its listed app duties to every member. Changes stay in this draft until publication." : "Create a reusable workspace group, then choose its people and app duties.")
  if (!editor.assign) return f.note("Access management permission required.")
  if (!group) {
    f.field("label","Group name")
    f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
    f.action("save","Create group",values => {
      assertCanAssign(ctx)
      const label = safeName(values.label,"group name")
      const created: Group = {key:groupKey(label,values.key),label,members:[],duties:[]}
      const next = [...cloneGroups(ctx),created]
      checkBlueprint(candidate(ctx,next),people)
      project.groups = next
      return {item:created.key,message:"Group created. Add people and app duties below."}
    })
    return
  }

  f.field("label","Group name",group.label)
  f.action("save","Save group name",values => {
    assertCanAssign(ctx)
    const next = cloneGroups(ctx)
    const target = next.find(item => item.key === group.key)!
    target.label = safeName(values.label,"group name")
    checkBlueprint(candidate(ctx,next),people)
    project.groups = next
    return {item:group.key,message:"Group name saved."}
  })

  const memberOptions = people.map(person => choice(person.id,`${person.name} · ${person.id}`))
  if (memberOptions.length) {
    const addOptions = memberOptions.filter(person => !group.members.includes(person.id))
    const addCandidate = addOptions[0]
    if (addOptions.length) f.select("member","Add a person",[choice("","Choose a person"),...addOptions],"","Search the workspace directory. Already added people are omitted.")
    if (group.members.length < 512 && addOptions.length) f.action("add-member","Add person",values => {
      assertCanAssign(ctx)
      const selected = people.find(person => person.id === values.member)
      if (!selected) throw Error("Choose a workspace person.")
      if (group.members.includes(selected.id)) throw Error(`${selected.name} is already in this group.`)
      const next = cloneGroups(ctx)
      saveLabel(next,group.key,values.label)
      next.find(item => item.key === group.key)!.members.push(selected.id)
      const nextProject = candidate(ctx,next)
      checkBlueprint(nextProject,people)
      const impact = effect(project,nextProject,ctx)
      project.groups = next
      return {item:group.key,message:`Added ${selected.name} to ${next.find(item => item.key === group.key)!.label}.`,lines:impact}
    },"primary")
    else if (!addCandidate && !group.members.length && people.length === 0) f.note("Enroll workspace people before adding group members.")
    else if (!addCandidate) f.note("Every workspace person is already in this group.")
    else f.note("This group has reached its 512 person limit.")
  } else f.note("Enroll workspace people before adding group members.")

  const allDutyOptions = project.apps.flatMap(app => rolesOf(app).map(role => choice(pairId(app.id,role.key),`${app.title} · ${role.label}`)))
  const dutyOptions = allDutyOptions.filter(option => !group.duties.some(duty => pairId(duty.app,duty.role) === option.id))
  const removeDutyOptions = allDutyOptions.filter(option => group.duties.some(duty => pairId(duty.app,duty.role) === option.id))
  if (allDutyOptions.length) {
    if (dutyOptions.length) f.select("duty","Add an app duty",[choice("","Choose an app duty"),...dutyOptions],"","This duty will apply to every group member. Existing duties are omitted.")
    if (group.duties.length < 128 && dutyOptions.length) f.action("add-duty","Add duty to group",values => {
      assertCanAssign(ctx)
      const selected = splitPair(values.duty)
      if (!project.apps.some(app => app.id === selected.app && rolesOf(app).some(role => role.key === selected.role)))
        throw Error("Choose a duty defined for an installed app.")
      if (group.duties.some(duty => duty.app === selected.app && duty.role === selected.role)) throw Error("This group already has that app duty.")
      const next = cloneGroups(ctx)
      saveLabel(next,group.key,values.label)
      next.find(item => item.key === group.key)!.duties.push(selected)
      const nextProject = candidate(ctx,next)
      checkBlueprint(nextProject,people)
      const impact = effect(project,nextProject,ctx)
      project.groups = next
      const target = next.find(item => item.key === group.key)!
      const scope = group.members.length ? `It applies to all ${group.members.length} ${group.members.length === 1 ? "member" : "members"}.` : "It will apply when people are added to this group."
      return {item:group.key,message:`Added ${dutyLabel(ctx,selected.app,selected.role)} to ${target.label}. ${scope}`,lines:impact}
    },"primary")
    else if (!dutyOptions.length) f.note("This group already has every installed app duty.")
    else f.note("This group has reached its 128 app duty limit.")
  } else f.note("Create an app and duty before granting group access.")

  f.note("People · " + (group.members.map(id => `${identity(ctx,id)} · ${id}`).join(" · ") || "None"))
  f.note("Duties · " + (group.duties.map(duty => dutyLabel(ctx,duty.app,duty.role)).join(" · ") || "None"))
  f.note("Grant source · each group duty applies to every listed member in every app named above. Direct assignments and other groups can keep a person’s access after this source is removed.")
  const memberRemovals = memberOptions.filter(person => group.members.includes(person.id))
    .map(person => choice(JSON.stringify(["member",person.id]),`Person · ${person.label}`))
  const dutyRemovals = removeDutyOptions.map(option => choice(JSON.stringify(["duty",option.id]),`Duty · ${option.label}`))
  const removalOptions = [...memberRemovals,...dutyRemovals,choice(JSON.stringify(["group"]),`Group · Delete ${group.label} and its grants`)]
  f.select("removeTarget","Remove one group source",[choice("","Choose a source to remove"),...removalOptions],"",
    "Removing a person revokes their group duties. Removing a duty changes access for every member. Other grant sources stay active.")
  f.action("remove","Remove selected source",values => {
    assertCanAssign(ctx)
    let selected: unknown
    try { selected = JSON.parse(values.removeTarget) } catch { throw Error("Choose a group source to remove.") }
    if (!Array.isArray(selected) || selected.some(item => typeof item !== "string")) throw Error("Choose a group source to remove.")
    const next = cloneGroups(ctx)
    let message: string
    if (selected[0] === "member" && selected.length === 2) {
      const person = people.find(item => item.id === selected[1])
      if (!person || !group.members.includes(person.id)) throw Error("Choose a person in this group.")
      saveLabel(next,group.key,values.label)
      next.find(item => item.key === group.key)!.members = group.members.filter(id => id !== person.id)
      message = `Removed ${person.name} from ${next.find(item => item.key === group.key)!.label}.`
    } else if (selected[0] === "duty" && selected.length === 2) {
      const duty = splitPair(selected[1]!)
      if (!group.duties.some(item => item.app === duty.app && item.role === duty.role)) throw Error("Choose a duty in this group.")
      saveLabel(next,group.key,values.label)
      next.find(item => item.key === group.key)!.duties = group.duties.filter(item => item.app !== duty.app || item.role !== duty.role)
      message = `Removed ${dutyLabel(ctx,duty.app,duty.role)} from ${next.find(item => item.key === group.key)!.label} for all ${group.members.length} ${group.members.length === 1 ? "member" : "members"}.`
    } else if (selected[0] === "group" && selected.length === 1) {
      next.splice(next.findIndex(item => item.key === group.key),1)
      message = `Deleted ${group.label} and its group grants.`
    } else throw Error("Choose a person, duty or group to remove.")
    const nextProject = candidate(ctx,next)
    checkBlueprint(nextProject,people)
    const impact = effect(project,nextProject,ctx)
    project.groups = next
    return {item:selected[0] === "group" ? "" : group.key,message,lines:impact}
  },"danger")
}
