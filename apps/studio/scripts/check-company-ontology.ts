import assert from "node:assert/strict"
import { Database } from "bun:sqlite"
import { rm } from "node:fs/promises"
import { join } from "node:path"
import { adapters } from "../exact/operations.ts"
import { loadInbox } from "../exact/work-actions.ts"
import { openWork } from "../exact/work-session.ts"
import { preflightAction } from "../exact/installed.ts"
import { StoredReleaseSchema, WorkCatalogSchema } from "../exact/studio-boundary.ts"
import { decodeBlueprint, decodeStrict } from "../exact/studio-schema.ts"
import { login, studioFixture } from "./check-studio-authoring.ts"

type Client=Awaited<ReturnType<typeof login>>
const object="object/company_leave"
const first="requests"
const second="review"
const duty="duty_leave_review"
const appear=async (author:Client,id:string,title:string,space:string) =>
  author.run("apps",object,"create",{id,title,space})
const read=async (user:Client) => {
  const value=await (await user.send("/api/me",{})).json() as Record<string,unknown>
  return decodeStrict(WorkCatalogSchema,value.workCatalog)
}
function release(home:string) {
  const database = new Database(join(home,"cells/company/studio.sqlite"),{readonly:true})
  try {
    const row=database.query<{content:string},[]>("SELECT content FROM release WHERE active=1 ORDER BY revision DESC LIMIT 1").get()
    const value=decodeStrict(StoredReleaseSchema,JSON.parse(row!.content))
    return {...value,blueprint:decodeBlueprint(value.blueprint)}
  } finally {database.close()}
}

async function setup(alex:Client) {
  const created=await alex.run("apps","+object","create",{name:"Leave request",objectKey:"leave",firstField:"Employee"})
  assert.equal(created.item,object)
  const edit=await alex.run("apps",object,"edit")
  assert.equal(edit.app,object)
  assert.equal(edit.section,"model")
  assert.equal((await alex.get("model","",object)).apps.length,0)
  await alex.run("model","+","save",{label:"Days",kind:"int"},object)
  await alex.run("roles","+company","create-duty",{key:"leave_review",label:"Independent reviewer"},object)
  await alex.run("roles","role:reviewer","save",{binding:duty},object)
  for (const [user,grant] of [["sam","company_leave_editor"],["sam",duty],["kim",duty]] as const)
    await alex.run("people","+","save",{user,duty:grant},object)
  await alex.release()
  await appear(alex,first,"Time off","People")
  const copy={id:second,title:"Leave decisions",space:"Supervisors"}
  const preview=await alex.run("transfer","copy","run",copy,first)
  assert(preview.lines.some(line=>line.includes("company_leave")))
  await alex.run("transfer","copy","import",copy,first)
  const previewPerson=await alex.get("test","kim",second)
  assert.equal(previewPerson.rows.find(row=>row.id==="kim")?.detail,"1 company duty")
  assert.equal(previewPerson.notes.filter(note=>note.includes(duty)).length,1)
  await alex.run("model","+","save",{label:"Reason",kind:"text",required:"no"},second)
  await alex.run("rules","","add",{"edit.row":"all","edit.label":"Choose at least one day","edit.column":"days","edit.operator":"le","edit.value":"0"},first)
  await alex.run("page","company_leave.approve","save",{after:"record"},second)
  await alex.run("page","@","save",{size:"7",title:"My leave",summaryField:"days"},first)
  for (const id of [first,second]) {
    assert((await alex.get("model","reason",id)).rows.some(row=>row.id==="reason"))
    assert((await alex.get("rules","choose_at_least_one_day",id)).rows.some(row=>row.id==="choose_at_least_one_day"))
    assert.equal((await alex.get("data","field/reason",id)).item,"field/reason")
  }
  await alex.run("apps","+records","create",{title:"Purchases",space:"Finance",id:"purchases",objectKey:"purchase"})
  await alex.release()
}

async function exercise(sam:Client,kim:Client) {
  assert.deepEqual((await sam.me()).roles.sort(),["company_leave_editor",duty])
  const catalog=await read(kim)
  assert.deepEqual(catalog.objects.map(item=>item.source),["company_leave"])
  assert.deepEqual(catalog.apps.map(item=>[item.id,item.source]),[[first,"company_leave"],[second,"company_leave"]])
  assert.equal(catalog.apps[0]?.size,7)
  assert.equal(catalog.apps[1]?.size,12)
  for (const page of [first,second]) {
    await sam.act("","create-record",{reference:"bad",name:"Sam",days:"0",reason:""},"Choose at least one day",page)
    assert.equal((await sam.queue("",page)).all,0)
  }
  await sam.act("","create-record",{reference:"L-1",name:"Sam",days:"2",reason:"Family"},"",first)
  assert.equal((await kim.queue("L-1",second)).detail[0]?.title,"Sam")
  await sam.act("L-1","submit",{},"",second)
  const pin=(await sam.profile()).workPin
  for (const page of [first,second]) {
    const work=await openWork(sam.send,adapters,page,pin)
    assert.equal(work.page.bindings.find(binding=>binding.action==="company_leave.approve")?.after,page===first?"queue":"record")
    const refused=await preflightAction(work.request,"company_leave.approve",{record:"L-1",event:"L-1-3"},{previous:2},"self-review-"+page)
    assert.equal(refused.kind,"refused")
    assert.equal(refused.code,"company_leave.independent_step")
    assert(!(await sam.queue("L-1",page)).offers.some(item=>item.id==="approve"))
  }
  const inbox=await loadInbox(kim.send,adapters,(await kim.profile()).workPin)
  assert.equal(inbox.flatMap(group=>group.rows).filter(row=>row.id==="L-1").length,1)
  await kim.act("L-1","approve",{},"",second)
  const one=await sam.queue("L-1",first),two=await kim.queue("L-1",second)
  assert.equal(one.detail[0]?.status,"Approved")
  assert.equal(one.detail[0]?.history.length,3)
  assert.deepEqual(one.detail[0]?.history,two.detail[0]?.history)
}

export async function checkCompanyOntology() {
  const {start,home}=await studioFixture(true)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    assert(host)
    const alex=await login(host,"alex")
    await setup(alex)
    const published=release(home)
    assert.equal(published.revision,2)
    assert.equal(published.blueprint.objects.length,2)
    assert.equal(published.blueprint.apps.length,3)
    assert.equal(published.blueprint.assignments.length,3)
    assert.equal(published.pages.filter(page=>page.source==="company_leave.Record").length,2)
    const sam=await login(host,"sam"),kim=await login(host,"kim")
    await exercise(sam,kim)
    await alex.run("roles","role:reviewer","save",{binding:duty},"purchases")
    await alex.release()
    assert.deepEqual((await read(kim)).objects.map(item=>item.source),["company_leave","company_purchase"])
    assert.deepEqual((await kim.me()).roles,[duty])
    await alex.run("people","grant:"+JSON.stringify(["kim",duty]),"remove",{},first)
    await alex.release()
    assert.deepEqual((await kim.me()).roles,[])
    assert.deepEqual((await read(kim)).apps,[])
    await alex.run("apps",first,"remove")
    await alex.run("apps",second,"remove")
    await alex.run("apps","purchases","remove")
    const authority=release(home)
    await alex.release()
    const hidden=release(home)
    assert.equal(hidden.blueprint.apps.length,0)
    assert.equal(hidden.blueprint.objects.length,2)
    assert.deepEqual(hidden.blueprint.assignments,authority.blueprint.assignments)
    assert.equal(hidden.receipt,authority.receipt)
    assert.equal((await sam.profile()).workApps.length,0)
    await host.close()
    host=undefined
    host=await start()
    assert(host)
    const author=await login(host,"alex")
    await appear(author,"review-again","Staff leave","People")
    await author.release()
    assert.equal(release(home).receipt,hidden.receipt)
    const reader=await login(host,"sam")
    const row=await reader.queue("L-1","review-again")
    assert.equal(row.detail[0]?.status,"Approved")
    assert.equal(row.detail[0]?.history.length,3)
    assert.equal((await (await login(host,"kim")).profile()).workApps.length,0)
    console.log("Company ontology · 2 objects · 1 shared duty · approvals, revocation, app removal, restart and history passed")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if(import.meta.main) await checkCompanyOntology()
