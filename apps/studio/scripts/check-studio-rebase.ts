import { projectOf, dutyOf } from "./studio-ontology.ts"
import { checkBlueprint, makeDesign } from "./studio-project.ts"
import { rebaseDraft } from "./studio-rebase.ts"

function assert(value: unknown, message: string): asserts value {
  if (!value) throw Error(message)
}
const directory = [{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"}]
const requests = makeDesign("records","Requests","Operations","requests")
const reviews = makeDesign("records","Reviews","Compliance","reviews")
const base = projectOf([requests,reviews],[{user:"u1",duty:dutyOf(requests,"reviewer")}])
base.groups=[{key:"service_team",label:"Service team",members:["u1","u2"],duties:[dutyOf(reviews,"reviewer")]}]

const baseBefore = structuredClone(base)
const live = structuredClone(base)
const draft = structuredClone(base)
live.apps[0]!.title = "Published requests"
live.objects[0]!.model.fields.push({key:"priority",label:"Priority",kind:"int",required:false})
draft.apps[0]!.space = "Customer service"
draft.objects[0]!.model.fields.push({key:"region",label:"Region",kind:"text",required:false})
const sameApp = rebaseDraft(base,live,draft)
assert(!sameApp.conflicts.length,"different app and model field edits merge without conflict")
assert(sameApp.project.apps[0]!.title === "Published requests" && sameApp.project.apps[0]!.space === "Customer service" &&
  sameApp.project.objects[0]!.model.fields.some(field => field.key === "priority") && sameApp.project.objects[0]!.model.fields.some(field => field.key === "region"),
  "same-app edits preserve both sides, including independently added fields")
checkBlueprint(sameApp.project,directory)

const independentLive = structuredClone(base)
const independentDraft = structuredClone(base)
independentLive.apps[0]!.title = "Requests live"
independentDraft.apps[1]!.title = "Reviews draft"
const independent = rebaseDraft(base,independentLive,independentDraft)
assert(!independent.conflicts.length && independent.project.apps[0]!.title === "Requests live" && independent.project.apps[1]!.title === "Reviews draft",
  "changes to independent apps merge")

const revokeLive = structuredClone(base)
const revokeDraft = structuredClone(base)
revokeLive.assignments = []
revokeDraft.apps[0]!.title = "Draft title"
const revoked = rebaseDraft(base,revokeLive,revokeDraft)
assert(!revoked.conflicts.length && !revoked.project.assignments.some(grant => grant.user === "u1"),
  "a published direct-grant revocation is preserved through an unrelated private draft")

const roleLive = structuredClone(base)
const roleDraft = structuredClone(base)
roleLive.objects[0]!.model.roles.find(role => role.key === "reviewer")!.label = "Independent reviewer"
roleDraft.apps[0]!.title = "Draft title"
const changedRole = rebaseDraft(base,roleLive,roleDraft)
assert(!changedRole.conflicts.length && changedRole.project.objects[0]!.model.roles.find(role => role.key === "reviewer")!.label === "Independent reviewer" &&
  changedRole.project.apps[0]!.title === "Draft title","a published duty edit survives unrelated app edits")

const renamedRoleLive = structuredClone(base)
const renamedRoleDraft = structuredClone(base)
const role = renamedRoleLive.objects[0]!.model.roles.find(item => item.key === "reviewer")!
role.key = "approver"
for (const step of renamedRoleLive.objects[0]!.model.steps) if (step.role === "reviewer") step.role = "approver"
renamedRoleLive.objects[0]!.bindings.approver=dutyOf(requests,"reviewer")
delete renamedRoleLive.objects[0]!.bindings.reviewer
renamedRoleDraft.apps[0]!.title = "Requests with private copy edits"
const renamed = rebaseDraft(base,renamedRoleLive,renamedRoleDraft)
assert(!renamed.conflicts.length && renamed.project.objects[0]!.model.roles.some(item => item.key === "approver") &&
  renamed.project.assignments.some(grant => grant.duty === renamed.project.objects[0]!.bindings.approver) &&
  !Object.hasOwn(renamed.project.objects[0]!.bindings,"reviewer"),"renaming a permission preserves the company duty and survives a stale title edit")
checkBlueprint(renamed.project,directory)

const accessLive = structuredClone(base)
const accessDraft = structuredClone(base)
accessLive.assignments = []
accessDraft.assignments = [{user:"u1",duty:dutyOf(requests,"editor")}]
const accessConflict = rebaseDraft(base,accessLive,accessDraft)
assert(accessConflict.conflicts.some(item => item.includes("access") && item.includes("changed differently")) &&
  !accessConflict.project.assignments.some(grant => grant.user === "u1"),
  "a concurrent published revocation conflicts with a private role change and does not restore access")

const titleLive = structuredClone(base)
const titleDraft = structuredClone(base)
titleLive.apps[0]!.title = "Live title"
titleDraft.apps[0]!.title = "Draft title"
const titleConflict = rebaseDraft(base,titleLive,titleDraft)
assert(titleConflict.conflicts.some(item => item.includes("apps · requests · title")) && titleConflict.project.apps[0]!.title === "Live title",
  "conflicting edits to the same field are reported and retain the published value")

const deleteLive = structuredClone(base)
const editDeletedDraft = structuredClone(base)
deleteLive.apps = deleteLive.apps.filter(app => app.id !== requests.id)
deleteLive.assignments = []
editDeletedDraft.apps[0]!.title = "Edited after removal"
const deleted = rebaseDraft(base,deleteLive,editDeletedDraft)
assert(deleted.conflicts.some(item => item.includes("deleted in the published release")) && !deleted.project.apps.some(app => app.id === requests.id),
  "an app deleted in the published release is never resurrected by a stale edit")

const groupLive = structuredClone(base)
const groupDraft = structuredClone(base)
groupLive.groups![0]!.members = ["u2"]
groupDraft.groups![0]!.label = "Renamed team"
const group = rebaseDraft(base,groupLive,groupDraft)
assert(!group.conflicts.length && group.project.groups![0]!.label === "Renamed team" && !group.project.groups![0]!.members.includes("u1"),
  "published group revocations survive a private group-label edit")

const groupDutyLive = structuredClone(base)
const groupDutyDraft = structuredClone(base)
groupDutyLive.groups![0]!.duties = [dutyOf(reviews,"editor")]
groupDutyDraft.groups![0]!.duties = [dutyOf(requests,"editor")]
const groupDutyConflict = rebaseDraft(base,groupDutyLive,groupDutyDraft)
assert(groupDutyConflict.conflicts.some(item => item.includes("groups · service team") && item.includes("duties changed differently")) &&
  groupDutyConflict.project.groups![0]!.duties.includes(dutyOf(reviews,"editor")) && !groupDutyConflict.project.groups![0]!.duties.includes(dutyOf(requests,"editor")),
  "conflicting concurrent group-duty changes retain the published source")

assert(JSON.stringify(base) === JSON.stringify(baseBefore),"rebasing leaves the base blueprint unchanged")
assert(sameApp.changes.some(change => change.includes("app requests")),"merge summary names changed apps")
const ordered = structuredClone(base)
ordered.objects[0]!.model.fields.push({key:"priority",label:"Priority",kind:"int",required:false})
const reordered = structuredClone(ordered)
reordered.objects[0]!.model.fields.reverse()
const relabeled = structuredClone(ordered)
relabeled.objects[0]!.model.fields[0]!.label = "Changed name"
for (const result of [rebaseDraft(ordered,reordered,relabeled),rebaseDraft(ordered,relabeled,reordered)]) {
  assert(!result.conflicts.length,"a label edit can follow a field move")
  assert(result.project.objects[0]!.model.fields[0]!.key === "priority","retain explicit field order")
  assert(result.project.objects[0]!.model.fields[1]!.label === "Changed name","retain label")
}
const member = structuredClone(base)
member.groups![0]!.members = ["u1"]
const extraDuty = structuredClone(member)
extraDuty.groups![0]!.duties.push(dutyOf(requests,"editor"))
const implicit = rebaseDraft(member,base,extraDuty)
assert(implicit.conflicts.some(value => value.includes("create or restore access")),"two independent changes must not implicitly grant a new duty")
const staleGrant = structuredClone(base)
staleGrant.groups![0]!.members = ["u1"]
staleGrant.groups![0]!.duties.push(dutyOf(requests,"reviewer"))
assert(rebaseDraft(base,revokeLive,staleGrant).conflicts.some(value => value.includes("create or restore access")),
  "a stale group change must not reinstate a revoked direct assignment")
const bind = structuredClone(base)
bind.objects[1]!.bindings.editor = dutyOf(requests,"editor")
const grant = structuredClone(base)
grant.assignments.push({user:"u2",duty:dutyOf(requests,"editor")})
assert(rebaseDraft(base,bind,grant).conflicts.some(value=>value.includes("create or restore access")),
  "granting a duty in one branch cannot expand it to a new object via a concurrent binding")
const widen = structuredClone(base)
widen.objects[0]!.model.roles.find(item=>item.key==="reviewer")!.edit=true
const invite = structuredClone(base)
invite.assignments.push({user:"u2",duty:dutyOf(requests,"reviewer")})
assert(rebaseDraft(base,invite,widen).conflicts.some(value=>value.includes("create or restore access")),
  "a draft expanding edit rights cannot silently expand those of a new member")
const weaken=structuredClone(base)
weaken.objects[0]!.model.steps.find(step=>step.key==="approve")!.independent=false
for (const result of [rebaseDraft(base,invite,weaken),rebaseDraft(base,weaken,invite)])
  assert(result.conflicts.some(value=>value.includes("new grant with a separate policy")),
    "a new assignee and a weaker independent review requirement need a fresh decision together")
const hidden = structuredClone(base)
hidden.apps=[]
const hiddenRevoked=structuredClone(hidden)
hiddenRevoked.assignments=[]
const hiddenStale=structuredClone(hidden)
hiddenStale.groups![0]!.duties.push(dutyOf(requests,"reviewer"))
assert(rebaseDraft(hidden,hiddenRevoked,hiddenStale).conflicts.some(value=>value.includes("create or restore access")),
  "revocations hold on objects with no visible apps")
console.log("Studio rebase checks passed.")
