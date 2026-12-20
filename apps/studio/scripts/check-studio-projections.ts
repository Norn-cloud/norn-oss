import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { login, studioFixture } from "./check-studio-authoring.ts"
import { adapters } from "../exact/operations.ts"
import { loadInbox, prepareStep, submitStep } from "../exact/work-actions.ts"

type Client = Awaited<ReturnType<typeof login>>

async function addCashAlias(alex:Client) {
  await alex.run("apps","+cash-count","create",{title:"Cash desk",space:"Finance"})
  await alex.run("people","+","save",{user:"sam",duty:"cashier"},"cash-count")
  await alex.run("people","+","save",{user:"kim",duty:"supervisor"},"cash-count")
  await alex.release()
  const added=await alex.run("apps","object/treasury","create",{
    title:"Till oversight",space:"Finance","id":"till-oversight",
  },"cash-count")
  assert.equal(added.app,"till-oversight")
  await alex.release()
}

async function financeAlias(sam:Client,kim:Client) {
  const response=await sam.send("/api/me",{})
  const data=await response.json() as {workCatalog:{objects:{source:string}[];apps:{id:string;source:string}[]}}
  assert.deepEqual(data.workCatalog.objects.map(object=>object.source),["treasury"])
  assert.deepEqual(data.workCatalog.apps.map(app=>[app.id,app.source]),[
    ["cash-count","treasury"],["till-oversight","treasury"],
  ])
  assert.deepEqual((await sam.me()).roles,["cashier"])
  assert.equal((await kim.profile()).designer,false)
  const supervisor=(await kim.profile()).workPin
  const setup=await kim.queue("","cash-count")
  const register=await prepareStep(
    kim.send,adapters,"cash-count",supervisor,"","register-till","user:sam",setup.stamp,
  )
  assert.equal(register.status,"ready",register.message)
  assert.equal((await submitStep(
    kim.send,adapters,"cash-count",supervisor,"","register-till","user:sam",register.proof,
  )).status,"confirmed")
  assert.equal((await sam.queue("main-till","cash-count")).detail[0]?.status,"Ready for a first shift")
  assert.equal((await sam.queue("main-till","till-oversight")).detail[0]?.status,"Ready for a first shift")
  const before=await kim.queue("main-till","till-oversight")
  const opened=await prepareStep(
    kim.send,adapters,"till-oversight",supervisor,"main-till","open-shift","400.00",before.stamp,
  )
  assert.equal(opened.status,"ready",opened.message)
  assert.equal((await submitStep(
    kim.send,adapters,"till-oversight",supervisor,"main-till","open-shift","400.00",opened.proof,
  )).status,"confirmed")
  assert.equal((await sam.queue("main-till","cash-count")).detail[0]?.status,"Waiting for count")
  const cashier=(await sam.profile()).workPin
  const blind=await sam.queue("main-till","till-oversight")
  const count=await prepareStep(sam.send,adapters,"till-oversight",cashier,"main-till","submit-count","410.00",blind.stamp)
  assert.equal(count.status,"ready",count.message)
  assert.equal((await submitStep(sam.send,adapters,"till-oversight",cashier,"main-till","submit-count","410.00",count.proof)).status,"confirmed")
  assert.equal((await kim.queue("main-till","cash-count")).detail[0]?.status,"Count ready for review")
  const inbox=await loadInbox(kim.send,adapters,supervisor)
  assert.equal(inbox.flatMap(group=>group.rows).filter(row=>row.id==="main-till").length,1)
  for(const page of ["cash-count","till-oversight"]){
    const queue=await sam.queue("main-till",page)
    assert(!queue.offers.some(offer=>offer.id==="open-shift"))
  }
}

async function sameLabelDuties(alex:Client,kim:Client) {
  for (const [key,label] of [["left","Left records"],["right","Right records"]] as const) {
    await alex.run("apps","+object","create",{name:label,objectKey:key,firstField:"Name"})
    const source="object/company_"+key
    await alex.run("roles","role:reviewer","save",{label:"Reviewer"},source)
  }
  const first="company_left_reviewer",second="company_right_reviewer"
  assert.notEqual(first,second)
  await alex.run("people","+","save",{user:"kim",duty:first})
  await alex.release()
  assert((await kim.me()).roles.includes(first))
  assert(!(await kim.me()).roles.includes(second))
}

export async function checkStudioProjections() {
  const {start,home}=await studioFixture(true)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    assert(host)
    const alex=await login(host,"alex")
    await addCashAlias(alex)
    const sam=await login(host,"sam"),kim=await login(host,"kim")
    await financeAlias(sam,kim)
    await sameLabelDuties(alex,kim)
    process.stdout.write("Studio projections checked finance aliases, native role enforcement, shared records, one inbox task and separate same-label duties.\n")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if (import.meta.main) await checkStudioProjections()
