import assert from "node:assert/strict"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { compileProject } from "./studio-compile.ts"
import { accessChanges, accessGroups, accessObjects, accessRisks, cellKey, countChanges, personAccess, toggleAccess, togglePerson } from "./studio-access-map.ts"
import { access } from "./studio-access-page.ts"
import { modelRoles } from "./studio-access.ts"
import { rightChanges, rightsOf, rightsTable, type RightsTable } from "./studio-rights.ts"
import { createFinancePolicyReader } from "./studio-finance.ts"
import { form, type Active } from "./studio-form.ts"
import { sourceView } from "./source-access.ts"
import { bindNewObject, dutyOf, projectOf } from "./studio-ontology.ts"
import { makeDesign } from "./studio-project.ts"

const studio = new URL("../exact",import.meta.url).pathname
const readPolicy = createFinancePolicyReader(studio)
const panel = (app: string,section: string,item = ""): StudioPanel => ({app,section,item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,
  apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""})
const directory = [{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Sam Lee"}]
const requests = makeDesign("records","Requests","Operations","requests"), reviews = makeDesign("records","Reviews","Compliance","reviews")
const project: Blueprint = projectOf([requests,reviews])
const editor = dutyOf(requests,"editor"), reviewer = dutyOf(requests,"reviewer"), object = project.objects[0]!
project.assignments = [{user:"u1",duty:editor}]
project.groups = [{key:"review_team",label:"Review team",members:["u2"],duties:[reviewer]}]
const live = structuredClone(project)
const ctx: Active = {dir:studio,project,people:directory,editor:{id:"u1",publish:true,assign:true},app:requests,financePolicy:readPolicy}
const cell = (action: string,duty: string) => accessGroups(project,live,readPolicy,object.source,true).flatMap(group=>group.rows).flatMap(row=>row.cells)
  .find(item=>item.id===cellKey(object.source,action,duty))!

assert.equal(cell("create",editor).state,"allowed")
assert.equal(cell("approve",editor).state,"none")
assert.equal(cell("approve",reviewer).state,"checked")
assert.deepEqual(cell("approve",reviewer).conditions.map(item=>item.kind),["both"])
assert.equal(cell("create",reviewer).state,"none")

const grid = form(panel(requests.id,"access"))
access(grid,ctx,live)
assert.equal(grid.panel.access?.[0]?.groups[0]?.label,"Requests")
await grid.submit({command:"change",digest:"",values:[cellKey(object.source,"create",reviewer)]})
assert.deepEqual([cell("create",reviewer).state,cell("create",reviewer).change],["allowed","added"])
assert.deepEqual(accessChanges(live,project,directory,readPolicy,readPolicy),[{id:"u2",person:"Sam Lee",gains:[{action:"Create records",object:"Requests"}],loses:[]}])
toggleAccess(project,directory,cellKey(object.source,"create",reviewer))
assert.deepEqual(project,live)
assert.throws(()=>toggleAccess(project,directory,cellKey(object.source,"create",editor)),/Someone has to create records/)
assert.throws(()=>toggleAccess(project,directory,cellKey(object.source,"approve",reviewer)),/One role does this step/)
assert.throws(()=>toggleAccess(project,directory,cellKey(object.source,"read",editor)),/still does a step|has to create/)
assert.deepEqual(project,live)

const outside = dutyOf(reviews,"reviewer")
toggleAccess(project,directory,cellKey(object.source,"read",outside))
assert.equal(cell("read",outside).change,"added")
assert.equal(cell("create",outside).state,"none")
toggleAccess(project,directory,cellKey(object.source,"read",outside))
assert.deepEqual(project,live)
toggleAccess(project,directory,cellKey(object.source,"approve",editor))
assert.deepEqual([cell("approve",editor).change,cell("approve",reviewer).change],["added","removed"])
assert.deepEqual(accessChanges(live,project,directory,readPolicy,readPolicy).map(item=>[item.id,item.gains.length,item.loses.length]),[["u1",1,0],["u2",0,1]])
assert.deepEqual(accessRisks(project,directory,readPolicy).filter(item=>item.object==="Requests" && item.action==="Approve").map(item=>[item.kind,item.people]),[["stuck",["Rae Kim"]]])
project.objects = structuredClone(live.objects)

const approve = project.objects[0]!.model.steps.find(step=>step.key==="approve")!
approve.independent = false
project.assignments.push({user:"u1",duty:reviewer})
assert.deepEqual(accessRisks(project,directory,readPolicy).filter(item=>item.kind==="self" && item.action==="Approve").map(item=>item.people),[["Rae Kim"]])
approve.independent = true
assert(!accessRisks(project,directory,readPolicy).some(item=>item.kind==="self" && item.action==="Approve"))
project.assignments.pop()

const inherited = personAccess(project,live,directory[1]!,readPolicy)
assert.deepEqual(inherited.objects[0]?.actions.find(action=>action.label==="Approve")?.sources,[{role:reviewer,label:"Reviewer · Requests",group:"Review team"}])
assert.deepEqual(inherited.objects[0]?.actions.find(action=>action.label==="Create records")?.givers,["Editor · Requests"])
assert.match(togglePerson(project,project,directory,"u2",reviewer),/now has/)
assert.match(togglePerson(project,project,directory,"u2",reviewer),/still has Reviewer through Review team/)
assert.deepEqual(project,live)

const counted = structuredClone(live)
assert.equal(countChanges(live,counted,readPolicy),0)
toggleAccess(counted,directory,cellKey(object.source,"create",outside))
toggleAccess(counted,directory,cellKey(object.source,"approve",editor))
togglePerson(counted,counted,directory,"u3",editor)
assert.equal(countChanges(live,counted,readPolicy),3)

const viewer: Active = {...ctx,editor:{...ctx.editor,assign:false}}
for (const item of ["people","person:u2"]) {
  const closed = form(panel(requests.id,"access",item))
  access(closed,viewer,live)
  assert.equal(closed.panel.access?.[0]?.view,"roles")
  assert.deepEqual([closed.panel.access?.[0]?.people,closed.panel.access?.[0]?.person,closed.panel.controls],[[],[],[]])
}

const duties = form(panel(requests.id,"roles","company:"+reviewer))
modelRoles(duties,ctx)
const give = (members: string) => duties.submit({command:"give",digest:"",values:duties.panel.fields.map(field=>field.key==="members" ? members : field.value)})
await assert.rejects(give("Sam Lee"),/Choose distinct values/)
await assert.rejects(give("u3,u2"),/Choose distinct values/)
assert.deepEqual(project,live)
await give("u3")
assert(project.assignments.some(grant=>grant.user==="u3" && grant.duty===reviewer))

const cash = makeDesign("cash-count","Cash count","Finance","")
const till = projectOf([cash],[{user:"u1",duty:dutyOf(cash,"cashier")}])
assert.throws(()=>togglePerson(till,till,directory,"u1","supervisor"),/different people/)

function companyPage(sample: Blueprint) {
  const compiled = JSON.parse(compileProject(studio,{id:"local",environmentId:"dev"} as Parameters<typeof compileProject>[1],sample,directory).artifacts)
  const source = sourceView(compiled,[]).access, bare: Blueprint = {...sample,objects:[],apps:[]}
  const page = form(panel("","access"))
  access(page,{dir:studio,project:bare,people:directory,editor:{id:"u1",publish:true,assign:true},financePolicy:readPolicy,source},bare)
  const shown = page.panel.access![0]!
  assert.deepEqual(shown.columns.map(column=>[column.id,column.here]),sample.duties.map(duty=>[duty.id,true]),"a company without an app shows every role")
  const cells = new Map(shown.groups.flatMap(group=>group.rows).flatMap(row=>row.cells.map(item=>[row.id.split("/").at(-1)+"/"+item.column,item] as const)))
  let compared = 0
  for (const action of accessObjects(sample,readPolicy).flatMap(item=>item.actions).filter(item=>!item.read && !item.id.includes(":"))) for (const {id} of sample.duties) {
    const item = cells.get(action.id+"/"+id)
    assert(item,"the page leaves out "+action.id)
    assert.equal(item.state!=="none",action.holders.has(id),"the page and the source disagree about "+action.id+" for "+id)
    assert.equal(item.locked,"fixed")
    assert.throws(()=>toggleAccess(bare,directory,item.id),/changed/)
    compared++
  }
  assert(compared>0)
}
const plainName = (right: {type: string;name: string}) => ({name:right.name,object:right.type,arabic:{name:"",object:""}})
function mirrored(table: RightsTable,roles: readonly string[]) {
  const sets = [[],...roles.map(role=>[role]),...roles.flatMap((role,index)=>roles.slice(index+1).map(other=>[role,other]))]
  const told = (from: string[],to: string[]) => rightChanges(rightsOf(table,from),rightsOf(table,to),plainName)
  const keys = (items: ReturnType<typeof told>["gains"]) => [...new Set(items.map(({kind,type,name})=>[kind,type,name].join(" ")))].sort()
  for (const from of sets) for (const to of sets) {
    const there = told(from,to), back = told(to,from)
    assert.deepEqual([keys(there.gains),keys(there.losses)],[keys(back.losses),keys(back.gains)],"Giving "+to.join()+" for "+from.join()+" isn’t the reverse of taking it back.")
  }
}
const role = (...anyOf: string[]) => ({role:{anyOf}}), notOwn = {resource:{name:"requested_by",op:"ne",value:{principalAttribute:"subject_id"}}}, open = {resource:{name:"status",op:"eq",value:"open"}}
const rule = (actions: string[],...allOf: object[]) => ({ruleId:"r",resourceType:"desk.Note",scope:{},actions,allOf})
const desk = (...rules: object[]) => rightsTable([{artifact:{kind:"policy",payload:{policyId:"desk.access",accessVersion:"0.1",rules}}}])
const mixed = desk(rule(["norn.read"],role("reader","lead")),rule(["desk.close"],role("lead"),notOwn),rule(["desk.close"],role("clerk"),open),rule(["desk.close"],role("chief")),rule(["norn.reveal"],role("chief"),{marking:{anyOf:["desk.pay"]}}),
  rule(["desk.sign"],role("lead"),role("chief")),rule(["desk.move"],role("odd"),{expression:"true"}))
mirrored(mixed,["reader","lead","clerk","chief","odd","absent"])
const limits = (from: string[],to: string[]) => { const {gains,losses} = rightChanges(rightsOf(mixed,from),rightsOf(mixed,to),plainName); return [gains,losses].map(items=>items.map(({kind,name,limit})=>[kind,name,limit].filter(Boolean).join(" ")).sort()) }
for (const [from,to,gains,losses] of [
  [[],["lead"],["act desk.close own","read"],[]],[[],["clerk"],["act desk.close some"],[]],[["lead"],["reader"],[],["act desk.close"]],[["lead"],["reader","chief"],["act desk.close every","show desk.pay"],[]],
  [["chief"],["clerk"],[],["act desk.close notAll","show desk.pay"]],[["chief"],["lead"],["read"],["act desk.close notOwn","show desk.pay"]],[["lead"],["lead","chief"],["act desk.close every","act desk.sign","show desk.pay"],[]],[["reader"],["reader","absent"],[],[]],
] as const) assert.deepEqual(limits([...from],[...to]),[gains,losses],"From "+from.join()+" to "+to.join())
assert.deepEqual([[...mixed.unclear],mixed.open,mixed.named.has("absent"),desk({actions:["desk.move"],allOf:[{expression:"true"}]}).open],[["odd"],false,false,true])

type Policy = {policyId:string;grants:Record<string,string[]>}
function matchesInstalled(sample: Blueprint,label: string) {
  const compiled: {payload:{extensions?:Record<string,{access?:Partial<Policy>}>}}[] = JSON.parse(compileProject(studio,{id:"local",environmentId:"dev"} as Parameters<typeof compileProject>[1],sample,directory).artifacts)
  const policies = compiled.flatMap(item=>item.payload.extensions?.["norn.v2/1.0.0"]?.access ?? []).flatMap(policy=>policy.grants ? [policy.grants] : [])
  const known = new Set(policies.flatMap(grants=>Object.values(grants).flat()))
  const table = rightsTable(compiled)
  assert(!table.open && !table.unclear.size,"An installed access rule can’t be worked out for the release review.")
  mirrored(table,sample.duties.map(duty=>duty.id))
  let compared = 0
  for (const {id:duty} of sample.duties) {
    const person = {id:"u1",name:"Rae Kim"}
    const only = {...sample,groups:[],assignments:[{user:"u1",duty}]}
    const granted = new Set(policies.flatMap(grants=>grants[duty] ?? []))
    const listed = new Set([...rightsOf(table,[duty]).values()].filter(right=>right.kind==="act").map(right=>right.name))
    assert.deepEqual([...granted].filter(id=>!listed.has(id)),[],label+": the release review leaves out what "+duty+" may do.")
    for (const action of personAccess(only,only,person,readPolicy).objects.flatMap(item=>item.actions)) if (known.has(action.id)) {
      assert.equal(action.allowed,granted.has(action.id),label+" · "+duty+" · "+action.id)
      compared++
    }
  }
  const listed = accessObjects(sample,readPolicy).flatMap(item=>item.actions).filter(action=>known.has(action.id)).length
  assert.equal(compared,listed*sample.duties.length)
  assert(listed>0)
  return compared
}
const receivables = makeDesign("receivables","Receivables","Finance","")
for (const design of [receivables,cash]) bindNewObject(design)
companyPage(projectOf([requests,receivables,cash]))
const count = matchesInstalled(projectOf([requests,receivables,cash]),"all sample apps")
console.log(`Studio access checks passed. The access page agrees with the compiled policy for ${count} role and action pairs.`)
