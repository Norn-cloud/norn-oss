import type { AppRole, Blueprint, Comparison } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { operations as receivablesPolicy } from "../exact/receivables.norn.ts"
import { cashOperations } from "../exact/cash-desk.norn.ts"
import type { AccessAction, AccessCell, AccessMatrix, AccessRow } from "../exact/access-matrix.ts"
import { templateCondition } from "./studio-template-limits.ts"
import { checkBlueprint, effectiveAssignments, pack, rolesOf } from "./studio-project.ts"
import { bool, choice, entry, keyFor, option, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

type Section = "people" | "roles"
type NativeGrant = { readonly kind: "action"; readonly actionId: string } | string
type NativePolicy = {
  readonly grants: Readonly<Record<string, readonly NativeGrant[]>>
  readonly reveal: Readonly<Record<string, readonly string[]>>
  readonly declassify: Readonly<Record<string, readonly string[]>>
  readonly abac: { readonly makerChecker?: readonly { readonly action: { readonly actionId: string }; readonly requesterField: string }[] } | null
}
type NativeAction = { id: string; label: string; detail: string; roles: Set<string>; constrainedRoles: Map<string,string> }

const staticPolicies: Record<string, NativePolicy> = {
  receivables: receivablesPolicy as NativePolicy,
  "cash-count": cashOperations as NativePolicy,
}

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase()+part.slice(1)).join(" ")
const comparisonText = (comparison: Comparison, app: Active["app"]) => {
  const field = app.model.fields.find(item => item.key === comparison.field)?.label ?? comparison.field
  const operator: Record<string,string> = {eq:"=",ne:"≠",gt:">",ge:"≥",lt:"<",le:"≤",present:"has a value"}
  return `${field} ${operator[comparison.operator] ?? comparison.operator}${comparison.operator === "present" ? "" : ` ${comparison.value}`}`
}
const actorText = (kind: string | undefined) => kind === "different_creator" ? "must differ from record creator"
  : kind === "different_updater" ? "must differ from last editor" : kind === "different_both" ? "must differ from creator and last editor" : ""

function nativeActions(app: Active["app"]): NativeAction[] {
  if (app.kind === "records") {
    const roles = app.model.roles
    const actions: NativeAction[] = [{ id:`${modelNamespace(app.id)}.reader`,label:"Read records",detail:`${modelNamespace(app.id)}.reader · assigned roles`,roles:new Set(roles.map(r => r.key)),constrainedRoles:new Map() }]
    const append = (id: string, label: string, detail: string, permitted: (role: AppRole) => boolean, condition: Comparison[] = []) => {
      const assigned = roles.filter(permitted)
      const applicable = app.model.rules.filter(rule => (rule.on === "all" || rule.on === id) && rule.kind && rule.kind !== "condition")
      const constraints = [
        ...(condition.length ? [`Requires ${condition.map(item => comparisonText(item,app)).join(" and ")}.`] : []),
        ...applicable.map(rule => `${rule.label}: actor ${actorText(rule.kind)}${rule.when?.length ? ` when ${rule.when.map(item => comparisonText(item,app)).join(" and ")}` : ""}.`),
      ]
      actions.push({ id:`${modelNamespace(app.id)}.${id}`,label,detail:`${modelNamespace(app.id)}.${id} · ${detail}${constraints.length ? ` · ${constraints.join(" · ")}` : ""}`,roles:new Set(assigned.map(r => r.key)),
        constrainedRoles:new Map(constraints.length ? assigned.map(role => [role.key,constraints.join(" ")]) : []) })
    }
    append("create","Create records","Generated create action",role => role.create)
    append("edit","Edit initial records","Generated edit action",role => role.edit)
    for (const step of app.model.steps) append(step.key,step.label,`${step.from} → ${step.to}`,
      role => step.role === role.key,step.when ?? [])
    for (const step of app.model.steps.filter(step => step.independent)) {
      const action = actions.find(item => item.id === `${modelNamespace(app.id)}.${step.key}`)
      if (action) for (const role of action.roles) action.constrainedRoles.set(role,`${action.constrainedRoles.get(role) ?? ""} Native step requires a different actor than the record creator and last editor.`.trim())
    }
    return actions
  }

  const policy = staticPolicies[app.kind]
  if (!policy) throw Error("No native access definition is available for this app.")
  const actions: NativeAction[] = [{ id:"read",label:"Read records",detail:`${pack(app.kind).namespace} · assignment to a native duty`,
    roles:new Set(rolesOf(app).map(r => r.key)),constrainedRoles:new Map() }]
  for (const [role, grants] of Object.entries(policy.grants)) for (const grant of grants) {
    const id = typeof grant === "string" ? grant : grant.actionId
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
    const action = actions.find(item => item.id === check.action.actionId)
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
  const native = nativeActions(app)
  const actions = native.map(({roles: _,constrainedRoles,...action}): AccessAction => action)
  const grants = effectiveAssignments(project).filter(grant => grant.app === app.id)
  const direct = new Set(project.assignments.filter(grant => grant.app === app.id).map(grant => JSON.stringify([grant.user,grant.role])))
  const groupSources = new Map<string,string[]>()
  for (const group of project.groups ?? []) for (const user of group.members) for (const duty of group.duties) {
    if (duty.app !== app.id) continue
    const key = JSON.stringify([user,duty.role])
    const sources = groupSources.get(key) ?? []
    sources.push(group.label)
    groupSources.set(key,sources)
  }
  const rows: AccessRow[] = section === "roles"
    ? rolesOf(app).map(role => {
        const direct = project.assignments.filter(grant => grant.app === app.id && grant.role === role.key).length
        const inherited = (project.groups ?? []).filter(group => group.duties.some(duty => duty.app === app.id && duty.role === role.key)).length
        return { id:`role:${role.key}`,label:role.label,
          detail:`${app.space} · ${direct} direct ${direct === 1 ? "person" : "people"} · ${inherited} groups with this duty`,tag:"Duty",
          cells:cellsFor(native,[role.key]) }
      })
    : people.map(person => {
        const assigned = grants.filter(grant => grant.user === person.id)
        const roleKeys = assigned.map(grant => grant.role)
        const labels = roleKeys.map(role => {
          const label = rolesOf(app).find(item => item.key === role)?.label ?? role
          const sources = groupSources.get(JSON.stringify([person.id,role])) ?? []
          return sources.length ? `${label} · ${sources.join("/")}` : `${label} · direct`
        })
        const hasDirect = assigned.some(grant => direct.has(JSON.stringify([person.id,grant.role])))
        const hasInherited = assigned.some(grant => groupSources.has(JSON.stringify([person.id,grant.role])))
        return { id:`user:${person.id}`,label:person.name,detail:labels.length ? labels.join(" · ") : "No app duty assigned",tag:hasInherited ? (hasDirect ? "Direct + group" : "Group") : hasDirect ? "Direct" : "Unassigned",
          cells:cellsFor(native,roleKeys) }
      })
  return { title:section === "roles" ? "Duty action coverage" : "Effective access by person",
    caption:section === "roles" ? "Every column comes from the app’s native policy." : "Direct assignments and workspace group duties combine for this app. Removing one source keeps access granted by another.",
    scope:`${app.title} · ${app.space} · app-scoped duties. ${app.kind === "records" ? "Generated record policy and workflow actions." : "Installed action grants, reveal rules, declassification rules and native checks."}`,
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
  return existing?.key ?? (values.key || keyFor(values.label))
}

function putRole(app: Active["app"], before: AppRole | undefined, after: AppRole) {
  if (before) app.model.roles[app.model.roles.indexOf(before)] = after
  else app.model.roles.push(after)
  return { item:after.key,message:"Duty saved to the draft." }
}

function assignmentLabels(ctx: Active, role: string) {
  return effectiveAssignments(ctx.project).filter(grant => grant.app === ctx.app.id && grant.role === role)
    .map(grant => {
      const person = ctx.people.find(item => item.id === grant.user)?.name ?? "Former member"
      const groups = (ctx.project.groups ?? []).filter(group => group.members.includes(grant.user) && group.duties.some(duty => duty.app === grant.app && duty.role === grant.role))
      return groups.length ? `${person} · ${groups.map(group => group.label).join("/")}` : person
    })
}

export function modelRoles(f: Form, ctx: Active) {
  const {app,editor,project,people} = ctx
  if (f.panel.item.startsWith("role:")) f.panel.item = f.panel.item.slice("role:".length)
  if (app.kind !== "records") {
    f.list("Duties","This app’s duties and actions come from its installed native access definition.","Duties",
      rolesOf(app).map(role => entry(role.key,role.label,assignmentLabels(ctx,role.key).join(", "))))
    const key = f.panel.item
    const role = rolesOf(app).find(item => item.key === key)
    f.heading(role?.label ?? "Installed duties",role ? "This duty is fixed by the app definition." : "Native grants cannot be changed here.")
    f.note("The action matrix lists each exact granted action, reveal or declassification capability.")
    if (role) f.note("Assigned to · " + (assignmentLabels(ctx,role.key).join(", ") || "No one"))
    return
  }
  const {roles,steps} = app.model
  const actions = (role: AppRole) => ["Read records",...(role.create ? ["Create records"] : []),...(role.edit ? ["Edit initial records"] : []),
    ...steps.filter(step => step.role === role.key).map(step => `${step.label}${step.independent ? " · requires a different actor" : ""}`)]
  const key = f.list("Duties","A duty grants generated record actions to people assigned in this app.","Duties",[
    ...roles.map(role => entry(role.key,role.label,actions(role).join(" · "),`${assignmentLabels(ctx,role.key).length} people`)),
    ...(editor.assign ? [entry("+","+ Add duty")] : []),
  ])
  const role = roles.find(item => item.key === key)
  f.heading(role?.label ?? "New duty",role ? "App-scoped grants · " + actions(role).join(" · ") : "Define the exact actions this duty grants.")
  if (!editor.assign) return f.note("Access management permission required.")
  identify(f,"Duty name",role)
  f.select("create","Create records and import",yesNo,bool(role?.create))
  f.select("edit","Edit initial records",yesNo,bool(role?.edit))
  f.action("save",role ? "Save duty" : "Add duty",v => {
    assertCanAssign(ctx)
    const updated: AppRole = {key:roleKey(v,role),label:v.label,create:v.create === "yes",edit:v.edit === "yes"}
    const roles = app.model.roles.slice()
    if (role) roles[roles.indexOf(role)] = updated
    else roles.push(updated)
    const candidate: Blueprint = {...project,apps:project.apps.map(item => item === app ? {...app,model:{...app.model,roles}} : item)}
    checkBlueprint(candidate,people)
    return putRole(app,role,updated)
  })
  if (role) {
    f.note("Scope · " + app.title + " only. This does not grant the same duty in other apps.")
    const assigned = assignmentLabels(ctx,role.key)
    f.note("Assigned to · " + (assigned.join(", ") || "No one"))
    const gated = steps.filter(step => step.role === role.key && step.independent)
    for (const step of gated) f.note(`${step.label} · native action refuses the record creator and last editor.`)
    f.action("remove","Remove duty and its assignments",() => {
      assertCanAssign(ctx)
      const remaining = roles.filter(item => item !== role)
      if (role.create && !remaining.some(item => item.create)) throw Error("Keep a duty that can create records.")
      if (role.edit && !remaining.some(item => item.edit)) throw Error("Keep a duty that can edit initial records.")
      if (steps.some(step => step.role === role.key)) throw Error("Move this duty’s workflow steps to another duty before removing it.")
      if ((project.groups ?? []).some(group => group.duties.some(duty => duty.app === app.id && duty.role === role.key)))
        throw Error("Remove this duty from Groups before deleting it.")
      const before = project.assignments.length
      app.model.roles.splice(app.model.roles.indexOf(role),1)
      for (let i=project.assignments.length-1;i>=0;i--) if (project.assignments[i]!.app === app.id && project.assignments[i]!.role === role.key) project.assignments.splice(i,1)
      checkBlueprint(project,people)
      return { item:"",message:`Removed the duty and ${before-project.assignments.length} app assignment${before-project.assignments.length === 1 ? "" : "s"}.` }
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
  const {app,project,people: members,editor} = ctx
  const requested = f.panel.item
  const requestedUser = requested.startsWith("user:") ? requested.slice("user:".length) : ""
  const grants = project.assignments.filter(grant => grant.app === app.id)
  const roles = rolesOf(app).map(option)
  const peopleOptions = members.map(person => choice(person.id,`${person.name} · ${person.id}`))
  const userIndex = requestedUser ? grants.findIndex(grant => grant.user === requestedUser) : -1
  f.list("People","Direct grants apply to one person in this app. Workspace groups provide inherited duties across apps.","Direct assignments",[
    ...grants.map((grant,index) => {
      const member = members.find(person => person.id === grant.user)
      const role = roles.find(item => item.id === grant.role)
      return entry(String(index),member?.name ?? "Former member",role?.label ?? grant.role,grant.user)
    }),
    ...(editor.assign ? [entry("+","+ Assign people")] : []),
  ],editor.assign ? "+" : "")
  if (requestedUser && members.some(m => m.id === requestedUser)) f.panel.item = userIndex >= 0 ? String(userIndex) : requested
  const current = grants.find((_,index) => String(index) === f.panel.item)
  f.heading(current ? "Change direct assignment" : "Assign a direct duty",`${app.title} · ${app.space} · this direct grant applies to this app only and stays in the draft until publication.`)
  const inspectedUser = current?.user ?? requestedUser
  if (inspectedUser) {
    const inherited = effectiveAssignments(project).filter(grant => grant.app === app.id && grant.user === inspectedUser &&
      !project.assignments.some(direct => direct.app === grant.app && direct.user === grant.user && direct.role === grant.role))
    const details = inherited.map(grant => {
      const label = roles.find(role => role.id === grant.role)?.label ?? grant.role
      const sources = (project.groups ?? []).filter(group => group.members.includes(inspectedUser) && group.duties.some(duty => duty.app === app.id && duty.role === grant.role))
      return `${label} · ${sources.map(group => group.label).join("/")}`
    })
    if (details.length) f.note("Inherited app duties · " + details.join(" · "),"Manage inherited duties in Groups. A direct assignment change does not revoke these group grants.")
  }
  if (!editor.assign) return f.note("Access management permission required.")
  if (!roles.length || !peopleOptions.length) return f.note("Set up at least one app duty and enroll a workspace member first.")
  const next = roles.find(role => !grants.some(grant => grant.role === role.id)) ?? roles[0]!
  const preselected = requestedUser && members.some(person => person.id === requestedUser) ? requestedUser : undefined
  f.select("user","Person",[choice("","Choose a person"),...peopleOptions],current?.user ?? preselected ?? "")
  f.select("role","Duty",roles,current?.role ?? next.id)
  if (!current) f.field("members","Assign a list instead","",[],"Optional. When you enter a list, only the listed people receive the duty. Enter one exact member name or identity ID per line.",true)
  f.action("save",current ? "Save assignment" : "Assign duty",values => {
    assertCanAssign(ctx)
    const chosen = values.members?.trim() ? membersFrom(values.members,members) : [members.find(person => person.id === values.user)!]
    if (chosen.some(person => !person)) throw Error("Choose a workspace member.")
    const nextRole = values.role
    if (!roles.some(role => role.id === nextRole)) throw Error("Choose a duty defined for this app.")
    const inheritedSources = (user: string, role: string) => (project.groups ?? []).filter(group => group.members.includes(user) &&
      group.duties.some(duty => duty.app === app.id && duty.role === role))
    const oldSources = current ? inheritedSources(current.user,current.role) : []
    if (current && oldSources.length && (chosen[0]!.id !== current.user || nextRole !== current.role))
      throw Error(`This assignment is also granted by ${oldSources.map(group => group.label).join(", ")}. Change that group first to revoke its access.`)
    for (const person of chosen) if (inheritedSources(person.id,nextRole).length &&
        (!current || person.id !== current.user || nextRole !== current.role))
      throw Error(`${person.name} already receives this duty through a group. Manage it in Groups instead of adding a duplicate direct assignment.`)
    const assignments = project.assignments.slice()
    if (current) {
      const index = assignments.indexOf(current)
      if (index < 0) throw Error("Reload this assignment before editing it.")
      assignments[index] = {app:app.id,user:chosen[0]!.id,role:nextRole}
    } else {
      for (const person of chosen) {
        if (grants.some(grant => grant.user === person.id && grant.role === nextRole)) throw Error(`${person.name} already has this duty.`)
      }
      assignments.push(...chosen.map(person => ({app:app.id,user:person.id,role:nextRole})))
    }
    checkBlueprint({...project,assignments},members)
    project.assignments = assignments
    return { item:"+",message:current ? "Direct assignment saved. Group grants are unchanged." : `Added the direct ${roles.find(role => role.id === nextRole)!.label} duty for ${chosen.length} ${chosen.length === 1 ? "person" : "people"} in ${app.title}.` }
  })
  if (current) f.action("remove","Remove assignment",() => {
    assertCanAssign(ctx)
    const sources = (project.groups ?? []).filter(group => group.members.includes(current.user) && group.duties.some(duty => duty.app === app.id && duty.role === current.role))
    if (sources.length) throw Error(`This person keeps the duty through ${sources.map(group => group.label).join(", ")}. Remove the group source in Groups to revoke access.`)
    const assignments = project.assignments.filter(grant => grant !== current)
    checkBlueprint({...project,assignments},members)
    project.assignments = assignments
    return { item:"",message:`Direct assignment removed from ${app.title}. No group grant was changed.` }
  },"danger")
  f.note("Effective app access combines direct assignments and workspace groups. Removing one source keeps a duty while another source still grants it. See the matrix for the actions each duty permits and its native checks.")
  if (app.kind === "cash-count") f.note("A person cannot hold both Cashier and Supervisor for this app. The native policy also requires a different assigned cashier for review and close actions.")
  const effective = effectiveAssignments(project).filter(grant => grant.app === app.id)
  const missing = roles.filter(role => !effective.some(grant => grant.role === role.id))
  if (missing.length) f.note("No effective assignee · " + missing.map(role => role.label).join(", "))
}
