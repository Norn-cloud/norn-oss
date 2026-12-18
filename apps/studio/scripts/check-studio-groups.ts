import type { Blueprint, Group } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { accessMatrix, people as peopleEditor } from "./studio-access.ts"
import { form, type Active } from "./studio-form.ts"
import { groups } from "./studio-groups.ts"
import { assignedApps, assignedRoles, blank, checkAccessChange, checkBlueprint, effectiveAssignments, makeDesign } from "./studio-project.ts"

function assert(value: unknown, message: string): asserts value {
  if (!value) throw Error(message)
}

function panel(app: string, section: string, item = ""): StudioPanel {
  return {app,section,item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,apps:[],tools:[],title:"",caption:"",group:"",rows:[],
    heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""}
}

const directory = [{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Dana Park"}]
const app = makeDesign("records","Requests","Operations","requests")
const other = makeDesign("records","Reviews","Compliance","reviews")
const team: Group = {key:"service_team",label:"Service team",members:["u1","u2"],duties:[{app:app.id,role:"reviewer"},{app:other.id,role:"editor"}]}
const blueprint: Blueprint = {apps:[app,other],assignments:[{app:app.id,user:"u1",role:"reviewer"}],groups:[team]}

const expanded = effectiveAssignments(blueprint)
assert(expanded.filter(grant => grant.app === app.id && grant.user === "u1" && grant.role === "reviewer").length === 1,
  "direct and inherited copies of the same app duty resolve to one effective grant")
assert(expanded.some(grant => grant.app === other.id && grant.user === "u2" && grant.role === "editor"),
  "group duties apply across apps from one shared identity")
assert(assignedRoles(blueprint,"u2").includes("app_reviews_editor"),"assigned roles include inherited native role ids")
assert(assignedApps({blueprint,pages:[]},"u2").designs.some(design => design.id === other.id),"assigned apps include group-provided access")
checkBlueprint(blueprint,directory)

const directEdit = form(panel(app.id,"people","0"))
const groupContext: Active = {dir:"/tmp",project:blueprint,people:directory,editor:{id:"u1",publish:true,assign:true},app}
peopleEditor(directEdit,groupContext)
let ineffectiveRemovalBlocked = false
try { await directEdit.submit({command:"remove",digest:"",values:["u1","reviewer"]}) }
catch (error) { ineffectiveRemovalBlocked = error instanceof Error && error.message.includes(team.label) }
assert(ineffectiveRemovalBlocked && blueprint.assignments.length === 1,"direct removal warns and blocks when the group still grants the same effective duty")

const ctx: Active = {dir:"/tmp",project:blueprint,people:directory,editor:{id:"u1",publish:true,assign:true},app}
const matrix = accessMatrix(ctx,"people")
const member = matrix.rows.find(row => row.id === "user:u1")!
assert(member.tag === "Direct + group" && member.detail.includes(team.label),"effective access shows a separate inherited group badge")
assert(accessMatrix(ctx,"people").rows.find(row => row.id === "user:u3")!.tag === "Unassigned","unassigned people remain visible with no inherited duties")

const emptyPublished: Blueprint = {apps:[app],assignments:[],groups:[]}
checkBlueprint(emptyPublished,directory,true)
assert(effectiveAssignments(emptyPublished).length === 0,"publication allows an app with no assigned people")

const createForm = form(panel(app.id,"groups","+"))
groups(createForm,ctx)
await createForm.submit({command:"save",digest:"",values:["Operations partners",""]})
assert(blueprint.groups?.some(group => group.label === "Operations partners"),"manager can create a named group")
const created = blueprint.groups!.find(group => group.label === "Operations partners")!

const addMember = form(panel(app.id,"groups",created.key))
groups(addMember,ctx)
const addMemberValues = addMember.panel.fields.map(field => field.key === "label" ? "Operations crew" : field.key === "member" ? "u3" : field.value)
await addMember.submit({command:"add-member",digest:"",values:addMemberValues})
assert(blueprint.groups!.find(group => group.key === created.key)!.members.includes("u3"),"member search adds the selected shared identity")
assert(blueprint.groups!.find(group => group.key === created.key)!.label === "Operations crew","renaming a group while adding a person saves both edits")
const afterMember = form(panel(app.id,"groups",created.key))
groups(afterMember,ctx)
assert(!afterMember.panel.fields.find(field => field.key === "member")!.options.some(option => option.id === "u3"),"already added people are omitted from the add-member choices")

const addDuty = form(panel(app.id,"groups",created.key))
groups(addDuty,ctx)
const addDutyValues = addDuty.panel.fields.map(field => field.key === "label" ? "Operations reviewers" : field.key === "duty" ? JSON.stringify([other.id,"reviewer"]) : field.value)
const added = await addDuty.submit({command:"add-duty",digest:"",values:addDutyValues})
assert(added.message?.includes("all 1 member") && added.lines?.some(line => line.includes("Effective access gained · 1 duty for 1 person")),"impact names the effective access gained by the group duty")
assert(effectiveAssignments(blueprint).some(grant => grant.app === other.id && grant.user === "u3" && grant.role === "reviewer"),"one group duty grants the app role to all group members")
assert(blueprint.groups!.find(group => group.key === created.key)!.label === "Operations reviewers","renaming a group while adding a duty saves both edits")
const dutyOptions = form(panel(app.id,"groups",created.key))
groups(dutyOptions,ctx)
assert(!dutyOptions.panel.fields.find(field => field.key === "duty")!.options.some(option => option.id === JSON.stringify([other.id,"reviewer"])),"already added duties are omitted from add-duty choices")
assert(dutyOptions.panel.fields.find(field => field.key === "removeTarget")!.options.some(option => option.id === JSON.stringify(["duty",JSON.stringify([other.id,"reviewer"])])),"current duties appear in the unified removal selector")

const removeMember = form(panel(app.id,"groups",created.key))
groups(removeMember,ctx)
for (const command of ["remove","add-member","add-duty"]) {
  const prior = JSON.stringify(blueprint)
  let refused = false
  try { await removeMember.submit({command,digest:"",values:removeMember.panel.fields.map(field=>field.value)}) }
  catch (error) { refused = error instanceof Error && /Choose/.test(error.message) }
  assert(refused && JSON.stringify(blueprint)===prior,"changes require an explicit choice of person, duty or group source")
}
const currentLabel = blueprint.groups!.find(group => group.key === created.key)!.label
const removeValues = removeMember.panel.fields.map(field => field.key === "label" ? currentLabel : field.key === "removeTarget" ? JSON.stringify(["member","u3"]) : field.value)
const removed = await removeMember.submit({command:"remove",digest:"",values:removeValues})
assert(removed.lines?.some(line => line.includes("Effective access revoked · 1 duty for 1 person")),"removal reports actual access revoked with singular grammar")
assert(!effectiveAssignments(blueprint).some(grant => grant.app === other.id && grant.user === "u3" && grant.role === "reviewer"),"removing a member revokes inherited access from that group")
assert(removeMember.panel.controls.filter(control => control.tone === "danger").length === 1,"group removal uses one action for people, duties or the whole group")
assert(blueprint.groups!.find(group => group.key === created.key)!.label === currentLabel,"removing a person preserves the current group name")

const removeDuty = form(panel(app.id,"groups",created.key))
groups(removeDuty,ctx)
const removeDutyValues = removeDuty.panel.fields.map(field => field.key === "removeTarget" ? JSON.stringify(["duty",JSON.stringify([other.id,"reviewer"])]) : field.value)
const dutyRemoved = await removeDuty.submit({command:"remove",digest:"",values:removeDutyValues})
assert(dutyRemoved.message?.includes("all 0 members") && !effectiveAssignments(blueprint).some(grant => grant.app === other.id && grant.user === "u3"),
  "removing a group duty reports its app scope and current member count")

const redundantGrantProject: Blueprint = {...blueprint,assignments:[...blueprint.assignments,
  {app:app.id,user:"u3",role:"reviewer"},{app:other.id,user:"u3",role:"reviewer"}]}
const redundantContext: Active = {...ctx,project:redundantGrantProject}
const redundantAdd = form(panel(app.id,"groups",created.key))
groups(redundantAdd,redundantContext)
const redundantValues = redundantAdd.panel.fields.map(field => field.key === "label" ? created.label : field.key === "member" ? "u3" : field.value)
const redundant = await redundantAdd.submit({command:"add-member",digest:"",values:redundantValues})
assert(redundant.message?.includes("Added Dana Park") && redundant.lines?.some(line => line.includes("Effective access gained · none")),"a new source still reports the group membership change when effective access already exists")

const deletionProject: Blueprint = {...blueprint,groups:[{key:"temporary",label:"Temporary",members:["u3"],duties:[{app:app.id,role:"reviewer"}]}]}
const deletionContext: Active = {...ctx,project:deletionProject}
const deleteGroup = form(panel(app.id,"groups","temporary"))
groups(deleteGroup,deletionContext)
const deleteValues = deleteGroup.panel.fields.map(field => field.key === "removeTarget" ? JSON.stringify(["group"]) : field.value)
const deleted = await deleteGroup.submit({command:"remove",digest:"",values:deleteValues})
assert(deleted.message === "Deleted Temporary and its group grants." && !deletionProject.groups?.some(group => group.key === "temporary") &&
  deleted.lines?.some(line => line.includes("Effective access revoked · 1 duty for 1 person")),"deleting a group shows the access removed from its members")

const duplicateLabels: Blueprint = {...blueprint,groups:[team,{...team,key:"another_team",label:team.label.toUpperCase()}]}
let labelsRefused = false
try { checkBlueprint(duplicateLabels,directory) } catch (error) { labelsRefused = error instanceof Error && error.message.includes("own name") }
assert(labelsRefused,"group names are unique ignoring case")

const malformedDuty: Blueprint = {...blueprint,groups:[{...team,duties:[null as never]}]}
let nestedRefused = false
try { checkBlueprint(malformedDuty,directory) } catch (error) { nestedRefused = error instanceof Error && error.message.includes("valid app duty") }
assert(nestedRefused,"malformed nested group duties are rejected with a validation error")

const mixedCaseKey: Blueprint = {...blueprint,groups:[{...team,key:"Service_Team"}]}
let keyRefused = false
try { checkBlueprint(mixedCaseKey,directory) } catch (error) { keyRefused = error instanceof Error && error.message.includes("unique stable key") }
assert(keyRefused,"group keys use a canonical lowercase form")

const cash = makeDesign("cash-count","Cash count","Finance","")
const separated: Blueprint = {apps:[cash],assignments:[{app:cash.id,user:"u1",role:"cashier"}],groups:[{key:"supervisors",label:"Supervisors",members:["u1"],duties:[{app:cash.id,role:"supervisor"}]}]}
let cashRefused = false
try { checkBlueprint(separated,directory) } catch (error) { cashRefused = error instanceof Error && error.message.includes("different people") }
assert(cashRefused,"cash separation still applies across direct and inherited grants")

const collisionA = makeDesign("records","A","Operations","a")
collisionA.model.roles = [{key:"b_c",label:"B C",create:true,edit:true}]
collisionA.model.steps = []
const collisionB = makeDesign("records","B","Operations","a-b")
collisionB.model.roles = [{key:"c",label:"C",create:true,edit:true}]
collisionB.model.steps = []
let roleCollisionRefused = false
try { checkBlueprint({apps:[collisionA,collisionB],assignments:[],groups:[]},directory) }
catch (error) { roleCollisionRefused = error instanceof Error && error.message.includes("generated access identifiers") }
assert(roleCollisionRefused,"ambiguous normalized native role ids are refused")

const guarded = makeDesign("records","Guarded","Operations","guarded")
guarded.model.steps.find(step => step.key === "approve")!.when = [{field:"name",operator:"eq",value:"ready"}]
guarded.model.rules.push({kind:"different_creator",key:"creator_check",label:"Creator approval check",on:"approve",field:"name",operator:"present",value:""})
const guardedProject: Blueprint = {apps:[guarded],assignments:[{app:guarded.id,user:"u1",role:"reviewer"}],groups:[]}
const guardedMatrix = accessMatrix({...groupContext,app:guarded,project:guardedProject},"people")
const approval = guardedMatrix.actions.findIndex(action => action.id === "app_guarded.approve")
const approvalCell = guardedMatrix.rows.find(row => row.id === "user:u1")!.cells[approval]!
assert(approvalCell.state === "constrained" && approvalCell.detail.includes("Creator approval check") && approvalCell.detail.includes("Name = ready"),
  "action matrix marks named actor rules and workflow conditions")

const beforeGuards: Blueprint = {apps:[guarded],assignments:[],groups:[]}
const actorChange: Blueprint = JSON.parse(JSON.stringify(beforeGuards)) as Blueprint
actorChange.apps[0]!.model.rules[0]!.kind = "different_both"
let actorRuleGuarded = false
try { checkAccessChange(beforeGuards,actorChange,{id:"u1",publish:true,assign:false}) }
catch (error) { actorRuleGuarded = error instanceof Error && error.message.includes("permission") }
assert(actorRuleGuarded,"non-managers cannot change special actor-rule permissions")
const conditionChange: Blueprint = JSON.parse(JSON.stringify(beforeGuards)) as Blueprint
conditionChange.apps[0]!.model.steps.find(step => step.key === "approve")!.when![0]!.value = "done"
let conditionGuarded = false
try { checkAccessChange(beforeGuards,conditionChange,{id:"u1",publish:true,assign:false}) }
catch (error) { conditionGuarded = error instanceof Error && error.message.includes("permission") }
assert(conditionGuarded,"non-managers cannot change the conditions that gate workflow actions")

const directGrant: Blueprint = {...beforeGuards,assignments:[{app:guarded.id,user:"u2",role:"reviewer"}]}
const groupGrant: Blueprint = {...beforeGuards,groups:[{key:"reviewers",label:"Reviewers",members:["u2"],duties:[{app:guarded.id,role:"reviewer"}]}]}
for (const [candidate,name] of [[directGrant,"direct"],[groupGrant,"group"]] as const) {
  let blocked = false
  try { checkAccessChange(beforeGuards,candidate,{id:"u1",publish:true,assign:false}) }
  catch (error) { blocked = error instanceof Error && error.message.includes("permission") }
  assert(blocked,`non-managers cannot add ${name} assignments`)
  checkAccessChange(beforeGuards,candidate,{id:"u1",publish:true,assign:true})
}

const policyChanges: [string,(project:Blueprint)=>void][] = [
  ["role key",project => { project.apps[0]!.model.roles[0]!.key = "operator" }],
  ["application address",project => { project.apps[0]!.id = "other" }],
  ["workflow action duty",project => { project.apps[0]!.model.steps[0]!.role = "other_role" }],
  ["rule action mapping",project => { project.apps[0]!.model.rules[0]!.on = "edit" }],
  ["workflow stage route",project => { project.apps[0]!.model.steps[0]!.from = "approved" }],
  ["initial stage",project => { project.apps[0]!.model.initial = "pending" }],
  ["rule field type",project => { project.apps[0]!.model.fields[0]!.kind = "int" }],
]
for (const [name,change] of policyChanges) {
  const candidate: Blueprint = JSON.parse(JSON.stringify(beforeGuards)) as Blueprint
  change(candidate)
  let blocked = false
  try { checkAccessChange(beforeGuards,candidate,{id:"u1",publish:true,assign:false}) }
  catch (error) { blocked = error instanceof Error && error.message.includes("permission") }
  assert(blocked,`non-managers cannot change ${name}`)
  checkAccessChange(beforeGuards,candidate,{id:"u1",publish:true,assign:true})
}

console.log("Studio group checks passed.")
